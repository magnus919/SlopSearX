use ssx_domain::{AdapterResponse, EngineStatus, SearchRequest};
use ssx_infra::{
    adapters::{
        AllowAllAdmission, CommunityConfig, PackageConfig, register_community, register_packages,
    },
    http::{AdapterHttp, ExchangeFuture, Request, Response, Transport},
};
use ssx_registry::Registry;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

async fn read_head(stream: &mut tokio::net::TcpStream) -> Vec<u8> {
    let mut bytes = Vec::new();
    loop {
        let mut block = [0; 1024];
        let n = stream.read(&mut block).await.unwrap();
        if n == 0 {
            assert!(bytes.is_empty(), "truncated nonempty request");
            return bytes;
        }
        bytes.extend_from_slice(&block[..n]);
        assert!(bytes.len() <= 16384);
        if bytes.ends_with(b"\r\n\r\n") {
            return bytes;
        }
    }
}

// Exact fixture values from the original tests/test_adapters.py cases.
const O05_REPOSITORIES: &str = r#"{
    "items": [
        {
            "html_url": "https://github.com/user/repo1",
            "full_name": "user/repo1",
            "name": "repo1",
            "description": "A test repository",
            "language": "Python",
            "stargazers_count": 42,
            "topics": [
                "ai",
                "search"
            ]
        },
        {
            "html_url": "https://github.com/user/repo2",
            "full_name": "user/repo2",
            "name": "repo2",
            "description": "Another test repo",
            "language": "Rust",
            "stargazers_count": 17,
            "topics": [
                "cli"
            ]
        }
    ]
}"#;

const O05_STORIES: &str = r#"{
    "hits": [
        {
            "title": "Show HN: A new search engine",
            "url": "https://example.com/search",
            "objectID": "12345",
            "points": 150,
            "author": "testuser",
            "created_at": "2024-01-15T00:00:00Z",
            "num_comments": 30
        },
        {
            "title": "Ask HN: Best tools for 2024?",
            "url": null,
            "objectID": "67890",
            "points": 75,
            "author": "asker",
            "created_at": "2024-01-14T00:00:00Z",
            "num_comments": 0
        }
    ]
}"#;

const O05_MODELS: &str = r#"[
    {
        "modelId": "mistralai/Mistral-7B-v0.1",
        "pipeline_tag": "text-generation",
        "library_name": "transformers",
        "downloads": 500000,
        "likes": 1200,
        "description": "Mistral 7B base model"
    },
    {
        "modelId": "openai-community/gpt2",
        "pipeline_tag": "text-generation",
        "library_name": "transformers",
        "downloads": 300000,
        "likes": 800,
        "description": "GPT-2 language model"
    }
]"#;

fn request(query: &str, category: Option<&str>) -> SearchRequest {
    SearchRequest {
        query: query.into(),
        categories: category.map(|value| vec![value.to_owned()]),
        ..SearchRequest::default()
    }
}

fn fixture_registry(
    engine: &str,
    address: std::net::SocketAddr,
    token: Option<&str>,
    http: Arc<AdapterHttp>,
) -> Registry {
    let mut registry = Registry::builtins().unwrap();
    let mut config = CommunityConfig::default();
    let (cfg, path) = match engine {
        "github" => (&mut config.github.0, ""),
        "hackernews" => (&mut config.hackernews.0, "/api/v1/search"),
        "huggingface" => (&mut config.huggingface.0, "/api"),
        "stackexchange" => (&mut config.stackexchange.0, "/2.3"),
        _ => panic!("unexpected fixture engine: {engine}"),
    };
    cfg.base_url = format!("http://{address}{path}");
    cfg.api_key = token.map(|token| ssx_domain::oauth::Secret::new(token.into()).unwrap());
    register_community(&mut registry, http, Arc::new(AllowAllAdmission), config).unwrap();
    registry
}

async fn original_adapter_search(
    engine: &str,
    request: SearchRequest,
    token: Option<&str>,
    status: Option<u16>,
    body: &'static str,
    target: &str,
) -> AdapterResponse {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let fixture = tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let head = read_head(&mut stream).await;
            if head.is_empty() {
                continue;
            }
            if let Some(status) = status {
                let response = format!(
                    "HTTP/1.1 {status} Fixture\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(response.as_bytes()).await.unwrap();
            }
            return String::from_utf8(head).unwrap();
        }
    });

    let http = Arc::new(AdapterHttp::default());
    let registry = fixture_registry(engine, address, token, http.clone());
    let adapter = registry.instantiate(engine).unwrap();
    let response = tokio::time::timeout(Duration::from_secs(6), adapter.search(&request))
        .await
        .expect("original adapter search timed out");
    let head = tokio::time::timeout(Duration::from_secs(2), fixture)
        .await
        .expect("original adapter search never dispatched HTTP")
        .unwrap();
    http.shutdown_and_wait().await;

    let mut lines = head.lines();
    let mut request = lines.next().unwrap().split_whitespace();
    assert_eq!(request.next(), Some("GET"));
    assert_eq!(request.next(), Some(target));
    let headers: Vec<_> = lines.filter_map(|line| line.split_once(':')).collect();
    let values = |header: &str| {
        headers
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case(header))
            .map(|(_, value)| value.trim())
            .collect::<Vec<_>>()
    };
    let (authorization, api_key) = if engine == "stackexchange" {
        (None, token)
    } else {
        (token.map(|token| format!("Bearer {token}")), None)
    };
    assert_eq!(values("authorization"), authorization.as_deref().as_slice());
    assert_eq!(values("x-api-key"), api_key.as_slice());
    response
}

#[tokio::test]
async fn o05_github_search_repos() {
    let response = original_adapter_search(
        "github",
        request("test repo", None),
        Some("test-token"),
        Some(200),
        O05_REPOSITORIES,
        "/search/repositories?q=test+repo&per_page=5&page=1",
    )
    .await;
    assert_eq!(response.status, EngineStatus::Ok);
    assert_eq!(response.results.len(), 2);
    let first = &response.results[0];
    assert_eq!(first.url, "https://github.com/user/repo1");
    assert!(first.content.contains("★ 42"));
    assert_eq!(first.score.get(), 42.0);
    assert_eq!(
        first
            .payload
            .as_ref()
            .unwrap()
            .get("data")
            .unwrap()
            .get("repository")
            .and_then(ssx_json::Value::as_str),
        Some("user/repo1")
    );
}

#[tokio::test]
async fn o05_github_search_missing_token() {
    let response = original_adapter_search(
        "github",
        request("test", None),
        None,
        Some(200),
        r#"{"items":[]}"#,
        "/search/repositories?q=test&per_page=5&page=1",
    )
    .await;
    assert_eq!(response.status, EngineStatus::Ok);
    assert!(response.results.is_empty());
}

#[tokio::test]
async fn o05_github_search_422_graceful() {
    let response = original_adapter_search(
        "github",
        request("test", None),
        Some("test-token"),
        Some(422),
        r#"{"message":"code search limited"}"#,
        "/search/repositories?q=test&per_page=5&page=1",
    )
    .await;
    assert_eq!(response.status, EngineStatus::Error);
    assert!(response.results.is_empty());
    assert_eq!(
        response.error_message.as_deref(),
        Some("GitHub rejected the search query (validation failed)")
    );
}

#[tokio::test]
async fn o05_hacker_news_search_returns_results() {
    let response = original_adapter_search(
        "hackernews",
        request("search engine", None),
        None,
        Some(200),
        O05_STORIES,
        "/api/v1/search?query=search+engine&hitsPerPage=5&tags=story",
    )
    .await;
    assert_eq!(response.status, EngineStatus::Ok);
    assert_eq!(response.results.len(), 2);
    let first = &response.results[0];
    assert_eq!(first.title, "Show HN: A new search engine");
    assert!(first.content.contains("▲ 150"));
    assert!(first.content.contains("30 comments"));
    assert_eq!(first.score.get(), 150.0);
}

#[tokio::test]
async fn o05_hacker_news_story_without_url_uses_hn_link() {
    let response = original_adapter_search(
        "hackernews",
        request("ask", None),
        None,
        Some(200),
        O05_STORIES,
        "/api/v1/search?query=ask&hitsPerPage=5&tags=story",
    )
    .await;
    assert_eq!(response.status, EngineStatus::Ok);
    assert_eq!(
        response.results[1].url,
        "https://news.ycombinator.com/item?id=67890"
    );
}

#[tokio::test]
async fn o05_hugging_face_search_returns_models() {
    let response = original_adapter_search(
        "huggingface",
        request("llm", None),
        None,
        Some(200),
        O05_MODELS,
        "/api/models?search=llm&limit=5",
    )
    .await;
    assert_eq!(response.status, EngineStatus::Ok);
    assert_eq!(response.results.len(), 2);
    let first = &response.results[0];
    assert_eq!(first.title, "mistralai/Mistral-7B-v0.1");
    assert!(
        first
            .url
            .contains("huggingface.co/mistralai/Mistral-7B-v0.1")
    );
    assert!(first.content.contains("♥1200"));
    assert_eq!(first.score.get(), 1200.0);
}

const EMPTY_ITEMS: &str = r#"{"items":[]}"#;
const GITHUB_PUBLIC_RESULTS: &str = r#"{
    "items": [{
        "full_name": "octocat/Hello-World",
        "html_url": "https://github.com/octocat/Hello-World",
        "description": "Example repository",
        "stargazers_count": 42,
        "title": "Example issue",
        "state": "open"
    }]
}"#;

#[tokio::test]
async fn o05_github_public_search_does_not_require_token() {
    for (category, target, title) in [
        (
            "reference",
            "/search/repositories?q=hello+world&per_page=5&page=1",
            "octocat/Hello-World",
        ),
        (
            "github:issues",
            "/search/issues?q=hello+world&per_page=5&page=1",
            "Example issue",
        ),
    ] {
        let response = original_adapter_search(
            "github",
            request("hello world", Some(category)),
            None,
            Some(200),
            GITHUB_PUBLIC_RESULTS,
            target,
        )
        .await;
        assert_eq!(response.status, EngineStatus::Ok, "{category}");
        assert_eq!(response.results[0].title, title, "{category}");
    }
}

#[tokio::test]
async fn o05_github_code_search_requires_token() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http = Arc::new(AdapterHttp::default());
    let registry = fixture_registry("github", listener.local_addr().unwrap(), None, http.clone());
    let adapter = registry.instantiate("github").unwrap();
    let response = tokio::time::timeout(
        Duration::from_secs(2),
        adapter.search(&request("language:python", Some("github:code"))),
    )
    .await
    .unwrap();
    assert_eq!(response.status, EngineStatus::Unavailable);
    assert!(response.results.is_empty());
    assert_eq!(
        response.error_message.as_deref(),
        Some("GitHub token required for code search (set ENGINE_GITHUB_API_KEY)")
    );
    assert!(
        registry
            .descriptor("github")
            .unwrap()
            .failure_classes
            .iter()
            .any(|class| class == "unavailable")
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(25), listener.accept())
            .await
            .is_err()
    );
    http.shutdown_and_wait().await;
}

#[tokio::test]
async fn o05_github_authenticated_search_uses_expected_endpoint() {
    for (category, target) in [
        ("github:code", "/search/code?q=python&per_page=5&page=1"),
        ("github:issues", "/search/issues?q=python&per_page=5&page=1"),
        ("github:prs", "/search/issues?q=python&per_page=5&page=1"),
        (
            "reference",
            "/search/repositories?q=python&per_page=5&page=1",
        ),
    ] {
        let response = original_adapter_search(
            "github",
            request("python", Some(category)),
            Some("fixture-token"),
            Some(200),
            EMPTY_ITEMS,
            target,
        )
        .await;
        assert_eq!(response.status, EngineStatus::Ok, "{category}");
    }
}

#[tokio::test]
async fn o05_github_unauthorized_upstream_response_is_unavailable() {
    let response = original_adapter_search(
        "github",
        request("private repository", None),
        None,
        Some(401),
        "",
        "/search/repositories?q=private+repository&per_page=5&page=1",
    )
    .await;
    assert_eq!(response.status, EngineStatus::Unavailable);
    assert_eq!(
        response.error_message.as_deref(),
        Some("GitHub authentication required for this request")
    );
}

#[tokio::test]
async fn o05_github_invalid_search_query_is_error() {
    let response = original_adapter_search(
        "github",
        request("invalid query", None),
        Some("fixture-token"),
        Some(422),
        r#"{"message":"Validation Failed"}"#,
        "/search/repositories?q=invalid+query&per_page=5&page=1",
    )
    .await;
    assert_eq!(response.status, EngineStatus::Error);
    assert_eq!(
        response.error_message.as_deref(),
        Some("GitHub rejected the search query (validation failed)")
    );
}

const STACK_EXCHANGE_RESULTS: &str = r#"{
    "items": [
        {
            "title": "How to sort a list in Python?",
            "link": "https://stackoverflow.com/questions/123/sort-list",
            "score": 42,
            "creation_date": 1700000000,
            "body_markdown": "You can use the sorted() function or list.sort() method."
        },
        {
            "title": "Async/await best practices",
            "link": "https://stackoverflow.com/questions/456/async-await",
            "score": 15,
            "creation_date": 1700001000
        }
    ]
}"#;
const STACK_EXCHANGE_DEFAULT_TARGET: &str =
    "/2.3/search?order=desc&sort=relevance&intitle=test&site=stackoverflow&pagesize=10";

#[tokio::test]
async fn o05_stack_exchange_search_returns_results() {
    let response = original_adapter_search(
        "stackexchange", request("python sort", None), None, Some(200), STACK_EXCHANGE_RESULTS,
        "/2.3/search?order=desc&sort=relevance&intitle=python%20sort&site=stackoverflow&pagesize=10",
    ).await;
    assert_eq!(response.status, EngineStatus::Ok);
    assert_eq!(response.results.len(), 2);
    assert_eq!(response.results[0].title, "How to sort a list in Python?");
    assert!(response.results[0].url.contains("stackoverflow.com"));
}

const STACK_EXCHANGE_SERVERFAULT_TARGET: &str =
    "/2.3/search?order=desc&sort=relevance&intitle=test&site=serverfault&pagesize=10";

async fn observe_stack_exchange_site(category: &str, target: &str) {
    let response = original_adapter_search(
        "stackexchange",
        request("test", Some(category)),
        None,
        Some(200),
        EMPTY_ITEMS,
        target,
    )
    .await;
    assert_eq!(response.status, EngineStatus::Ok);
}

#[tokio::test]
async fn o05_stack_exchange_search_defaults_to_stackoverflow() {
    observe_stack_exchange_site("general", STACK_EXCHANGE_DEFAULT_TARGET).await;
}

#[tokio::test]
async fn o05_stack_exchange_search_serverfault_site() {
    observe_stack_exchange_site(
        "stackexchange:serverfault",
        STACK_EXCHANGE_SERVERFAULT_TARGET,
    )
    .await;
}

#[tokio::test]
async fn o05_stack_exchange_search_code_site() {
    observe_stack_exchange_site("stackexchange:code", STACK_EXCHANGE_DEFAULT_TARGET).await;
}

#[tokio::test]
async fn o05_stack_exchange_search_http_status_error_sanitized() {
    let key = "test-se-key-secret";
    let response = original_adapter_search(
        "stackexchange",
        request("test", None),
        Some(key),
        Some(500),
        "",
        STACK_EXCHANGE_DEFAULT_TARGET,
    )
    .await;
    assert_eq!(response.status, EngineStatus::Error);
    let message = response.error_message.expect("HTTP error diagnostic");
    assert!(!message.contains(key));
    assert_eq!(message, "Stack Exchange returned an unsuccessful status");
}

#[tokio::test]
async fn o05_stack_exchange_search_broad_exception_sanitized() {
    let key = "test-se-key-secret";
    let response = original_adapter_search(
        "stackexchange",
        request("test", None),
        Some(key),
        None,
        "",
        STACK_EXCHANGE_DEFAULT_TARGET,
    )
    .await;
    assert_eq!(response.status, EngineStatus::Error);
    let message = response.error_message.expect("transport error diagnostic");
    assert!(!message.contains(key));
    assert_eq!(message, "Stack Exchange request failed");
}

// Capture the actual adapter request at its transport boundary. Retaining the
// default base lets the adapter choose the namespace route on the same call.
struct DockerHubReply {
    body: &'static str,
    requests: Mutex<Vec<Request>>,
}

impl Transport for DockerHubReply {
    fn exchange(&self, request: Request) -> ExchangeFuture<'_> {
        Box::pin(async move {
            let url = request.url.clone();
            self.requests.lock().unwrap().push(request);
            Ok(Response {
                url,
                status: 200,
                headers: Default::default(),
                body: self.body.as_bytes().to_vec(),
            })
        })
    }
}

async fn dockerhub_search(query: &str, body: &'static str) -> (AdapterResponse, url::Url) {
    let fixture = Arc::new(DockerHubReply {
        body,
        requests: Mutex::new(Vec::new()),
    });
    let http = Arc::new(AdapterHttp::default());
    http.set_transport(fixture.clone()).unwrap();
    let mut registry = Registry::builtins().unwrap();
    register_packages(
        &mut registry,
        http.clone(),
        Arc::new(AllowAllAdmission),
        PackageConfig::default(),
    )
    .unwrap();
    let response = registry
        .instantiate("dockerhub")
        .unwrap()
        .search(&request(query, None))
        .await;
    http.shutdown_and_wait().await;
    let mut requests = fixture.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    let outbound = requests.pop().unwrap();
    assert_eq!(outbound.method.as_str(), "GET");
    assert_eq!(outbound.url.host_str(), Some("hub.docker.com"));
    assert_eq!(outbound.url.scheme(), "https");
    (response, outbound.url)
}

#[tokio::test]
async fn o05_dockerhub_namespace_qualified_query_preserves_namespace_and_identity() {
    for query in ["acme/python", "docker.io/acme/python:3.13"] {
        let (response, url) = dockerhub_search(
            query,
            r#"{"results":[
            {"name":"python-tools","namespace":"acme","description":"Python tooling"},
            {"name":"python","namespace":"acme","description":"Acme Python image"}
        ]}"#,
        )
        .await;
        assert_eq!(response.status, EngineStatus::Ok);
        assert_eq!(url.path(), "/v2/namespaces/acme/repositories");
        assert_eq!(url.query(), Some("name=python&page_size=30"));
        let rows: Vec<_> = response
            .results
            .iter()
            .map(|row| (row.title.as_str(), row.url.as_str()))
            .collect();
        assert_eq!(
            rows,
            [
                ("acme/python", "https://hub.docker.com/r/acme/python"),
                (
                    "acme/python-tools",
                    "https://hub.docker.com/r/acme/python-tools"
                ),
            ]
        );
    }
}

#[tokio::test]
async fn o05_dockerhub_no_exact_match_preserves_upstream_order() {
    let (response, _) = dockerhub_search(
        "py",
        r#"{"results":[
        {"name":"python-tools","description":"Python tooling"},
        {"name":"pyroscope","description":"Profiling"}
    ]}"#,
    )
    .await;
    assert_eq!(response.status, EngineStatus::Ok);
    assert_eq!(
        response
            .results
            .iter()
            .map(|row| row.title.as_str())
            .collect::<Vec<_>>(),
        ["python-tools", "pyroscope"]
    );
}

#[tokio::test]
async fn o05_dockerhub_empty_or_malformed_query_remains_non_raising() {
    for query in ["", "quay.io/acme/python/image"] {
        let (response, url) = dockerhub_search(query, r#"{"results":[]}"#).await;
        assert_eq!(response.status, EngineStatus::Ok);
        assert!(response.results.is_empty());
        assert_eq!(url.path(), "/v2/namespaces/library/repositories");
    }
}

#[tokio::test]
async fn o05_tier1_stack_exchange_defaults_to_stackoverflow() {
    for categories in [vec![], vec!["general".to_owned()]] {
        let response = original_adapter_search(
            "stackexchange",
            SearchRequest {
                categories: Some(categories),
                ..request("test", None)
            },
            None,
            Some(200),
            EMPTY_ITEMS,
            STACK_EXCHANGE_DEFAULT_TARGET,
        )
        .await;
        assert_eq!(response.status, EngineStatus::Ok);
    }
}

#[tokio::test]
async fn o05_tier1_stack_exchange_serverfault() {
    observe_stack_exchange_site(
        "stackexchange:serverfault",
        STACK_EXCHANGE_SERVERFAULT_TARGET,
    )
    .await;
}

#[tokio::test]
async fn o05_tier1_stack_exchange_code() {
    observe_stack_exchange_site("stackexchange:code", STACK_EXCHANGE_DEFAULT_TARGET).await;
}

#[test]
fn o05_capabilities_declared_failure_classes() {
    use std::collections::BTreeSet;

    let catalog = Registry::builtins().unwrap();
    for (name, expected) in [
        ("openalex", &["rate_limited", "error", "timeout"][..]),
        (
            "internetarchive",
            &["rate_limited", "blocked", "error", "timeout"],
        ),
        ("hackernews", &["error", "timeout"]),
        ("pypi", &["error", "timeout"]),
        ("stackexchange", &["rate_limited", "error"]),
    ] {
        assert_eq!(
            catalog
                .descriptor(name)
                .unwrap()
                .failure_classes
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            expected,
            "{name}"
        );
    }
    for (name, expected) in [
        (
            "shodan",
            &["rate_limited", "blocked", "error", "timeout"][..],
        ),
        (
            "urlhaus",
            &["rate_limited", "blocked", "error", "timeout", "unavailable"],
        ),
    ] {
        let descriptor = catalog.descriptor(name).unwrap();
        let actual = descriptor
            .failure_classes
            .iter()
            .map(String::as_str)
            .collect::<BTreeSet<_>>();
        assert_eq!(
            actual,
            BTreeSet::from_iter(expected.iter().copied()),
            "{name}"
        );
    }
}

#[test]
fn o05_capabilities_code_profile_known_engines() {
    use ssx_application::{
        policy::{PolicyService, SearchPolicy},
        scope::{CatalogSnapshot, EngineCapability, ScopeResolver},
    };

    let registry = Registry::builtins().unwrap();
    let catalog = CatalogSnapshot::new(
        registry
            .descriptors()
            .map(|descriptor| EngineCapability {
                name: descriptor.name.clone(),
                enabled: descriptor.enabled_by_default,
                active: false,
                available: false,
                categories: descriptor.categories.clone(),
                media_types: descriptor.supported_media_types.clone(),
                auth_ready: false,
                circuit_open: false,
                cost_class: descriptor.cost_class.clone().unwrap_or_default(),
                health_status: "unknown".into(),
                health_stale: true,
                enforced_filters: descriptor.enforced_filters.clone(),
            })
            .collect(),
    )
    .unwrap();
    let service = PolicyService {
        policy: SearchPolicy {
            grants: ["research".to_owned()].into(),
            ..SearchPolicy::default()
        },
        catalog,
        resolver: ScopeResolver::default(),
    };
    let (engines, warnings) = service.research_template_scope("code").unwrap();
    assert!(warnings.is_empty());
    assert!(engines.iter().any(|name| name == "github"));
    assert!(engines.iter().any(|name| name == "pypi"));
    assert!(
        engines
            .iter()
            .all(|name| registry.descriptor(name).is_some())
    );
}
