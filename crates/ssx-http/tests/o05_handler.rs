//! Actual HTTP handler failure and payload projection through the native router.
#![cfg(unix)]

#[path = "../../ssx-infra/tests/support/packaged_loopback.rs"]
#[allow(dead_code)]
mod packaged_loopback;

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::ConnectInfo,
    http::Request,
};
use ssx_application::{
    NoopSink, PortFuture, SearchEngine,
    cache::RoutingIdentity,
    policy::{PolicyService, SearchPolicy},
    scope::{CatalogSnapshot, EngineCapability, ScopeResolver},
};
use ssx_domain::{AdapterResponse, SearchRequest, SearchResult};
use ssx_http::{HttpState, html::PublicHtml, native};
use ssx_infra::{
    adapters::{source_json, source_payload},
    observability::{Options, Telemetry},
    search::{
        ClientAdmission, EngineBinding, SearchConfig, SearchDependencies, SearchService,
        SystemSearchClock,
    },
};
use ssx_json::{Value, json};
use std::{
    collections::BTreeMap,
    future,
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::Notify;
use tower::ServiceExt;

const SOURCE: &[u8] = br#"{"note":"\ud800"}"#;
const ENGINE: &str = "source-payload";

struct Payload(Arc<AtomicUsize>);
impl SearchEngine for Payload {
    fn search<'a>(&'a self, _: &'a SearchRequest) -> PortFuture<'a, AdapterResponse> {
        Box::pin(async {
            self.0.fetch_add(1, Ordering::Relaxed);
            let raw = source_json::from_slice(SOURCE, None).await.unwrap();
            let note = raw.get("note").unwrap();
            assert_eq!(note.as_text().unwrap().codepoints(), [0xd800]);
            assert_eq!(note.project(), Err(source_json::ProjectionError::Unicode));
            let data = source_payload::project_field(&raw).unwrap();
            AdapterResponse {
                results: vec![SearchResult {
                    url: "https://example.invalid/payload".into(),
                    title: "Source payload witness".into(),
                    engine: ENGINE.into(),
                    payload: Some(json!({"domain":"security","type":"vulnerability","data":data})),
                    ..Default::default()
                }],
                ..Default::default()
            }
        })
    }
}

#[derive(Default)]
struct Admission {
    entered_wait: Notify,
}
impl ClientAdmission for Admission {
    fn acquire<'a>(&'a self, client: &'a str) -> PortFuture<'a, bool> {
        Box::pin(async move {
            match client {
                "127.0.0.2" => panic!("O05 injected HTTP admission panic"),
                "127.0.0.3" => {
                    self.entered_wait.notify_one();
                    future::pending().await
                }
                "127.0.0.1" => true,
                _ => panic!("unexpected peer address"),
            }
        })
    }
}

fn request(target: &str, peer: &str) -> Request<Body> {
    Request::builder()
        .uri(target)
        .extension(ConnectInfo(peer.parse::<SocketAddr>().unwrap()))
        .body(Body::empty())
        .unwrap()
}

async fn failure_metrics(router: &Router) -> [u64; 2] {
    let response = router
        .clone()
        .oneshot(request("/metrics", "127.0.0.1:1234"))
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let bytes = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
    let text = std::str::from_utf8(&bytes).unwrap();
    [
        "slopsearx_http_search_completed_total",
        "slopsearx_http_search_duration_seconds_count",
    ]
    .map(|series| {
        let prefix = format!("{series}{{outcome=\"failure\"}} ");
        let mut values = text.lines().filter_map(|line| line.strip_prefix(&prefix));
        let count = values.next().map_or(0, |value| value.parse().unwrap());
        assert!(values.next().is_none(), "duplicate failure series");
        count
    })
}

#[tokio::test]
#[ignore = "O05 requires the guarded no-Python runner"]
async fn native_payload_and_abnormal_search_accounting() {
    packaged_loopback::verify_current_isolation().unwrap();
    let dispatches = Arc::new(AtomicUsize::new(0));
    let admission = Arc::new(Admission::default());
    let telemetry = Telemetry::new(
        Options {
            audit: false,
            ..Default::default()
        },
        None,
        vec![ENGINE.into()],
        vec!["general".into()],
    )
    .unwrap();
    let config = SearchConfig {
        optional_port_timeout: Duration::from_secs(10),
        ..Default::default()
    };
    let resolver = ScopeResolver::default();
    let policy = Arc::new(SearchPolicy::default());
    let service = SearchService::new(
        config,
        SearchDependencies {
            policy: PolicyService {
                policy: (*policy).clone(),
                catalog: CatalogSnapshot::new(vec![EngineCapability {
                    name: ENGINE.into(),
                    enabled: true,
                    active: true,
                    available: true,
                    categories: vec!["general".into()],
                    media_types: vec![],
                    auth_ready: true,
                    circuit_open: false,
                    cost_class: "free".into(),
                    health_status: "unknown".into(),
                    health_stale: true,
                    enforced_filters: BTreeMap::new(),
                }])
                .unwrap(),
                resolver: resolver.clone(),
            },
            engines: BTreeMap::from([(
                ENGINE.into(),
                EngineBinding {
                    engine: Arc::new(Payload(dispatches.clone())),
                    generation: "o05-source-payload".into(),
                    timeout: Duration::from_secs(2),
                    scrape: false,
                },
            )]),
            routing_identity: RoutingIdentity {
                catalog: None,
                sensitive: policy.sensitive_engines.clone(),
                tier1: resolver.tier1,
                budget: None,
                ranking_strategy: "presence".into(),
                work_group_version: "scholarly-work-v3".into(),
                rerank_identity: None,
                routing_extension: None,
            },
            cache: None,
            client_admission: Some(admission.clone()),
            suggestions: None,
            jev: None,
            routing_cache: None,
            metrics: telemetry.clone(),
            supervisor: telemetry.clone(),
            audit: Arc::new(NoopSink),
            cooldowns: None,
            owned_http: vec![],
            owned_stores: vec![],
            clock: Arc::new(SystemSearchClock),
            reranker: None,
        },
    )
    .unwrap();
    let router = native::router(HttpState {
        search: service.clone(),
        policy,
        telemetry: telemetry.clone(),
        formats: ["json".into()].into(),
        discovery: json!({"categories":["general"]}),
        health_contexts: BTreeMap::new(),
        valkey_connected: Arc::new(|| true),
        valkey_fail_closed: false,
        valkey_quota_configured: false,
        html: Arc::new(PublicHtml::default()),
    });

    let query = format!("/search?q=o05-payload&engines={ENGINE}&format=json");
    let before_panic = failure_metrics(&router).await;
    let panic_result = tokio::spawn(router.clone().oneshot(request(&query, "127.0.0.2:1234")))
        .await
        .unwrap_err();
    assert!(panic_result.is_panic());
    assert_eq!(
        panic_result.into_panic().downcast_ref::<&str>(),
        Some(&"O05 injected HTTP admission panic")
    );
    let after_panic = failure_metrics(&router).await;
    assert_eq!(after_panic, before_panic.map(|count| count + 1));

    let before_abort = failure_metrics(&router).await;
    let pending = tokio::spawn(router.clone().oneshot(request(&query, "127.0.0.3:1234")));
    tokio::time::timeout(Duration::from_secs(5), admission.entered_wait.notified())
        .await
        .expect("the request must enter the real handler before abort");
    pending.abort();
    assert!(pending.await.unwrap_err().is_cancelled());
    let after_abort = failure_metrics(&router).await;
    assert_eq!(after_abort, before_abort.map(|count| count + 1));
    assert_eq!(dispatches.load(Ordering::Relaxed), 0);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let wire = router
        .clone()
        .into_make_service_with_connect_info::<SocketAddr>();
    let server = tokio::spawn(async move {
        axum::serve(listener, wire)
            .with_graceful_shutdown(async {
                let _ = stopped.await;
            })
            .await
    });
    let response = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap()
        .get(format!("http://{address}{query}"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let body: Value = ssx_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    let expected = json!({"domain":"security","type":"vulnerability","data":{"note":"\u{fffd}"}});
    assert_eq!(body["results"][0]["payload"], expected);
    assert_eq!(dispatches.load(Ordering::Relaxed), 1);
    assert_eq!(failure_metrics(&router).await, after_abort);
    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    service.shutdown().await;
    telemetry.shutdown().await;

    println!(
        "O05_HANDLER {}",
        json!({
            "panic": {"propagated":true,"before":before_panic,"after":after_panic},
            "abort": {"propagated":true,"before":before_abort,"after":after_abort},
            "payload":{"status":200,"source_codepoint":0xd800,"dispatch_count":1,
                "ordinary_projection_rejected":true,"payload":body["results"][0]["payload"],"listener_joined":true}
        })
    );
}
