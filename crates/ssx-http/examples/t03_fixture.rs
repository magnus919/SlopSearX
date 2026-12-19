//! Offline T03 portal composition. Engines, suggestions and negative-cache
//! answers are explicit synthetic inputs; no provider transport exists here.
use ssx_application::{
    NoopSink, PortFuture, SearchEngine,
    cache::{
        CacheEntry, CacheFailure, CacheRepository, CacheTtls, CanonicalCache, RoutingIdentity,
    },
    policy::{PolicyService, SearchPolicy},
    scope::{CatalogSnapshot, EngineCapability, ScopeResolver},
};
use ssx_domain::{
    AdapterResponse, EngineStatus, FiniteF64, MediaInfo, SearchRequest, SearchResult,
};
use ssx_http::{HttpState, html::PublicHtml};
use ssx_infra::{
    jev::{JevConfig, JevRouter, MODEL},
    observability::{Options, Telemetry},
    search::{
        ClientAdmission, EngineBinding, SearchConfig, SearchDependencies, SearchService,
        Suggestions, SystemSearchClock,
    },
};
use ssx_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::OpenOptions,
    io::Write,
    sync::{Arc, Mutex},
    time::Duration,
};

#[path = "support/o05_portal.rs"]
mod o05_portal;

struct FixtureEngine {
    name: String,
    o05_case: Option<&'static o05_portal::SearchCase>,
    calls: Arc<Mutex<std::fs::File>>,
}
impl SearchEngine for FixtureEngine {
    fn search<'a>(&'a self, request: &'a SearchRequest) -> PortFuture<'a, AdapterResponse> {
        Box::pin(async move {
            let mut call = json!({
                "engine": self.name,
                "query": request.query,
                "engines": request.engines,
                "page": request.page,
                "date_from": request.date_from,
                "date_to": request.date_to,
                "time_range": request.time_range,
            });
            if let Some(case) = self.o05_case {
                call["kind"] = json!("engine");
                call["request_id"] = json!(case.id);
                call["categories"] = json!(request.categories);
                call["language"] = json!(request.language);
                call["safesearch"] = json!(request.safesearch);
            }
            writeln!(self.calls.lock().unwrap(), "{call}").unwrap();
            let mut response = AdapterResponse {
                latency_ms: FiniteF64::new(1.0).unwrap(),
                ..Default::default()
            };
            if let Some(case) = self.o05_case {
                case.populate(&self.name, &mut response);
                return response;
            }
            if request.query == "source-availability" {
                match self.name.as_str() {
                    "google" => {
                        response.status = EngineStatus::Blocked;
                        response.error_message = Some("blocked".into());
                        return response;
                    }
                    "reddit" => {
                        response.status = EngineStatus::RateLimited;
                        response.error_message = Some("rate limited".into());
                        return response;
                    }
                    "duckduckgo" => return response,
                    _ => {}
                }
            }
            if request.query == "all-failed" || (request.query == "partial" && self.name == "beta")
            {
                response.status = EngineStatus::Error;
                response.error_message = Some("synthetic source failure".into());
                return response;
            }
            if request.query == "empty" || request.query == "groups" && request.page.as_str() == "3"
            {
                return response;
            }
            if matches!(request.query.as_str(), "empty-source" | "local") && self.name == "beta" {
                return response;
            }
            let mut result = SearchResult {
                url: "https://example.org/article?source=fixture".into(),
                title: "A useful deterministic result".into(),
                content: "A source-backed snippet with <strong>plain highlights</strong>.".into(),
                engine: self.name.clone(),
                category: if self.name == "openalex" {
                    "science"
                } else {
                    "general"
                }
                .into(),
                published_date: Some("2024-02-29T12:00:00Z".into()),
                ..Default::default()
            };
            match request.query.as_str() {
                "source-availability" => {
                    result.url = "https://example.com/result".into();
                    result.title = r#"A <script>alert("x")</script>"#.into();
                    result.category = "science".into();
                }
                "malicious" => {
                    result.url = "javascript:alert('unsafe')".into();
                    result.title = "<img src=x onerror=alert(1)> & source".into();
                    result.content="<STRONG>safe match</strong> <svg onload=alert(1)> <em onclick=alert(1)>unsafe</em>".into();
                    result.payload = Some(
                        json!({"schema_version":1,"domain":"<script>domain</script>","type":"<img src=x>","data":{},"provenance":{"engine":self.name,"adapter_fields":[],"inferred_fields":[]}}),
                    );
                }
                "local" => {
                    result.url = "http://127.0.0.1/private".into();
                    result.title = "Local result".into();
                }
                "long" => {
                    result.title = "Long title ".repeat(100);
                    result.content = "Unbroken".repeat(200);
                }
                "missing" => {
                    result.published_date = None;
                    result.content.clear();
                }
                "groups" => {
                    result.url = format!("https://example.org/{}/vulnerability", self.name);
                    if request.page.as_str() != "2" || self.name == "alpha" {
                        result.payload = Some(
                            json!({"schema_version":1,"domain":"security","type":"vulnerability","data":{"cve_id":"CVE-2026-12345","summary":format!("{} <conflict>",self.name)},"provenance":{"engine":self.name,"adapter_fields":["cve_id","summary"],"inferred_fields":[]}}),
                        );
                    }
                }
                "repository-identities" => {
                    let (url, title, repo) = if self.name == "alpha" {
                        (
                            "https://github.com/Example-Co/Search",
                            "Valid repository result",
                            "Example-Co/Search",
                        )
                    } else {
                        (
                            "https://example.org/invalid-repository",
                            "Invalid repository result",
                            "example&co/search",
                        )
                    };
                    result.url = url.into();
                    result.title = title.into();
                    result.payload = Some(json!({
                        "schema_version": 1,
                        "domain": "code",
                        "type": "repository",
                        "data": {"repository": repo, "namespace": "repository<script>"},
                        "provenance": {
                            "engine": self.name,
                            "adapter_fields": ["repository", "namespace"],
                            "inferred_fields": [],
                        },
                    }));
                }
                "media" if self.name == "alpha" => {
                    result.url = "https://example.com".into();
                    result.title = "Vulnerability result".into();
                    result.media = Some(MediaInfo {
                        media_type: "image".into(),
                        thumbnail: Some("https://cdn.example.com/thumb.jpg".into()),
                        source: Some("https://example.com/source".into()),
                        ..Default::default()
                    });
                    result.payload = Some(
                        json!({"schema_version":1,"domain":"security","type":"vulnerability","data":{"cve_id":"CVE-2026-0001"},"provenance":{"engine":"nvd","adapter_fields":["cve_id"],"inferred_fields":[]}}),
                    );
                }
                _ => {}
            }
            if self.name == "openalex" && request.query != "malicious" && request.query != "groups"
            {
                result.url = "https://doi.org/10.1234/fixture".into();
                result.payload = Some(
                    json!({"schema_version":1,"domain":"science","type":"publication","data":{"doi":"10.1234/fixture","title":"Fixture publication"},"provenance":{"engine":"openalex","adapter_fields":["doi","title"],"inferred_fields":[]}}),
                );
            }
            response.results.push(result);
            response
        })
    }
}
struct FixtureSuggestions;
impl Suggestions for FixtureSuggestions {
    fn fetch<'a>(&'a self, _query: &'a str) -> PortFuture<'a, Vec<String>> {
        Box::pin(async { vec!["broader query".into(), "<script>suggestion</script>".into()] })
    }
    fn shutdown(&self) -> PortFuture<'_, ()> {
        Box::pin(async {})
    }
}
struct Denied;
impl ClientAdmission for Denied {
    fn acquire<'a>(&'a self, _client: &'a str) -> PortFuture<'a, bool> {
        Box::pin(async { false })
    }
}
// Keep this one canonical response so browser and machine projections share
// the same acquisition without changing the other fixture journeys.
#[derive(Default)]
struct CrossFormatCache(Mutex<Option<(String, CacheEntry)>>);
impl CacheRepository for CrossFormatCache {
    fn read<'a>(
        &'a self,
        key: &'a str,
    ) -> PortFuture<'a, Result<Option<CacheEntry>, CacheFailure>> {
        Box::pin(async move {
            Ok(self
                .0
                .lock()
                .unwrap()
                .as_ref()
                .filter(|(stored, _)| stored == key)
                .map(|(_, entry)| entry.clone()))
        })
    }
    fn write<'a>(
        &'a self,
        key: &'a str,
        value: &'a CacheEntry,
        _ttl: std::num::NonZeroU64,
    ) -> PortFuture<'a, Result<(), CacheFailure>> {
        Box::pin(async move {
            if matches!(value, CacheEntry::Canonical(result) if result.response().query == "t03-view-parity")
            {
                *self.0.lock().unwrap() = Some((key.into(), value.clone()));
            }
            Ok(())
        })
    }
}
struct NegativeCache;
impl CacheRepository for NegativeCache {
    fn read<'a>(
        &'a self,
        _key: &'a str,
    ) -> PortFuture<'a, Result<Option<CacheEntry>, CacheFailure>> {
        Box::pin(async { Ok(Some(CacheEntry::Negative { timestamp: None })) })
    }
    fn write<'a>(
        &'a self,
        _key: &'a str,
        _value: &'a CacheEntry,
        _ttl: std::num::NonZeroU64,
    ) -> PortFuture<'a, Result<(), CacheFailure>> {
        Box::pin(async { Ok(()) })
    }
}
fn capability(name: &str, available: bool) -> EngineCapability {
    EngineCapability {
        name: name.into(),
        enabled: true,
        active: true,
        available,
        categories: vec![
            match name {
                "openalex" | "pubmed" => "science",
                "npm" | "crates" => "packages",
                _ => "general",
            }
            .into(),
        ],
        media_types: vec![],
        auth_ready: true,
        circuit_open: false,
        cost_class: "free".into(),
        health_status: "unknown".into(),
        health_stale: true,
        enforced_filters: if name == "openalex" {
            BTreeMap::from([
                ("date_from".into(), "upstream".into()),
                ("date_to".into(), "upstream".into()),
                ("time_range".into(), "local".into()),
            ])
        } else {
            BTreeMap::new()
        },
    }
}
async fn specialist_advice(
    axum::extract::State(trace): axum::extract::State<o05_portal::AdviserTrace>,
    body: axum::body::Bytes,
) -> axum::response::Response {
    use axum::{http::StatusCode, response::IntoResponse};

    let Ok(request) = ssx_json::from_slice::<Value>(&body) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if request["model"] != MODEL
        || request["state"]["user_query"] != "jev-specialist-routing"
        || request["questions"]["pubmed"]["type"] != "noul"
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    if let Some((case, calls)) = trace {
        let recorded = json!({
            "kind": "advice",
            "request_id": case.id,
            "query": request["state"]["user_query"],
            "specialist": "pubmed",
        });
        writeln!(calls.lock().unwrap(), "{recorded}").unwrap();
    }
    (
        [("content-type", "application/json")],
        json!({"model": MODEL, "answers": {"pubmed": {"noul": 0.9}}}).to_string(),
    )
        .into_response()
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let calls_path = args.next().ok_or("owned call log path required")?;
    if calls_path == "--o05-formatter" {
        if args.next().is_some() {
            return Err("unexpected formatter argument".into());
        }
        println!("{}", o05_portal::formatter_cases());
        return Ok(());
    }
    let theme = args.next().unwrap_or_else(|| "dark".into());
    let scenario = args.next().unwrap_or_else(|| "contract".into());
    let o05_case = o05_portal::case(&scenario);
    if o05_case.is_none()
        && ![
            "contract",
            "cached-error",
            "rate-limited",
            "html-disabled",
            "unavailable",
            "source-availability",
        ]
        .contains(&scenario.as_str())
    {
        return Err("unknown fixture scenario".into());
    }
    let calls = Arc::new(Mutex::new(
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(calls_path)?,
    ));
    let names: &[&str] = if let Some(case) = o05_case {
        case.names
    } else if scenario == "source-availability" {
        &["google", "reddit", "duckduckgo", "wikipedia", "pubmed"]
    } else {
        &["alpha", "beta", "openalex", "hibp"]
    };
    let route_specialists =
        scenario == "source-availability" || o05_case.is_some_and(|case| case.jev);
    let (jev, advice_server) = if route_specialists {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let endpoint = format!("http://{}/advice", listener.local_addr()?);
        let config = JevConfig::from_environment(&BTreeMap::from([(
            "TYPESAFE_API_KEY".into(),
            "t03-synthetic-key".into(),
        )]))
        .unwrap();
        let router =
            JevRouter::with_endpoint(config, ssx_registry::Registry::builtins()?, endpoint);
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let trace = o05_case.map(|case| (case, calls.clone()));
        let server = tokio::spawn(async move {
            let routes = axum::Router::new()
                .route("/advice", axum::routing::post(specialist_advice))
                .fallback(|| async { axum::http::StatusCode::NOT_FOUND })
                .layer(axum::middleware::from_fn_with_state(
                    trace.clone(),
                    o05_portal::trace_adviser_request,
                ))
                .with_state(trace);
            axum::serve(listener, routes)
                .with_graceful_shutdown(async {
                    let _ = stopped.await;
                })
                .await
        });
        (Some(Arc::new(router)), Some((stop, server)))
    } else {
        (None, None)
    };
    let policy = SearchPolicy::default();
    let policy_arc = Arc::new(policy.clone());
    let telemetry = Telemetry::new(
        Options {
            audit: false,
            ..Default::default()
        },
        None,
        names.iter().map(|s| (*s).into()).collect(),
        vec!["general".into(), "science".into()],
    )?;
    let service = SearchService::new(
        SearchConfig {
            empty_scrape_diagnostics: true,
            ..Default::default()
        },
        SearchDependencies {
            policy: PolicyService {
                policy,
                catalog: CatalogSnapshot::new(
                    names
                        .iter()
                        .map(|s| capability(s, !(scenario == "unavailable" && *s == "alpha")))
                        .collect(),
                )?,
                resolver: ScopeResolver {
                    catalog_routing: false,
                    topics: route_specialists.then(Vec::new),
                    ..Default::default()
                },
            },
            engines: names
                .iter()
                .map(|name| {
                    (
                        (*name).into(),
                        EngineBinding {
                            engine: Arc::new(FixtureEngine {
                                name: (*name).into(),
                                o05_case,
                                calls: calls.clone(),
                            }),
                            generation: "t03-synthetic-v1".into(),
                            timeout: Duration::from_secs(2),
                            scrape: *name == "beta"
                                || ((scenario == "source-availability" || o05_case.is_some())
                                    && *name == "duckduckgo"),
                        },
                    )
                })
                .collect(),
            routing_identity: RoutingIdentity {
                catalog: None,
                sensitive: policy_arc.sensitive_engines.clone(),
                tier1: BTreeSet::new(),
                budget: None,
                ranking_strategy: "presence".into(),
                work_group_version: "scholarly-work-v3".into(),
                rerank_identity: None,
                routing_extension: None,
            },
            cache: match scenario.as_str() {
                "cached-error" => Some(Arc::new(CanonicalCache::new(
                    Arc::new(NegativeCache),
                    CacheTtls::new(900, 60, 30).unwrap(),
                ))),
                "contract" => Some(Arc::new(CanonicalCache::new(
                    Arc::new(CrossFormatCache::default()),
                    CacheTtls::new(900, 60, 30).unwrap(),
                ))),
                _ => None,
            },
            client_admission: (scenario == "rate-limited")
                .then(|| Arc::new(Denied) as Arc<dyn ClientAdmission>),
            suggestions: Some(Arc::new(FixtureSuggestions)),
            jev,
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
    .map_err(|e| format!("fixture service: {e:?}"))?;
    let category_engines = if o05_case.is_some() {
        let by_category = ["general", "packages", "science"]
            .into_iter()
            .map(|category| {
                let engines = names
                    .iter()
                    .copied()
                    .filter(|name| {
                        capability(name, true)
                            .categories
                            .iter()
                            .any(|value| value == category)
                    })
                    .collect::<Vec<_>>();
                (category, engines)
            })
            .collect::<BTreeMap<_, _>>();
        json!(by_category)
    } else if scenario == "source-availability" {
        json!({"general":["google","reddit","duckduckgo","wikipedia"],"science":["pubmed"],"sensitive-only":[]})
    } else {
        json!({"general":["alpha","beta"],"science":["openalex"],"sensitive-only":["hibp"]})
    };
    let categories = if o05_case.is_some() {
        ["general", "packages", "science"]
    } else {
        ["general", "science", "sensitive-only"]
    };
    let discovery = json!({"categories":categories,"category_engines":category_engines,"engines":names.iter().map(|name|{let available = !(scenario == "unavailable" && *name == "alpha");let c=capability(name,available);let display_name=match *name{"beta"=>"Beta <source>","google"=>"Google","reddit"=>"Reddit","duckduckgo"=>"Duckduckgo","wikipedia"=>"Wikipedia","pubmed"=>"PubMed","brave"=>"Brave",_=>*name};json!({"name":name,"display_name":display_name,"enabled":true,"available":available,"sensitive":*name=="hibp","categories":if *name=="hibp"{vec!["sensitive-only".to_string()]}else{c.categories},"enforced_filters":c.enforced_filters})}).collect::<Vec<Value>>()});
    let state = HttpState {
        search: service,
        policy: policy_arc,
        telemetry,
        formats: if scenario == "html-disabled" {
            ["json", "yaml"].into_iter().map(str::to_owned).collect()
        } else {
            ["html", "json", "yaml", "csv", "rss"]
                .into_iter()
                .map(str::to_owned)
                .collect()
        },
        discovery,
        health_contexts: BTreeMap::new(),
        valkey_connected: Arc::new(|| false),
        valkey_fail_closed: true,
        valkey_quota_configured: false,
        html: Arc::new(PublicHtml::default()),
    }
    .with_public_portal(&theme);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let mut startup = json!({"address":listener.local_addr()?.to_string(),"mode":"offline-t03-fixture","renderer":"PublicPortal","scenario":scenario});
    if let Some(case) = o05_case {
        startup["request_id"] = json!(case.id);
        startup["target"] = json!(case.target);
    }
    println!("{startup}");
    let (tx, rx) = tokio::sync::oneshot::channel();
    let input = std::thread::spawn(move || {
        let mut line = String::new();
        if std::io::stdin().read_line(&mut line).is_ok() && line == "STOP\n" {
            let _ = tx.send(());
        }
    });
    let serving = if let Some(case) = o05_case {
        o05_portal::serve(listener, state, rx, case, calls).await
    } else {
        ssx_http::native::serve_with_shutdown(listener, state, async {
            let _ = rx.await;
        })
        .await
    };
    if let Some((stop, server)) = advice_server {
        let _ = stop.send(());
        server.await??;
    }
    serving?;
    input.join().map_err(|_| "fixture stdin thread failed")?;
    Ok(())
}
