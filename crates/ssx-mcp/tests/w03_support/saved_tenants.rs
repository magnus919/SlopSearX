#[cfg(unix)]
#[path = "catalog.rs"]
mod catalog;
#[cfg(unix)]
#[path = "proxy.rs"]
mod proxy;

use super::{PlanningRegistry, Result, call, w03_support};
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
use ssx_mcp::{
    oauth::OAuthEndpoints, opaque::RawGateway, saved_events::SavedEventRegistry,
    workflow_http::WorkflowHttp,
};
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
    let audience = settings.resource_server_url.clone();
    let authority =
        OAuthEndpoints::new(tokens.clone(), settings).expect("loopback OAuth configuration");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let stop = CancellationToken::new();
    let host = WorkflowHttp::start(listener, registry, authority, stop).await?;
    let address = host.address();
    let url = format!("http://{address}/mcp");
    let anonymous = reqwest::Client::builder().no_proxy().build()?;
    assert_eq!(anonymous.get(&url).send().await?.status(), 401);
    assert_eq!(
        anonymous
            .get(format!(
                "http://{address}/.well-known/oauth-protected-resource/mcp"
            ))
            .send()
            .await?
            .status(),
        200,
    );
    for (method, endpoint) in [
        (reqwest::Method::POST, "register"),
        (reqwest::Method::GET, "authorize"),
        (reqwest::Method::POST, "token"),
    ] {
        assert_eq!(
            anonymous
                .request(method, format!("http://{address}/{endpoint}"))
                .send()
                .await?
                .status(),
            404,
        );
    }
    let mut clients = Vec::new();
    let mut gateway_credential = None;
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
            resource: Some(audience.clone()),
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
        if tenant == "saved-owner-a" {
            gateway_credential = Some(pair.access_token.expose().to_owned());
            let unbound = CodeGrant {
                resource: None,
                ..grant
            };
            let code = tokens.create_code(unbound.clone()).await.unwrap();
            let pair = tokens.redeem_code(&code.code, &unbound).await.unwrap();
            assert_eq!(
                anonymous
                    .get(&url)
                    .bearer_auth(pair.access_token.expose())
                    .send()
                    .await?
                    .status(),
                401,
            );
        }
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
    let gateway = RawGateway::connect(url, gateway_credential, Duration::from_secs(5)).await?;
    let (server_io, client_io) = tokio::io::duplex(65536);
    let (gateway_input, gateway_output) = tokio::io::split(server_io);
    let gateway_stop = CancellationToken::new();
    let _gateway_stop_on_drop = gateway_stop.clone().drop_guard();
    let forwarder =
        tokio::spawn(gateway.stdio_with_io(gateway_input, gateway_output, gateway_stop.clone()));
    let forwarded = ().serve(client_io).await?;
    assert_eq!(
        serde_json::to_value(forwarded.list_tools(None).await?.tools)?,
        serde_json::to_value(list.tools)?,
    );
    assert_eq!(
        call(&forwarded, get, json!({"search_id": a_id})).await["search_id"],
        a_id
    );
    assert_eq!(
        call(&forwarded, get, json!({"search_id": b_id})).await,
        call(&forwarded, get, json!({"search_id": "missing"})).await,
    );
    forwarded.cancel().await?;
    gateway_stop.cancel();
    tokio::time::timeout(Duration::from_secs(5), forwarder).await???;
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
    host.shutdown().await?;
    assert!(tokio::net::TcpStream::connect(address).await.is_err());
    println!("W09_SAVED_TENANT_SELECTION_COMPLETE");
    Ok(())
}

#[cfg(unix)]
pub async fn verify_installed(fixture: &w03_support::fixture::Fixture, valkey: &str) -> Result<()> {
    use ssx_application::saved::{SavedPolicy, prepare_create};
    use ssx_domain::{JobId, SavedSearchId};
    use ssx_infra::valkey::{
        Read, keys,
        research::{JobRead, ResearchStore},
    };
    use tokio::process::Command;

    let issuer = "http://127.0.0.1";
    let namespace = "w09-installed-mcp";
    let owner = "installed-saved-owner";
    let second_owner = "installed-second-owner";
    let foreign = "installed-saved-owner:unconfigured";
    let ttls = OAuthTtls::default();
    let settings = OAuthSettings::new(issuer, ttls)?;
    let tokens = OAuthStore::new(fixture.store.clone(), namespace, ttls).unwrap();
    let mut issued = Vec::new();
    for tenant in [owner, foreign, second_owner] {
        tokens.register_client(ClientRegistration {
            client_id: tenant.into(),
            client_secret: None,
            metadata: json!({"redirect_uris":["http://127.0.0.1/callback"],"token_endpoint_auth_method":"none"})
                .as_object().unwrap().clone(),
        }).await.unwrap();
        let grant = CodeGrant {
            client_id: tenant.into(),
            scopes: vec![],
            code_challenge: "a".repeat(43),
            redirect_uri: "http://127.0.0.1/callback".into(),
            redirect_uri_provided_explicitly: true,
            resource: Some(settings.resource_server_url.clone()),
            subject: Some(tenant.into()),
        };
        let code = tokens.create_code(grant.clone()).await.unwrap();
        issued.push(
            tokens
                .redeem_code(&code.code, &grant)
                .await
                .unwrap()
                .access_token,
        );
    }
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let provider_calls = calls.clone();
    let provider = axum::Router::new().route("/w/api.php", axum::routing::get(
        move |axum::extract::RawQuery(query): axum::extract::RawQuery| {
            let provider_calls = provider_calls.clone();
            async move {
                let query = query.unwrap_or_default();
                let scheduled = query.contains("search=scheduled") || query.contains("titles=Scheduled");
                let (term, title) = if scheduled {
                    ("scheduled", "Scheduled")
                } else if query.contains("search=staged") || query.contains("titles=Staged") {
                    ("staged", "Staged")
                } else {
                    provider_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    ("migration", "Migration")
                };
                if query.contains("action=opensearch") {
                    axum::Json(json!([term, [title], [], []]))
                } else {
                    assert!(query.contains("action=query"));
                    axum::Json(json!({"query":{"pages":{"42":{"title":title,"extract":"Native provider fixture"}}}}))
                }
            }
        },
    ));
    let provider = provider
        .route(
            "/pypi/installed-package/json",
            axum::routing::get(|| async {
                axum::Json(json!({"info":{"name":"installed-package","summary":"Fixture package","version":"1.0"}}))
            }),
        )
        .route(
            "/nvd",
            axum::routing::get(|headers: axum::http::HeaderMap| async move {
                assert_eq!(headers["apikey"], "fixture-nvd");
                axum::Json(json!({"vulnerabilities":[{"cve":{"id":"CVE-2025-12345","descriptions":[{"lang":"en","value":"Fixture advisory"}]}}]}))
            }),
        )
        .route(
            "/search/repositories",
            axum::routing::get(|headers: axum::http::HeaderMap| async move {
                assert_eq!(headers["authorization"], "Bearer fixture-github");
                axum::Json(json!({"items":[{"full_name":"acme/installed-package","html_url":"https://github.com/acme/installed-package"}]}))
            }),
        );
    let book_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let provider_book_calls = book_calls.clone();
    let provider = provider.route(
        "/openlibrary",
        axum::routing::get(
            move |axum::extract::RawQuery(query): axum::extract::RawQuery| {
                let calls = provider_book_calls.clone();
                async move {
                    assert!(query.unwrap_or_default().contains("q=installed-package"));
                    calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    axum::Json(
                        json!({"docs":[{"key":"/works/OL1W","title":"Installed Open Library"}]}),
                    )
                }
            },
        ),
    );
    let reddit_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let provider_reddit_calls = reddit_calls.clone();
    let provider = provider.route(
        "/reddit/search",
        axum::routing::get(
            move |headers: axum::http::HeaderMap, axum::extract::RawQuery(query)| {
                let calls = provider_reddit_calls.clone();
                async move {
                    assert!(query.unwrap_or_default().contains("q=installed-package"));
                    assert!(headers["authorization"] == "Bearer installed-reddit-fixture");
                    calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    axum::Json(json!({"data": {"children": [{"data": {
                        "title": "Installed Reddit fixture",
                        "url": "https://example.invalid/installed-reddit",
                        "permalink": "/r/fixture/1",
                    }}]}}))
                }
            },
        ),
    );
    let greenhouse_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let provider_greenhouse_calls = greenhouse_calls.clone();
    let provider = provider.route(
        "/greenhouse/acme/jobs",
        axum::routing::get(
            move |headers: axum::http::HeaderMap, axum::extract::RawQuery(query)| {
                let calls = provider_greenhouse_calls.clone();
                async move {
                    assert_eq!(query.as_deref(), Some("content=true"));
                    assert!(!headers.contains_key("authorization"));
                    calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    axum::Json(json!({"jobs": [{
                        "id": 123, "title": "Installed Greenhouse Engineer",
                        "absolute_url":"https://example.invalid/installed-greenhouse",
                        "offices":[{"name":"Remote"}]
                    }]}))
                }
            },
        ),
    );
    let provider_stop = CancellationToken::new();
    let provider = ssx_mcp::harness::Host::start(provider, provider_stop).await?;
    let registry = ssx_registry::Registry::builtins()?;
    let descriptor = registry
        .descriptor("wikipedia")
        .expect("native Wikipedia descriptor");
    let mut search = fixture.policy.clone();
    let mut wikipedia = search
        .catalog
        .get("wikipedia")
        .expect("fixture Wikipedia")
        .clone();
    wikipedia.categories.clone_from(&descriptor.categories);
    search.catalog = ssx_application::scope::CatalogSnapshot::new(vec![wikipedia])?;
    search.policy.grants.insert("staged_search".into());
    let auth_configured = [("wikipedia".into(), false)].into();
    let limits = Default::default();
    let policy = SavedPolicy {
        search: &search,
        saved_granted: true,
        auth_configured: &auth_configured,
        limits: &limits,
    };
    let schedule = SavedSearchId::new("preexisting-schedule")?;
    let expired = SavedSearchId::new("preexisting-expiry")?;
    let mut scheduled_stores = Vec::new();
    let mut expiry_keys = Vec::new();
    for tenant in [owner, second_owner, foreign] {
        let tenant = TenantId::new(tenant)?;
        let store = SavedStore::new(fixture.store.clone(), tenant.clone());
        let now = store.now().await.expect("read the saved store clock");
        for (id, created_at, lifetime) in [(&schedule, now - 61.0, 600), (&expired, now, 3)] {
            let input = ssx_json::from_str(
                &json!({
                    "query":"scheduled", "engines":["wikipedia"],
                    "interval_seconds":60, "expires_in_seconds":lifetime,
                })
                .to_string(),
            )?;
            let definition =
                prepare_create(&policy, tenant.as_str(), id.as_str(), &input, created_at)?;
            assert!(
                store
                    .create(&definition)
                    .await
                    .expect("seed saved definition")
            );
        }
        expiry_keys.push(
            keys::saved("event-expired", &tenant, Some(expired.as_str()))
                .expect("saved expiry key kind"),
        );
        scheduled_stores.push(store);
    }
    tokio::time::timeout(Duration::from_secs(6), async {
        while scheduled_stores[1]
            .load(&expired)
            .await
            .expect("load second tenant expiry fixture")
            .is_some()
            || scheduled_stores[2]
                .load(&expired)
                .await
                .expect("load foreign expiry fixture")
                .is_some()
        {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("saved definitions expired before native startup");
    let staged_ids =
        seed_installed_staged(&fixture.store, &search, [owner, second_owner, foreign]).await?;
    let recovered_dossiers =
        seed_installed_dossiers(&fixture.store, [owner, second_owner, foreign]).await?;
    let installed = std::env::var_os("SLOPSEARX_TEST_INSTALLED_MCP")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_ssx-mcp").into());
    let socket = valkey
        .strip_prefix("unix://")
        .ok_or("expected private Valkey socket")?;
    let config = std::path::Path::new(socket).with_file_name("installed-mcp.yaml");
    let endpoints = INSTALLED_TARGETS.map(|(engine, path)| (engine, provider.address, path));
    let mut engines = serde_json::Map::new();
    for &(engine, address, path) in &endpoints {
        engines.insert(
            engine.to_owned(),
            json!({
                "base_url": format!("http://{address}{path}"),
                "enabled": engine != "europepmc",
            }),
        );
    }
    std::fs::write(&config, serde_json::to_vec(&json!({"engines": engines}))?)?;
    assert!(
        crate::packaged_loopback::verify_bindings(&json!({"engines": {}}), &endpoints).is_err()
    );
    let altered =
        json!({"engines": {"openlibrary": {"base_url": "https://example.invalid/books"}}});
    assert!(crate::packaged_loopback::verify_bindings(&altered, &endpoints[4..5]).is_err());
    let denied_proxy = format!("http://{}", provider.address);
    let mut command = Command::new(&installed);
    command
        .env_clear()
        .env("SLOPSEARX_CONFIG", &config)
        .env("MCP_HOST", "127.0.0.1")
        .env("MCP_PORT", "0")
        // This fixture serves provider replies and never forwards outbound requests.
        .env("HTTP_PROXY", &denied_proxy)
        .env("HTTPS_PROXY", &denied_proxy)
        .env("NO_PROXY", "127.0.0.1")
        .env("ENGINE_NVD_API_KEY", "fixture-nvd")
        .env("ENGINE_GITHUB_API_KEY", "fixture-github")
        .env("ENGINE_REDDIT_API_KEY", "installed-reddit-fixture")
        .env("MCP_GRANT_SECURITY", "1")
        .env("MCP_GRANT_DEPENDENCY_DOSSIER", "1")
        .env("MCP_OAUTH_ISSUER_URL", issuer)
        .env_remove("MCP_NATIVE_HTTP_SESSION_MODE")
        .env_remove("MCP_NATIVE_LEGACY_SSE")
        .env("MCP_NATIVE_OAUTH_AUTHORITY", namespace)
        .env("MCP_NATIVE_TENANTS", format!("{owner},{second_owner}"))
        .env("MCP_GRANT_SAVED_SEARCHES", "1")
        .env("MCP_GRANT_SAVED_SEARCH_EVENTS", "1")
        .env("MCP_GRANT_RETRIEVAL_RECEIPTS", "1")
        .env("MCP_GRANT_STAGED_SEARCH", "1")
        .env("MCP_STAGED_MAX_DEADLINE_MS", "10000")
        .env("MCP_GRANT_RESEARCH", "1")
        .env("VALKEY_URL", valkey)
        .kill_on_drop(true);
    command.env(
        "ENGINE_OPENLIBRARY_BASE_URL",
        "https://example.invalid/books",
    );
    assert!(check_installed_config(&command).is_err());
    command.env_remove("ENGINE_OPENLIBRARY_BASE_URL");
    command.env("MCP_NATIVE_ENGINES", "nominatim");
    assert!(check_installed_config(&command).is_err());
    command.env_remove("MCP_NATIVE_ENGINES");
    check_installed_config(&command)?;
    for (key, value) in [
        ("MCP_STAGED_MAX_ENGINE_CALLS", "2x"),
        ("MCP_STAGED_MAX_ENGINE_CALLS", "0"),
        ("MCP_STAGED_MAX_DEADLINE_MS", "0"),
    ] {
        let rejected = tokio::time::timeout(
            Duration::from_secs(6),
            checked_installed_output(command.env(key, value)),
        )
        .await??;
        assert!(!rejected.status.success());
        assert!(
            String::from_utf8_lossy(&rejected.stderr)
                .contains(&format!("{key} must be a positive integer"))
        );
        command.env_remove(key);
    }
    let disabled = tokio::time::timeout(
        Duration::from_secs(6),
        checked_installed_output(command.env("MCP_NATIVE_ENGINES", "europepmc")),
    )
    .await??;
    assert!(!disabled.status.success());
    assert!(
        String::from_utf8_lossy(&disabled.stderr)
            .contains("selected adapter is disabled by configuration")
    );
    let expected_engines = [
        "wikipedia",
        "pypi",
        "nvd",
        "github",
        "openlibrary",
        "reddit",
        "greenhouse",
    ];
    command
        .env("MCP_NATIVE_ENGINES", expected_engines.join(","))
        .env("MCP_STAGED_MAX_ENGINE_CALLS", "2")
        .env("MCP_STAGED_MAX_DEADLINE_MS", "10000");
    let (child, address) = start_installed(&mut command).await?;
    let url = format!("http://{address}/mcp");
    let anonymous = reqwest::Client::builder().no_proxy().build()?;
    assert_eq!(
        anonymous
            .get(format!("http://{address}/sse"))
            .bearer_auth(issued[0].expose())
            .send()
            .await?
            .status(),
        404
    );
    let denied = anonymous
        .get(&url)
        .bearer_auth(issued[1].expose())
        .send()
        .await?;
    assert_eq!(denied.status(), 401);
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        reqwest::header::AUTHORIZATION,
        format!("Bearer {}", issued[0].expose()).parse()?,
    );
    let client = ()
        .serve(StreamableHttpClientTransport::with_client(
            reqwest::Client::builder()
                .no_proxy()
                .default_headers(headers)
                .build()?,
            StreamableHttpClientTransportConfig::with_uri(url.clone()),
        ))
        .await?;
    let status = call(&client, "slopsearx_get_service_status", json!({})).await;
    assert_eq!(status["workflow_health"]["research"]["available"], true);
    assert_eq!(
        status["workflow_health"]["dependency_dossier"]["available"],
        true
    );
    assert_eq!(
        status["workflow_health"]["staged_search"]["available"],
        true
    );
    assert_eq!(status["workflow_health"]["saved_search"]["available"], true);
    let caps = call(&client, "slopsearx_list_capabilities", json!({})).await;
    let engines = caps["engines"].as_array().expect("native catalog");
    assert_eq!(engines.len(), expected_engines.len());
    for name in expected_engines {
        assert!(
            engines
                .iter()
                .any(|engine| engine["name"] == name && engine["enabled"] == true)
        );
    }
    let mut package_source = None;
    for (engine, title) in [
        ("pypi", "installed-package"),
        ("nvd", "CVE-2025-12345"),
        ("github", "acme/installed-package"),
        ("openlibrary", "Installed Open Library"),
        ("reddit", "Installed Reddit fixture"),
    ] {
        let response = call(
            &client,
            "slopsearx_search",
            json!({"query":"installed-package","engines":[engine],"include":["results","engine_status"]}),
        )
        .await;
        assert!(!response.to_string().contains("installed-reddit-fixture"));
        let results = response["results"]
            .as_array()
            .unwrap_or_else(|| panic!("{engine}: {response}"));
        assert_eq!(results.len(), 1, "{engine}: {response}");
        if engine == "pypi" {
            let artifact = &response["meta"]["artifact"];
            assert_eq!(artifact["kind"], "snapshot");
            package_source = Some(artifact.clone());
        }
        assert!(
            results[0]["title"]
                .as_str()
                .is_some_and(|actual| actual.contains(title)),
            "{engine}: {response}"
        );
    }
    assert_eq!(book_calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(reddit_calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    let job_board = call(
        &client,
        "slopsearx_search",
        json!({"query":"Engineer at Acme","engines":["greenhouse"],"include":["results","engine_status"]}),
    )
    .await;
    assert_eq!(
        job_board["results"][0]["title"], "Installed Greenhouse Engineer",
        "{job_board}"
    );
    assert_eq!(
        greenhouse_calls.load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    let result = call(
        &client,
        "slopsearx_search",
        json!({"query":"migration","engines":["wikipedia"],"include":["results"]}),
    )
    .await;
    assert_eq!(result["results"][0]["title"], "Migration");
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    let result_id = result["results"][0]["result_id"]
        .as_str()
        .expect("native result handle");
    let mut second_headers = reqwest::header::HeaderMap::new();
    second_headers.insert(
        reqwest::header::AUTHORIZATION,
        format!("Bearer {}", issued[2].expose()).parse()?,
    );
    let second_client = ()
        .serve(StreamableHttpClientTransport::with_client(
            reqwest::Client::builder()
                .no_proxy()
                .default_headers(second_headers)
                .build()?,
            StreamableHttpClientTransportConfig::with_uri(url.clone()),
        ))
        .await?;
    let package_source = package_source.expect("native retained package snapshot");
    let dossier = verify_installed_dossier(
        &client,
        &second_client,
        package_source.clone(),
        &recovered_dossiers[..2],
    )
    .await?;
    let foreign_dossier = ResearchStore::new(fixture.store.clone(), TenantId::new(foreign)?)
        .load(&recovered_dossiers[2])
        .await;
    assert!(matches!(foreign_dossier, JobRead::Found(job)
        if job.state == "queued" && job.queries.iter().all(|query| query.attempts.is_empty())));
    let receipts = verify_installed_evidence(&client, &second_client, result_id).await?;
    let mut staged = verify_installed_staged(&client, &second_client, &staged_ids[..2]).await?;
    let foreign_staged = ssx_infra::valkey::staged::StagedStore::new(&fixture.store)
        .read(
            &TenantId::new(foreign)?,
            &staged_ids[2],
            ssx_application::snapshot::SnapshotClock::now(
                &ssx_infra::valkey::snapshot::SystemSnapshotClock,
            ),
        )
        .await
        .expect("retained foreign operation");
    assert!(matches!(
        foreign_staged,
        ssx_infra::valkey::staged::RecordRead::Found(record) if record.state() == "queued"
    ));
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);

    let args = json!({
        "question":"migration",
        "max_queries":1,
        "max_results":1,
        "initial_plan":[{"query":"migration","engines":["wikipedia"]}]
    });
    let queued_args = ssx_json::from_str(&args.to_string())?;
    let mut existing = Vec::new();
    for tenant in [foreign, second_owner] {
        let tenant = TenantId::new(tenant)?;
        let queued = w03_support::planning(fixture)
            .start(tenant.clone(), &queued_args)
            .await
            .expect("seed queued research");
        assert_eq!(queued.state, "queued");
        existing.push((
            ResearchStore::new(fixture.store.clone(), tenant),
            JobId::new(queued.job_id)?,
        ));
    }
    let mut composed = args;
    composed["source"] = package_source.clone();
    composed["idempotency_key"] = json!("installed-composed-research");
    let denied = call(&second_client, "slopsearx_start_research", composed.clone()).await;
    assert_eq!(denied["error"]["code"], "source_not_found", "{denied}");
    assert!(matches!(
        existing[1]
            .0
            .find_by_idempotency("installed-composed-research")
            .await,
        JobRead::Missing
    ));
    second_client.cancel().await?;
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    let (owner_job, concurrent) = tokio::join!(
        call(&client, "slopsearx_start_research", composed.clone()),
        call(&client, "slopsearx_start_research", composed.clone()),
    );
    assert_eq!(owner_job["job_id"], concurrent["job_id"], "{concurrent}");
    assert_ne!(owner_job["note"], concurrent["note"]);
    let owner_job_id = JobId::new(
        owner_job["job_id"]
            .as_str()
            .expect("owner research admitted"),
    )?;
    let owner_store = ResearchStore::new(fixture.store.clone(), TenantId::new(owner)?);
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let owner = owner_store.load(&owner_job_id).await;
            let allowed = existing[1].0.load(&existing[1].1).await;
            if [owner, allowed].iter().all(|record| {
                matches!(record, JobRead::Found(job) if job.state == "succeeded" || job.state == "partial")
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }).await?;
    let JobRead::Found(retained) = owner_store.load(&owner_job_id).await else {
        panic!("composed job was not retained");
    };
    let expected_source = ssx_json::from_str::<ssx_json::Value>(&package_source.to_string())?;
    assert_eq!(
        retained.workflow["composition"]["source"]["artifact"],
        expected_source
    );
    assert_eq!(retained.workflow["lineage"][0]["relation"], "derived_from");
    assert_eq!(retained.workflow["lineage"][0]["to"], expected_source);
    assert_eq!(retained.queries[0].engines, ["wikipedia"]);
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let foreign = existing[0].0.load(&existing[0].1).await;
    assert!(
        matches!(foreign, JobRead::Found(job) if job.state == "queued" && job.queries.iter().all(|query| query.attempts.is_empty()))
    );

    tokio::time::timeout(Duration::from_secs(15), async {
        for (store, expiry_key) in scheduled_stores[..2].iter().zip(&expiry_keys) {
            loop {
                let definition = store
                    .load(&schedule)
                    .await
                    .expect("read persisted schedule")
                    .expect("seeded schedule");
                let expired = fixture.store.get(expiry_key).await;
                if definition.latest_run_id.is_some() && matches!(expired, Read::Found(_)) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        }
    })
    .await
    .expect("native server recovered the scheduled runs and expiry markers");
    let untouched = scheduled_stores[2]
        .load(&schedule)
        .await
        .expect("read persisted foreign schedule")
        .expect("foreign schedule");
    assert_eq!(untouched.revision, 1);
    assert!(untouched.latest_run_id.is_none());
    assert!(matches!(
        fixture.store.get(&expiry_keys[2]).await,
        Read::Missing
    ));

    let created = call(&client, "slopsearx_create_saved_search",
        json!({"query":"installed MCP", "engines":["wikipedia"], "interval_seconds":60, "start_immediately":false})).await;
    let id = created["search_id"]
        .as_str()
        .expect("installed registry persisted a saved definition");
    let store = SavedStore::new(fixture.store.clone(), TenantId::new(owner)?);
    let found = store
        .load(&ssx_domain::SavedSearchId::new(id)?)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found.query, "installed MCP");
    catalog::verify(
        RawGateway::connect(
            url.clone(),
            Some(issued[0].expose().to_owned()),
            Duration::from_secs(5),
        )
        .await?,
    )
    .await?;
    let gateway = RawGateway::connect(
        url,
        Some(issued[0].expose().to_owned()),
        Duration::from_secs(5),
    )
    .await?;
    let (server_io, client_io) = tokio::io::duplex(65536);
    let (input, output) = tokio::io::split(server_io);
    let stop = CancellationToken::new();
    let _stop_on_drop = stop.clone().drop_guard();
    let forwarder = tokio::spawn(gateway.stdio_with_io(input, output, stop.clone()));
    let forwarded = ().serve(client_io).await?;
    let job_args = json!({"job_id":owner_job_id.as_str()});
    let direct_job = call(&client, "slopsearx_get_job", job_args.clone()).await;
    assert_eq!(direct_job["job_id"], owner_job_id.as_str());
    assert_eq!(
        call(&forwarded, "slopsearx_get_job", job_args).await,
        direct_job
    );
    let calls_at_boundary = calls.load(std::sync::atomic::Ordering::SeqCst);
    let replay = call(&forwarded, "slopsearx_start_research", composed.clone()).await;
    assert_eq!(replay["job_id"], owner_job_id.as_str(), "{replay}");
    assert_eq!(replay["note"], "returned existing job for idempotency_key");
    let mut malformed = composed.clone();
    malformed["source"] = json!({"version":1});
    let rejected = call(&forwarded, "slopsearx_start_research", malformed).await;
    assert_eq!(rejected["error"]["code"], "source_malformed", "{rejected}");
    composed["question"] = json!("conflicting request");
    let rejected = call(&forwarded, "slopsearx_start_research", composed).await;
    assert_eq!(
        rejected["error"]["code"], "idempotency_conflict",
        "{rejected}"
    );
    verify_gateway_workflow_boundaries(
        &client,
        &forwarded,
        existing[1].1.as_str(),
        recovered_dossiers[1].as_str(),
        staged_ids[1].as_str(),
        &dossier["job_id"],
    )
    .await;
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        calls_at_boundary
    );
    let forwarded_definition = call(
        &forwarded,
        "slopsearx_get_saved_search",
        json!({"search_id": id}),
    )
    .await;
    assert_eq!(created, forwarded_definition);
    let forwarded_dossier = call(
        &forwarded,
        "slopsearx_get_dependency_dossier",
        json!({"job_id": dossier["job_id"]}),
    )
    .await;
    assert_eq!(forwarded_dossier, dossier);
    let forwarded_receipts = call(
        &forwarded,
        ssx_mcp::evidence::tools::TOOL_NAMES[1],
        json!({"result_id": result_id}),
    )
    .await;
    assert_eq!(receipts, forwarded_receipts);
    let mut forwarded_staged = call(
        &forwarded,
        "slopsearx_get_staged_search",
        json!({"operation_id":staged["operation_id"],"max_results":1}),
    )
    .await;
    // Each read measures elapsed wall-clock time since admission.
    for response in [&mut staged, &mut forwarded_staged] {
        let elapsed = response["meta"]
            .as_object_mut()
            .and_then(|meta| meta.remove("elapsed_ms"));
        assert!(elapsed.is_some_and(|value| value.is_u64()));
    }
    assert_eq!(staged, forwarded_staged);
    forwarded.cancel().await?;
    stop.cancel();
    tokio::time::timeout(Duration::from_secs(5), forwarder).await???;
    client.cancel().await?;
    stop_installed(child, address).await?;
    for grant in [
        "MCP_GRANT_SECURITY",
        "MCP_GRANT_DEPENDENCY_DOSSIER",
        "MCP_GRANT_SAVED_SEARCHES",
        "MCP_GRANT_SAVED_SEARCH_EVENTS",
        "MCP_GRANT_RETRIEVAL_RECEIPTS",
        "MCP_GRANT_STAGED_SEARCH",
    ] {
        command.env_remove(grant);
    }
    let (child, address) = start_installed(&mut command).await?;
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        reqwest::header::AUTHORIZATION,
        format!("Bearer {}", issued[0].expose()).parse()?,
    );
    let research_only = ()
        .serve(StreamableHttpClientTransport::with_client(
            reqwest::Client::builder()
                .no_proxy()
                .default_headers(headers)
                .build()?,
            StreamableHttpClientTransportConfig::with_uri(format!("http://{address}/mcp")),
        ))
        .await?;
    let tools = research_only.list_all_tools().await?;
    assert!(
        !tools
            .iter()
            .any(|tool| tool.name.as_ref() == "slopsearx_start_dependency_dossier")
    );
    let job = call(
        &research_only,
        "slopsearx_start_research",
        json!({
            "question":"research-only artifact composition",
            "source":package_source,
            "initial_plan":[{"query":"migration","engines":["wikipedia"]}],
        }),
    )
    .await;
    let job_id = JobId::new(job["job_id"].as_str().expect("research-only job admitted"))?;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match owner_store.load(&job_id).await {
                JobRead::Found(job) if matches!(job.state.as_str(), "succeeded" | "partial") => {
                    break;
                }
                JobRead::Found(job) if matches!(job.state.as_str(), "queued" | "running") => {}
                other => panic!("research-only job did not run: {other:?}"),
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await?;
    research_only.cancel().await?;
    stop_installed(child, address).await?;
    verify_installed_session_mode(&mut command, issued[0].expose(), issued[2].expose()).await?;
    verify_installed_legacy_sse(&mut command, issued[0].expose(), issued[2].expose()).await?;
    if let Some(haproxy) = std::env::var_os("SLOPSEARX_TEST_MCP_PROXY") {
        proxy::verify(
            &mut command,
            &haproxy,
            &config.with_file_name("installed-mcp-proxy.cfg"),
            issued[0].expose(),
        )
        .await?;
    }
    provider.shutdown().await?;
    println!("W09_INSTALLED_MCP_COMPLETE");
    println!(
        "W09_O04_MCP_BINARY={}",
        std::path::Path::new(&installed).display()
    );
    println!("W09_O04_MCP_HARNESS={}", std::env::current_exe()?.display());
    Ok(())
}

#[cfg(unix)]
async fn verify_installed_session_mode(
    command: &mut tokio::process::Command,
    owner_token: &str,
    other_token: &str,
) -> Result<()> {
    let rejected = tokio::time::timeout(
        Duration::from_secs(6),
        checked_installed_output(command.env("MCP_NATIVE_HTTP_SESSION_MODE", "unsupported")),
    )
    .await??;
    assert!(!rejected.status.success());
    assert!(
        String::from_utf8_lossy(&rejected.stderr)
            .contains("MCP_NATIVE_HTTP_SESSION_MODE must be stateless or stateful")
    );

    command.env("MCP_NATIVE_HTTP_SESSION_MODE", "stateful");
    let (child, address) = start_installed(command).await?;
    let http = reqwest::Client::builder().no_proxy().build()?;
    let url = format!("http://{address}/mcp");
    let (survivor, survivor_address) = start_installed(command).await?;
    assert_ne!(address, survivor_address);
    let survivor_url = format!("http://{survivor_address}/mcp");
    let session = initialize_stateful(&http, &url, owner_token).await?;
    let initialized = |url: &str, token: &str, session: &str| {
        http.post(url)
            .bearer_auth(token)
            .header("accept", "application/json, text/event-stream")
            .header("mcp-session-id", session)
            .header("mcp-protocol-version", "2025-11-25")
            .json(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
    };
    assert_eq!(
        initialized(&url, other_token, &session)
            .send()
            .await?
            .status(),
        404
    );
    assert_eq!(
        initialized(&url, owner_token, &session)
            .send()
            .await?
            .status(),
        202
    );
    assert_eq!(
        initialized(&survivor_url, owner_token, &session)
            .send()
            .await?
            .status(),
        404
    );
    stop_installed(child, address).await?;
    assert_eq!(
        initialized(&survivor_url, owner_token, &session)
            .send()
            .await?
            .status(),
        404
    );

    let replacement = initialize_stateful(&http, &survivor_url, owner_token).await?;
    assert_ne!(replacement, session);
    assert_eq!(
        initialized(&survivor_url, owner_token, &replacement)
            .send()
            .await?
            .status(),
        202
    );
    let deleted = http
        .delete(&survivor_url)
        .bearer_auth(owner_token)
        .header("accept", "application/json, text/event-stream")
        .header("mcp-session-id", &replacement)
        .header("mcp-protocol-version", "2025-11-25")
        .send()
        .await?;
    assert_eq!(deleted.status(), 202);
    assert_eq!(
        initialized(&survivor_url, owner_token, &replacement)
            .send()
            .await?
            .status(),
        404
    );
    stop_installed(survivor, survivor_address).await?;
    println!("W09_INSTALLED_MCP_STATEFUL_SESSION_COMPLETE");
    Ok(())
}

#[cfg(unix)]
async fn initialize_stateful(http: &reqwest::Client, url: &str, token: &str) -> Result<String> {
    let response = http
        .post(url)
        .bearer_auth(token)
        .header("accept", "application/json, text/event-stream")
        .json(&installed_initialize("installed-session-test"))
        .send()
        .await?;
    assert_eq!(response.status(), 200);
    let session = response.headers()["mcp-session-id"].to_str()?.to_owned();
    let _ = response.bytes().await?;
    Ok(session)
}

#[cfg(unix)]
fn installed_initialize(client: &str) -> serde_json::Value {
    json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": "2025-11-25", "capabilities": {},
            "clientInfo": {"name": client, "version": "1"}
        }
    })
}

#[cfg(unix)]
async fn verify_installed_legacy_sse(
    command: &mut tokio::process::Command,
    owner_token: &str,
    other_token: &str,
) -> Result<()> {
    let rejected = tokio::time::timeout(
        Duration::from_secs(6),
        checked_installed_output(command.env("MCP_NATIVE_LEGACY_SSE", "unsupported")),
    )
    .await??;
    assert!(!rejected.status.success());
    assert!(
        String::from_utf8_lossy(&rejected.stderr).contains("MCP_NATIVE_LEGACY_SSE must be 0 or 1")
    );

    // Exercise legacy SSE with stateful Streamable HTTP still enabled.
    let (child, address) = start_installed(command.env("MCP_NATIVE_LEGACY_SSE", "1")).await?;
    let http = reqwest::Client::builder().no_proxy().build()?;
    let base = format!("http://{address}");
    let sse = format!("{base}/sse");
    let (survivor, survivor_address) = start_installed(command).await?;
    assert_ne!(address, survivor_address);
    let survivor_base = format!("http://{survivor_address}");
    assert_eq!(http.get(&sse).send().await?.status(), 401);
    let mut stream = http.get(&sse).bearer_auth(owner_token).send().await?;
    assert_eq!(stream.status(), 200);
    let mut pending = Vec::new();
    let (kind, endpoint) = super::legacy_event(&mut stream, &mut pending).await?;
    assert_eq!(kind, "endpoint");
    assert!(endpoint.starts_with("/messages/?session_id="));
    let post = format!("{base}{endpoint}");
    let initialize = installed_initialize("installed-legacy-test");
    let misplaced = format!("{survivor_base}{endpoint}");
    let try_misplaced = || {
        http.post(&misplaced)
            .bearer_auth(owner_token)
            .json(&initialize)
    };
    assert_eq!(try_misplaced().send().await?.status(), 404);
    assert_eq!(
        http.post(&post).json(&initialize).send().await?.status(),
        401
    );
    assert_eq!(
        http.post(&post)
            .bearer_auth(other_token)
            .json(&initialize)
            .send()
            .await?
            .status(),
        404
    );
    verify_legacy_tool_catalog(&http, &post, owner_token, &mut stream, &mut pending).await?;
    stop_installed(child, address).await?;
    assert!(
        tokio::time::timeout(Duration::from_secs(2), stream.chunk())
            .await??
            .is_none()
    );
    assert_eq!(try_misplaced().send().await?.status(), 404);

    let mut stream = http
        .get(format!("{survivor_base}/sse"))
        .bearer_auth(owner_token)
        .send()
        .await?;
    assert_eq!(stream.status(), 200);
    let mut pending = Vec::new();
    let (kind, replacement) = super::legacy_event(&mut stream, &mut pending).await?;
    assert_eq!(kind, "endpoint");
    assert!(replacement.starts_with("/messages/?session_id="));
    assert_ne!(replacement, endpoint);
    let post = format!("{survivor_base}{replacement}");
    verify_legacy_tool_catalog(&http, &post, owner_token, &mut stream, &mut pending).await?;
    stop_installed(survivor, survivor_address).await?;
    println!("W09_INSTALLED_MCP_LEGACY_SSE_COMPLETE");
    Ok(())
}

#[cfg(unix)]
async fn verify_legacy_tool_catalog(
    http: &reqwest::Client,
    post: &str,
    owner_token: &str,
    stream: &mut reqwest::Response,
    pending: &mut Vec<u8>,
) -> Result<()> {
    assert_eq!(
        http.post(post)
            .bearer_auth(owner_token)
            .json(&installed_initialize("installed-legacy-test"))
            .send()
            .await?
            .status(),
        202
    );
    let (kind, initialized) = super::legacy_event(stream, pending).await?;
    assert_eq!(kind, "message");
    let response: serde_json::Value = serde_json::from_str(&initialized)?;
    assert_eq!(response["id"], 1);
    assert!(response["result"]["serverInfo"]["name"].is_string());
    let notified = http
        .post(post)
        .bearer_auth(owner_token)
        .json(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
        .send()
        .await?;
    assert_eq!(notified.status(), 202);
    let listed = http
        .post(post)
        .bearer_auth(owner_token)
        .json(&json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))
        .send()
        .await?;
    assert_eq!(listed.status(), 202);
    let (_, listing) = super::legacy_event(stream, pending).await?;
    let listing: serde_json::Value = serde_json::from_str(&listing)?;
    assert_eq!(listing["id"], 2);
    assert!(
        !listing["result"]["tools"]
            .as_array()
            .ok_or("missing legacy tool catalog")?
            .is_empty()
    );
    Ok(())
}

#[cfg(unix)]
const INSTALLED_TARGETS: [(&str, &str); 8] = [
    ("wikipedia", "/w/api.php"),
    ("pypi", ""),
    ("nvd", "/nvd"),
    ("github", ""),
    ("openlibrary", "/openlibrary"),
    ("europepmc", "/europepmc"),
    ("reddit", "/reddit"),
    ("greenhouse", "/greenhouse"),
];

#[cfg(unix)]
fn check_installed_config(command: &tokio::process::Command) -> Result<()> {
    let address: std::net::SocketAddr = command
        .as_std()
        .get_envs()
        .find(|(key, _)| *key == "HTTP_PROXY")
        .and_then(|(_, value)| value)
        .and_then(std::ffi::OsStr::to_str)
        .and_then(|url| url.strip_prefix("http://"))
        .ok_or("packaged MCP requires the private loopback fixture")?
        .parse()?;
    let endpoints = INSTALLED_TARGETS.map(|(engine, path)| (engine, address, path));
    crate::packaged_loopback::verify_config(&endpoints, command.as_std())?;
    Ok(())
}

#[cfg(unix)]
async fn checked_installed_output(
    command: &mut tokio::process::Command,
) -> Result<std::process::Output> {
    check_installed_config(command)?;
    Ok(command.output().await?)
}

#[cfg(unix)]
async fn start_installed(
    command: &mut tokio::process::Command,
) -> Result<(tokio::process::Child, std::net::SocketAddr)> {
    check_installed_config(command)?;
    let mut child = command
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::inherit())
        .spawn()?;
    use tokio::io::AsyncBufReadExt;
    let mut lines = tokio::io::BufReader::new(child.stdout.take().unwrap()).lines();
    let startup = tokio::time::timeout(Duration::from_secs(15), lines.next_line())
        .await??
        .ok_or("native MCP child exited before readiness")?;
    let ready: serde_json::Value = serde_json::from_str(&startup)?;
    let address: std::net::SocketAddr = ready["address"]
        .as_str()
        .ok_or("missing MCP address")?
        .parse()?;
    assert!(address.ip().is_loopback());
    Ok((child, address))
}

#[cfg(unix)]
async fn stop_installed(
    mut child: tokio::process::Child,
    address: std::net::SocketAddr,
) -> Result<()> {
    let stopped = tokio::process::Command::new("kill")
        .args(["-TERM", &child.id().unwrap().to_string()])
        .status()
        .await?;
    assert!(stopped.success());
    assert!(
        tokio::time::timeout(Duration::from_secs(6), child.wait())
            .await??
            .success()
    );
    assert!(tokio::net::TcpStream::connect(address).await.is_err());
    Ok(())
}

#[cfg(unix)]
async fn verify_gateway_workflow_boundaries<
    S: rmcp::Service<rmcp::RoleClient>,
    G: rmcp::Service<rmcp::RoleClient>,
>(
    direct: &rmcp::service::RunningService<rmcp::RoleClient, S>,
    gateway: &rmcp::service::RunningService<rmcp::RoleClient, G>,
    foreign_job: &str,
    foreign_dossier: &str,
    foreign_operation: &str,
    owned_dossier: &serde_json::Value,
) {
    for (tool, args, expected) in [
        (
            "slopsearx_get_job",
            json!({"job_id":foreign_job}),
            "invalid_job_id",
        ),
        (
            "slopsearx_get_dependency_dossier",
            json!({"job_id":foreign_dossier}),
            "invalid_job_id",
        ),
        (
            "slopsearx_get_staged_search",
            json!({"operation_id":foreign_operation}),
            "invalid_operation_id",
        ),
        (
            "slopsearx_get_dependency_dossier",
            json!({"job_id":owned_dossier,"max_results":0}),
            "invalid_input",
        ),
        (
            "slopsearx_get_artifact_lineage",
            json!({"artifact":{"version":1}}),
            "invalid_input",
        ),
        (
            "slopsearx_search_targeted",
            json!({"query":"installed policy boundary","engines":["wikipedia","hibp"]}),
            "invalid_scope",
        ),
    ] {
        let result = call(direct, tool, args.clone()).await;
        assert_eq!(result["error"]["code"], expected, "{tool}: {result}");
        assert_eq!(
            call(gateway, tool, args).await,
            result,
            "{tool} via gateway"
        );
    }
}

#[cfg(unix)]
async fn seed_installed_dossiers(
    store: &Arc<ssx_infra::valkey::Valkey>,
    tenants: [&str; 3],
) -> Result<Vec<ssx_domain::JobId>> {
    use ssx_application::{
        composition::{ResolvedSource, SourceStatus},
        dependency_dossier::{Identity, Limits, plan},
        snapshot::SnapshotRepository,
    };
    use ssx_domain::{
        ArtifactKind, ArtifactRef, QueryId, ScopeDecision, SearchResult, SearchSnapshot,
        SnapshotId, WallClockExpiry, WallClockTimestamp,
    };
    use ssx_infra::{
        search::{SearchClock, SystemSearchClock},
        valkey::{research::ResearchStore, snapshot::ValkeySnapshots},
    };

    let now = SystemSearchClock.capture().0;
    let deadline = WallClockTimestamp::new(now.seconds() + 120.0)?;
    let mut ids = Vec::new();
    for (index, tenant) in tenants.into_iter().enumerate() {
        let tenant = TenantId::new(tenant)?;
        let id = ssx_domain::JobId::new(format!("recovered-dossier-{index}"))?;
        let identity = Identity::new("pypi", "installed-package", Some("1.0"), None, None)
            .map_err(|error| error.message)?;
        let snapshot_id = SnapshotId::new(format!("recovered-dossier-source-{index}"))?;
        let query_id = QueryId::new(format!("recovered-dossier-query-{index}"))?;
        let query = "retained fixture package";
        let snapshot = SearchSnapshot::new(
            snapshot_id.clone(),
            query.into(),
            query_id.clone(),
            vec![SearchResult {
                url: "https://pypi.org/project/installed-package/".into(),
                engine: "pypi".into(),
                ..Default::default()
            }],
            ScopeDecision {
                selected_engines: vec!["pypi".into()],
                ..Default::default()
            },
            tenant.clone(),
            now,
            Some(WallClockExpiry::new(deadline.seconds())?),
        )?;
        ValkeySnapshots::new(store.clone())
            .create(&snapshot, std::num::NonZeroU64::new(120).unwrap())
            .await
            .map_err(|error| format!("seed recovered dossier source: {error:?}"))?;
        let source = ResolvedSource {
            artifact: ArtifactRef::new(ArtifactKind::Snapshot, snapshot_id.as_str())?,
            status: SourceStatus::Live,
            result_ids: vec![format!("{snapshot_id}:0")],
            query: Some(query.into()),
            details: ssx_json::json!({
                "query_id": query_id.as_str(),
                "result_count": 1,
                "included_result_count": 1
            }),
        };
        let job = plan(
            identity,
            &tenant,
            id.as_str(),
            now,
            deadline,
            None,
            Some(&source),
            &Limits {
                queries: 6,
                results: 20,
                max_results: 2,
            },
        )
        .map_err(|error| error.message)?;
        let (_, created) = ResearchStore::new(store.clone(), tenant)
            .create(&job)
            .await
            .map_err(|error| format!("seed recovered dossier: {error:?}"))?;
        assert!(created);
        ids.push(id);
    }
    Ok(ids)
}

#[cfg(unix)]
async fn verify_installed_dossier<S: rmcp::Service<rmcp::RoleClient>>(
    owner: &rmcp::service::RunningService<rmcp::RoleClient, S>,
    second: &rmcp::service::RunningService<rmcp::RoleClient, S>,
    source: serde_json::Value,
    recovered: &[ssx_domain::JobId],
) -> Result<serde_json::Value> {
    const START: &str = "slopsearx_start_dependency_dossier";
    const GET: &str = "slopsearx_get_dependency_dossier";

    let tools = owner.list_all_tools().await?;
    for name in [START, GET] {
        assert!(
            tools.iter().any(|tool| tool.name.as_ref() == name),
            "{name}"
        );
    }
    for (client, job_id) in [owner, second].into_iter().zip(recovered) {
        let args = json!({"job_id": job_id.as_str()});
        tokio::time::timeout(Duration::from_secs(12), async {
            loop {
                let report = call(client, GET, args.clone()).await;
                match report["state"].as_str() {
                    Some("succeeded") => break,
                    Some("queued" | "running") => {}
                    _ => panic!("startup dossier failed: {report}"),
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await?;
    }
    let args = json!({
        "ecosystem": "pypi",
        "package": "installed-package",
        "version": "1.0",
        "repository": "acme/installed-package",
        "source": source,
        "idempotency_key": "installed-dossier-source",
    });
    let denied = call(second, START, args.clone()).await;
    assert_eq!(denied["error"]["code"], "source_not_found", "{denied}");
    let admitted = call(owner, START, args.clone()).await;
    assert_eq!(admitted["replay"], false, "{admitted}");
    let replay = call(owner, START, args).await;
    assert_eq!(replay["replay"], true, "{replay}");
    assert_eq!(replay["job_id"], admitted["job_id"]);
    let read = json!({"job_id": admitted["job_id"]});
    let foreign = call(second, GET, read.clone()).await;
    let missing = call(second, GET, json!({"job_id": "unknown-installed-dossier"})).await;
    assert_eq!(foreign, missing);
    let report = tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            let report = call(owner, GET, read.clone()).await;
            match report["state"].as_str() {
                Some("succeeded") => break report,
                Some("queued" | "running") => {}
                _ => panic!("composed dossier failed: {report}"),
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await?;
    assert_eq!(
        report["resolved_package_identity"]["version_match"],
        "exact"
    );
    assert_eq!(
        report["sections"]["repository_records"]["state"],
        "available"
    );
    assert_eq!(report["sections"]["advisory_leads"]["state"], "available");
    Ok(report)
}

#[cfg(unix)]
async fn verify_installed_evidence<S: rmcp::Service<rmcp::RoleClient>>(
    owner: &rmcp::service::RunningService<rmcp::RoleClient, S>,
    other_tenant: &rmcp::service::RunningService<rmcp::RoleClient, S>,
    result_id: &str,
) -> Result<serde_json::Value> {
    let [submit, read, export, resolve] = ssx_mcp::evidence::tools::TOOL_NAMES;
    let tools = owner.list_all_tools().await?;
    for name in [submit, read, export, resolve] {
        assert!(
            tools.iter().any(|tool| tool.name.as_ref() == name),
            "{name}"
        );
    }
    let observation = json!({
        "result_id": result_id,
        "retriever": "installed-fixture",
        "idempotency_key": "same-observation",
        "status": "succeeded",
        "captured_at": "2026-09-11T04:00:00Z",
        "final_url": "https://captured.example/final",
        "capture_ref": "capture://installed-fixture",
    });
    let created = call(owner, submit, observation.clone()).await;
    assert_eq!(created["state"], "created", "{created}");
    assert_eq!(created["receipt"]["observations_verified"], false);
    let replayed = call(owner, submit, observation).await;
    assert_eq!(replayed["state"], "replayed");
    assert_eq!(
        replayed["receipt"]["receipt_id"],
        created["receipt"]["receipt_id"]
    );

    let args = json!({"result_id": result_id});
    let receipts = call(owner, read, args.clone()).await;
    assert_eq!(receipts["total"], 1);
    assert_eq!(receipts["source_snapshot_status"], "live");
    let denied = call(other_tenant, read, args).await;
    assert_eq!(denied["error"]["code"], "invalid_result_id");
    let manifest = call(owner, export, json!({"result_ids":[result_id]})).await;
    assert_eq!(
        manifest["items"][0]["receipts"][0]["receipt_id"],
        created["receipt"]["receipt_id"]
    );
    let artifact = &created["receipt"]["artifact"];
    let lineage = call(owner, resolve, json!({"artifact":artifact,"max_depth":1})).await;
    assert_eq!(lineage["root"], *artifact);
    assert_eq!(lineage["nodes"][0]["status"], "live");
    let malformed = call(owner, resolve, json!({"artifact":{"version":1}})).await;
    assert_eq!(malformed["error"]["code"], "invalid_input");
    Ok(receipts)
}

#[cfg(unix)]
async fn seed_installed_staged(
    backend: &ssx_infra::valkey::Valkey,
    search: &ssx_application::policy::PolicyService,
    tenants: [&str; 3],
) -> Result<Vec<ssx_domain::StagedSearchId>> {
    use ssx_application::{
        snapshot::SnapshotClock,
        staged::{Input, Limits, Plan},
    };
    use ssx_infra::valkey::{snapshot::SystemSnapshotClock, staged::StagedStore};
    let limits = Limits {
        granted: true,
        deadline_ms: 10_000,
        engine_calls: 2,
    };
    let input = Input {
        query: "staged".into(),
        objectives: ssx_json::json!({"deadline_ms":10000,"max_engine_calls":2}),
        initial_scope: ssx_json::json!({"engines":["wikipedia"]}),
        fallback_scope: None,
        allow_scope_expansion: false,
        filters: None,
    };
    let plan = Plan::build(search, &limits, &input).expect("build retained staged plan");
    let scopes: Vec<_> = plan.scopes.iter().collect();
    let store = StagedStore::new(backend);
    let mut ids = Vec::new();
    for (index, tenant) in tenants.into_iter().enumerate() {
        let tenant = TenantId::new(tenant)?;
        let id = ssx_domain::StagedSearchId::new(format!("installed-staged-{index}"))?;
        let now = SystemSnapshotClock.now();
        let record = plan
            .record(&tenant, &id, now.seconds())
            .expect("build retained staged record");
        let admitted = store
            .admit(search, &record, "pre-start", &scopes, now)
            .await
            .expect("persist operation before native startup");
        assert!(admitted.record.is_some());
        ids.push(id);
    }
    Ok(ids)
}

#[cfg(unix)]
async fn verify_installed_staged<S: rmcp::Service<rmcp::RoleClient>>(
    owner: &rmcp::service::RunningService<rmcp::RoleClient, S>,
    other_tenant: &rmcp::service::RunningService<rmcp::RoleClient, S>,
    retained: &[ssx_domain::StagedSearchId],
) -> Result<serde_json::Value> {
    let [preview, submit, get, retry] = [
        "slopsearx_preview_staged_search",
        "slopsearx_search_staged",
        "slopsearx_get_staged_search",
        "slopsearx_retry_staged_search",
    ];
    for (client, id) in [owner, other_tenant].into_iter().zip(retained) {
        assert_eq!(
            completed_staged(client, id.as_str()).await?["state"],
            "completed"
        );
    }
    let denied = call(
        other_tenant,
        get,
        json!({"operation_id":retained[0].as_str()}),
    )
    .await;
    assert_eq!(denied["error"]["code"], "invalid_operation_id");

    let mut input = json!({"query":"staged","initial_scope":{"engines":["wikipedia"]},"objectives":{"deadline_ms":30000,"max_engine_calls":8}});
    let proposal = call(owner, preview, input.clone()).await;
    assert_eq!(proposal["dispatch"], false, "{proposal}");
    assert_eq!(proposal["objectives"]["effective"]["deadline_ms"], 10000);
    assert_eq!(proposal["objectives"]["effective"]["max_engine_calls"], 2);
    let mut from_missing_report = input.clone();
    let missing_report = ssx_domain::canonical::composite_artifact_id(&["missing", "report"])?;
    let source =
        ssx_domain::ArtifactRef::new(ssx_domain::ArtifactKind::SavedReport, missing_report)?;
    let object = from_missing_report
        .as_object_mut()
        .expect("staged submission");
    object.remove("query");
    object.insert("source".into(), serde_json::to_value(source.to_value())?);
    object.insert(
        "idempotency_key".into(),
        json!("installed-missing-saved-report"),
    );
    let missing = call(owner, submit, from_missing_report).await;
    assert_eq!(missing["error"]["code"], "source_not_found");
    input["idempotency_key"] = json!("installed-direct-stage");
    input["max_results"] = json!(1);
    let admitted = call(owner, submit, input.clone()).await;
    let id = admitted["operation_id"]
        .as_str()
        .ok_or("installed staged operation ID")?;
    assert_eq!(admitted["plan_digest"], proposal["plan_digest"]);
    assert_eq!(call(owner, submit, input).await["operation_id"], id);
    let completed = completed_staged(owner, id).await?;
    let retry_result = call(
        owner,
        retry,
        json!({"operation_id":id,"retry_key":"completed"}),
    )
    .await;
    assert_eq!(retry_result["error"]["code"], "no_retryable_work");
    Ok(completed)
}

#[cfg(unix)]
async fn completed_staged<S: rmcp::Service<rmcp::RoleClient>>(
    client: &rmcp::service::RunningService<rmcp::RoleClient, S>,
    id: &str,
) -> Result<serde_json::Value> {
    let completed = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let current = call(
                client,
                "slopsearx_get_staged_search",
                json!({"operation_id":id,"max_results":1}),
            )
            .await;
            match current["state"].as_str() {
                Some("queued" | "running") => tokio::time::sleep(Duration::from_millis(25)).await,
                Some("completed") => break current,
                _ => panic!("unexpected staged operation: {current}"),
            }
        }
    })
    .await?;
    assert_eq!(completed["results"][0]["title"], "Staged");
    Ok(completed)
}
