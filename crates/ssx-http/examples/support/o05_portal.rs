//! Cases used only by the guarded O05 public portal qualification.
use axum::{
    extract::{Request, State},
    http::{Method, StatusCode},
    middleware::{self, Next},
    response::IntoResponse,
};
use ssx_domain::{
    AdapterResponse, EngineStatus, ScopeDecision, SearchRequest, SearchResponse, SearchResult,
};
use ssx_http::{
    HtmlRenderer, HttpState,
    portal::{PortalRenderContext, PublicPortal},
};
use ssx_json::{Value, json};
use std::{
    fs::File,
    io::{self, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::{net::TcpListener, sync::oneshot};

pub struct SearchCase {
    pub id: &'static str,
    pub target: &'static str,
    pub names: &'static [&'static str],
    pub jev: bool,
}

const JEV_SOURCES: &[&str] = &["wikipedia", "pubmed"];
const PROVENANCE_SOURCES: &[&str] = &["brave", "wikipedia"];
const CASES: &[SearchCase] = &[
    SearchCase {
        id: "o05-empty",
        target: "/search?q=climate&engines=duckduckgo%2Cwikipedia",
        names: &["duckduckgo", "wikipedia"],
        jev: false,
    },
    SearchCase {
        id: "o05-filters",
        target: "/search?q=valkey&categories=packages&language=en&time_range=month&safesearch=1&pageno=2",
        names: &["npm", "crates"],
        jev: false,
    },
    SearchCase {
        id: "o05-provenance",
        target: "/search?q=climate",
        names: PROVENANCE_SOURCES,
        jev: false,
    },
    SearchCase {
        id: "o05-browser-result",
        target: "/search?q=valkey&categories=general&language=en&pageno=2",
        names: PROVENANCE_SOURCES,
        jev: false,
    },
    SearchCase {
        id: "o05-jev-auto",
        target: "/search?q=jev-specialist-routing",
        names: JEV_SOURCES,
        jev: true,
    },
    SearchCase {
        id: "o05-jev-category",
        target: "/search?q=jev-specialist-routing&categories=general",
        names: JEV_SOURCES,
        jev: true,
    },
    SearchCase {
        id: "o05-jev-engine",
        target: "/search?q=jev-specialist-routing&engines=wikipedia",
        names: JEV_SOURCES,
        jev: true,
    },
];

pub fn case(id: &str) -> Option<&'static SearchCase> {
    CASES.iter().find(|case| case.id == id)
}

impl SearchCase {
    pub fn populate(&self, engine: &str, response: &mut AdapterResponse) {
        let (url, title, content, category) = match (self.id, engine) {
            ("o05-empty", "duckduckgo") => return,
            ("o05-filters", "crates") => {
                response.status = EngineStatus::Error;
                response.error_message = Some("synthetic packages failure".into());
                return;
            }
            ("o05-provenance", _) => (
                "https://docs.example.com/guide",
                "A useful guide",
                "A source-backed result",
                "science",
            ),
            ("o05-browser-result", _) => (
                "https://example.com/result",
                r#"A <script>alert("x")</script>"#,
                "A useful result",
                "science",
            ),
            _ => (
                "https://example.com",
                "A result",
                "A useful result",
                "general",
            ),
        };
        response.results.push(SearchResult {
            url: url.into(),
            title: title.into(),
            content: content.into(),
            engine: engine.into(),
            category: category.into(),
            ..Default::default()
        });
    }
}

pub type Calls = Arc<Mutex<File>>;

pub type AdviserTrace = Option<(&'static SearchCase, Calls)>;

pub async fn trace_adviser_request(
    State(trace): State<AdviserTrace>,
    request: Request,
    next: Next,
) -> axum::response::Response {
    if let Some((case, calls)) = trace {
        let recorded = json!({
            "kind": "adviser-request",
            "request_id": case.id,
            "method": request.method().as_str(),
            "path": request.uri().path(),
        });
        writeln!(calls.lock().unwrap(), "{recorded}").unwrap();
    }
    next.run(request).await
}

pub async fn serve(
    listener: TcpListener,
    http: HttpState,
    stop: oneshot::Receiver<()>,
    case: &'static SearchCase,
    calls: Calls,
) -> Result<(), io::Error> {
    // One /search transaction per example process gives spawned search flights
    // and the separate loopback adviser the same immutable request identity.
    let seen = Arc::new(AtomicBool::new(false));
    let admitted = Arc::clone(&seen);
    let app = ssx_http::native::router(http.clone()).layer(middleware::from_fn(
        move |request: Request, next: Next| {
            let admitted = Arc::clone(&admitted);
            let calls = Arc::clone(&calls);
            async move {
                if request.method() != Method::GET
                    || request.uri().path_and_query().map(|v| v.as_str()) != Some(case.target)
                    || request
                        .headers()
                        .get("x-request-id")
                        .and_then(|v| v.to_str().ok())
                        != Some(case.id)
                    || admitted.swap(true, Ordering::SeqCst)
                {
                    return StatusCode::BAD_REQUEST.into_response();
                }
                let response = next.run(request).await;
                let response_id = response
                    .headers()
                    .get("x-request-id")
                    .and_then(|v| v.to_str().ok());
                let exchange = json!({
                    "kind": "exchange",
                    "request_id": case.id,
                    "response_id": response_id,
                    "target": case.target,
                    "status": response.status().as_u16(),
                });
                writeln!(calls.lock().unwrap(), "{exchange}").unwrap();
                response
            }
        },
    ));
    let result = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(async {
        let _ = stop.await;
    })
    .await;
    http.search.shutdown().await;
    http.telemetry.shutdown().await;
    result?;
    if !seen.load(Ordering::SeqCst) {
        return Err(io::Error::other(
            "O05 fixture never admitted its single search",
        ));
    }
    Ok(())
}

pub fn formatter_cases() -> Value {
    let dark = PublicPortal::default();
    let query = SearchRequest {
        query: "climate".into(),
        ..Default::default()
    };
    let guide = SearchResult {
        url: "https://docs.example.com/guide".into(),
        title: "A useful guide".into(),
        category: "science".into(),
        engine: "brave".into(),
        engines: ["brave".into(), "wikipedia".into()].into_iter().collect(),
        ..Default::default()
    };
    let response = SearchResponse {
        query: query.query.clone(),
        results: vec![guide.clone()],
        ..Default::default()
    };
    let pagination = [None, Some(false), Some(true)].map(|has_more| json!({
        "has_more": has_more,
        "html": dark.search_with_context(&response, &Value::Null, &query, PortalRenderContext { has_more }),
    }));
    let explanation = SearchResponse {
        ranking_explanation: "tier_then_reciprocal_rank_fusion_k60".into(),
        results: vec![SearchResult { tier: 1, ..guide }],
        ..response
    };

    let jev_query = SearchRequest {
        query: "query".into(),
        ..Default::default()
    };
    let jev_response = SearchResponse {
        query: jev_query.query.clone(),
        results: vec![SearchResult {
            url: "https://example.com".into(),
            title: "A result".into(),
            ..Default::default()
        }],
        scope: ScopeDecision {
            jev_added_engines: vec!["pubmed".into(), "<script>bad</script>".into()],
            ..Default::default()
        },
        ..Default::default()
    };
    let discovery = json!({"engines":[{"name":"pubmed","display_name":"PubMed"}]});
    let configured = PublicPortal::new(&discovery, &["html".into(), "json".into()].into(), "dark");
    json!({
        "schema": "O05_PUBLIC_PORTAL_RENDERER_V1",
        "producer": "PublicPortal",
        "transport": "direct-renderer",
        "pagination": {
            "request": {"query": &query.query, "page": query.page.as_str()},
            "result": {"url": &explanation.results[0].url, "title": &explanation.results[0].title},
            "cases": pagination,
        },
        "explanation": {
            "request": {"query": &query.query},
            "ranking": &explanation.ranking_explanation,
            "result": {
                "url": &explanation.results[0].url,
                "tier": explanation.results[0].tier,
                "engines": &explanation.results[0].engines,
            },
            "html": dark.search(&explanation, &Value::Null, &query),
        },
        "jev": {
            "request": {"query": &jev_query.query},
            "discovery": &discovery,
            "added": &jev_response.scope.jev_added_engines,
            "html": configured.search(&jev_response, &Value::Null, &jev_query),
        },
    })
}
