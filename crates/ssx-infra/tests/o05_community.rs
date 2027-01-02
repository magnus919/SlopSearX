use ssx_domain::{EngineStatus, SearchRequest};
use ssx_infra::{
    adapters::{AllowAllAdmission, CommunityConfig, register_community},
    http::AdapterHttp,
};
use ssx_registry::Registry;
use std::{sync::Arc, time::Duration};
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

async fn original_adapter_search(
    engine: &str,
    query: &str,
    token: Option<&str>,
    status: u16,
    body: &'static str,
    target: &str,
) -> ssx_domain::AdapterResponse {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let fixture = tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let head = read_head(&mut stream).await;
            if head.is_empty() {
                continue;
            }
            let response = format!(
                "HTTP/1.1 {status} Fixture\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
            return String::from_utf8(head).unwrap();
        }
    });

    let mut config = CommunityConfig::default();
    let (cfg, path) = match engine {
        "github" => (&mut config.github.0, ""),
        "hackernews" => (&mut config.hackernews.0, "/api/v1/search"),
        "huggingface" => (&mut config.huggingface.0, "/api"),
        _ => panic!("unexpected fixture engine: {engine}"),
    };
    cfg.base_url = format!("http://{address}{path}");
    cfg.api_key = token.map(|token| ssx_domain::oauth::Secret::new(token.into()).unwrap());
    let http = Arc::new(AdapterHttp::default());
    let mut registry = Registry::builtins().unwrap();
    register_community(
        &mut registry,
        http.clone(),
        Arc::new(AllowAllAdmission),
        config,
    )
    .unwrap();
    let adapter = registry.instantiate(engine).unwrap();
    let response = tokio::time::timeout(
        Duration::from_secs(6),
        adapter.search(&SearchRequest {
            query: query.into(),
            ..SearchRequest::default()
        }),
    )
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
    let authorization: Vec<_> = lines
        .filter_map(|line| line.split_once(':'))
        .filter(|(name, _)| name.eq_ignore_ascii_case("authorization"))
        .map(|(_, value)| value.trim())
        .collect();
    let expected_authorization = token.map(|token| format!("Bearer {token}"));
    assert_eq!(authorization, expected_authorization.as_deref().as_slice());
    response
}

#[tokio::test]
async fn o05_github_search_repos() {
    let response = original_adapter_search(
        "github",
        "test repo",
        Some("test-token"),
        200,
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
        "test",
        None,
        200,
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
        "test",
        Some("test-token"),
        422,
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
        "search engine",
        None,
        200,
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
        "ask",
        None,
        200,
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
        "llm",
        None,
        200,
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
