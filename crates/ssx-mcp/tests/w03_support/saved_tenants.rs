use super::{Host, NetworkAuth, PlanningRegistry, Result, call, http_router_for, w03_support};
use rmcp::{
    ServiceExt,
    model::*,
    transport::{
        StreamableHttpClientTransport, streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use serde_json::json;
use ssx_domain::{
    TenantId,
    oauth::{ClientRegistration, CodeGrant, OAuthSettings, OAuthTtls},
};
use ssx_infra::{
    saved_events::{
        EventPrincipal, EventPublisher, EventService, StaticEventAuthority,
        observations::NoopEventObserver,
    },
    saved_runner::StaticSavedAuthority,
    valkey::{
        oauth::OAuthStore,
        saved::{SavedStore, events::EventLimits},
    },
};
use ssx_mcp::{oauth::OAuthEndpoints, saved_events::SavedEventRegistry};
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

pub async fn verify(fixture: &w03_support::fixture::Fixture) -> Result<()> {
    let stores = ["saved-owner-a", "saved-owner-b"]
        .map(|id| SavedStore::new(fixture.store.clone(), TenantId::new(id).unwrap()));
    let granted = Arc::new(StaticSavedAuthority {
        search: fixture.policy.clone(),
        saved_granted: true,
        auth_configured: [("wikipedia".into(), false)].into(),
        limits: Default::default(),
    });
    let registries = stores.each_ref().map(|store| {
        let principal =
            EventPrincipal::new(store.tenant().clone(), "fixture-subject".into()).unwrap();
        let publisher = EventPublisher {
            authority: Arc::new(StaticEventAuthority {
                search: fixture.policy.clone(),
                events_granted: true,
                saved_granted: true,
            }),
            limits: EventLimits::default(),
            observer: Arc::new(NoopEventObserver),
        };
        SavedEventRegistry::new(
            EventService::new(store.clone(), &principal, publisher),
            fixture.service.clone(),
            granted.clone(),
            Duration::from_secs(2),
        )
        .unwrap()
    });
    let base = PlanningRegistry::new(w03_support::planning(fixture), fixture.surface.clone());
    assert!(
        base.clone()
            .with_saved_registries([registries[0].clone(), registries[0].clone()])
            .is_err()
    );
    let registry = base.with_saved_registries(registries)?;
    let ttls = OAuthTtls::default();
    let tokens = Arc::new(
        OAuthStore::new(fixture.store.clone(), "w03-saved-tenants", ttls)
            .expect("private OAuth fixture store"),
    );
    let settings = OAuthSettings::new("http://127.0.0.1", ttls)?;
    let authentication = NetworkAuth::OAuth(
        OAuthEndpoints::new(tokens.clone(), settings).expect("loopback OAuth configuration"),
    );
    let stop = CancellationToken::new();
    let router = http_router_for(registry.clone(), registry.runtime_catalogs(), stop.clone())
        .map(|r| authentication.mount(r));
    let host = Host::start(router, stop).await?;
    let url = format!("http://{}/mcp", host.address);
    let mut clients = Vec::new();
    for tenant in ["saved-owner-a", "saved-owner-b", "saved-unconfigured"] {
        tokens
            .register_client(ClientRegistration {
                client_id: tenant.into(),
                client_secret: None,
                metadata: json!({
                    "redirect_uris": ["http://127.0.0.1/callback"],
                    "token_endpoint_auth_method": "none",
                })
                .as_object()
                .unwrap()
                .clone(),
            })
            .await
            .expect("register fixture OAuth tenant");
        let grant = CodeGrant {
            client_id: tenant.into(),
            scopes: vec![],
            code_challenge: "a".repeat(43),
            redirect_uri: "http://127.0.0.1/callback".into(),
            redirect_uri_provided_explicitly: true,
            resource: None,
            subject: Some("fixture-subject".into()),
        };
        let code = tokens
            .create_code(grant.clone())
            .await
            .expect("issue fixture OAuth code");
        let pair = tokens
            .redeem_code(&code.code, &grant)
            .await
            .expect("redeem fixture OAuth code");
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {}", pair.access_token.expose()).parse()?,
        );
        let http = reqwest::Client::builder()
            .no_proxy()
            .default_headers(headers)
            .build()?;
        let transport = StreamableHttpClientTransport::with_client(
            http,
            StreamableHttpClientTransportConfig::with_uri(url.clone()),
        );
        clients.push(().serve(transport).await?);
    }
    let create = "slopsearx_create_saved_search";
    let get = "slopsearx_get_saved_search";
    let list = clients[0].list_tools(None).await?;
    for name in [create, get, "slopsearx_plan_research"] {
        assert_eq!(
            list.tools.iter().filter(|tool| tool.name == name).count(),
            1
        );
    }
    let current_calls = fixture.calls();
    let inputs = json!({
        "query": "same query in two tenants",
        "engines": ["wikipedia"],
        "interval_seconds": 60,
        "start_immediately": false,
    });
    let a = call(&clients[0], create, inputs.clone()).await;
    let b = call(&clients[1], create, inputs).await;
    let a_id = a["search_id"].as_str().unwrap();
    let b_id = b["search_id"].as_str().unwrap();
    assert_ne!(a_id, b_id);
    for (index, (own, foreign)) in [(a_id, b_id), (b_id, a_id)].into_iter().enumerate() {
        assert_eq!(
            call(&clients[index], get, json!({"search_id": own})).await["search_id"],
            own
        );
        assert_eq!(
            call(&clients[index], get, json!({"search_id": foreign})).await,
            call(&clients[index], get, json!({"search_id": "missing"})).await,
        );
        let saved = stores[index]
            .list_definitions(2)
            .await
            .expect("read fixture tenant store");
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].search_id.as_str(), own);
    }
    let pause = "slopsearx_pause_saved_search";
    let denied = call(
        &clients[0],
        pause,
        json!({"search_id": b_id, "expected_revision": b["revision"]}),
    )
    .await;
    assert_eq!(denied["error"]["code"], "invalid_search_id");
    let paused = call(
        &clients[1],
        pause,
        json!({"search_id": b_id, "expected_revision": b["revision"]}),
    )
    .await;
    assert_eq!(paused["paused"], true);
    assert_eq!(paused["revision"], b["revision"].as_u64().unwrap() + 1);
    let rejected = clients[2]
        .call_tool(
            CallToolRequestParams::new(get)
                .with_arguments(json!({"search_id": a_id}).as_object().unwrap().clone()),
        )
        .await
        .unwrap_err();
    assert!(
        rejected
            .to_string()
            .contains("saved registry is unavailable for this tenant")
    );
    let rejected = clients[0]
        .call_tool(
            CallToolRequestParams::new(get).with_arguments(
                json!({"search_id": b_id, "tenant": "saved-owner-b"})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await
        .unwrap_err();
    assert!(
        rejected
            .to_string()
            .contains("invalid saved-event tool arguments")
    );
    assert_eq!(fixture.calls(), current_calls);
    for client in clients {
        client.cancel().await?;
    }
    registry.close().await;
    host.shutdown().await?;
    println!("W09_SAVED_TENANT_SELECTION_COMPLETE");
    Ok(())
}
