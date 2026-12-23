//! Successors for the original Python configuration construction and loading cases.
use serde_json::{Value, json};
use ssx_config::{
    CacheConfig, Config, ConfigScalar, EngineConfig, RankingConfig, load_config_with,
};
use std::{
    fs,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

const BRAVE_URL: &str = "https://api.search.brave.com/res/v1/web/search";

struct Fixtures(PathBuf);

impl Fixtures {
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("ssx-o05-config-{}-{nonce}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn load(&self, yaml: Option<&str>, env: &[(&str, &str)]) -> Config {
        let file = self.0.join("settings.yaml");
        if let Some(content) = yaml {
            fs::write(&file, content).unwrap();
        } else {
            assert!(!file.exists());
        }
        let env = env
            .iter()
            .map(|&(key, value)| (key.into(), value.into()))
            .collect();
        load_config_with(Some(&file), &env).unwrap()
    }
}

impl Drop for Fixtures {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn check(case: &str, observed: Value, expected: Value) {
    assert_eq!(observed, expected, "{case}");
    println!("O05_CONFIG {}", json!({"case": case, "observed": observed}));
}

#[test]
fn original_layered_configuration_predicates() {
    let engine = EngineConfig {
        base_url: "https://example.com/api".into(),
        ..EngineConfig::default()
    };
    check(
        "test_defaults",
        json!([
            engine.enabled,
            engine.timeout_ms,
            engine.max_results,
            engine.weight
        ]),
        json!([true, 5000, 10, 1.0]),
    );
    let engine = EngineConfig {
        base_url: "https://example.com".into(),
        timeout_ms: ConfigScalar::Integer(15000),
        ..EngineConfig::default()
    };
    check(
        "test_override_timeout",
        json!(engine.timeout_ms),
        json!(15000),
    );

    let config = Config::default();
    check(
        "test_empty_config",
        json!([
            config.cache.ttl_seconds,
            config.ranking.strategy,
            config.search.formats,
            config.default_engines
        ]),
        json!([
            300,
            "presence",
            ["html", "csv", "json", "rss"],
            ["brave", "wikipedia"]
        ]),
    );
    let config = Config {
        engines: [(
            "brave".into(),
            EngineConfig {
                base_url: "https://api.brave.com/search".into(),
                timeout_ms: ConfigScalar::Integer(3000),
                ..EngineConfig::default()
            },
        )]
        .into(),
        cache: CacheConfig {
            ttl_seconds: 600,
            ..CacheConfig::default()
        },
        ranking: RankingConfig {
            strategy: "weighted_fusion".into(),
            ..RankingConfig::default()
        },
        default_engines: vec!["brave".into()],
        ..Config::default()
    };
    check(
        "test_custom_config",
        json!([
            config.engines["brave"].timeout_ms,
            config.cache.ttl_seconds,
            config.ranking.strategy,
            config.default_engines
        ]),
        json!([3000, 600, "weighted_fusion", ["brave"]]),
    );

    let fixtures = Fixtures::new();
    let config = fixtures.load(None, &[]);
    let brave = &config.engines["brave"];
    check(
        "test_defaults_only",
        json!([
            config.engines.contains_key("brave"),
            brave.max_results,
            brave.base_url,
            config.cache.ttl_seconds
        ]),
        json!([true, 20, BRAVE_URL, 300]),
    );
    let config = fixtures.load(None, &[]);
    check(
        "test_missing_config_file_is_not_error",
        json!([
            config.engines.contains_key("brave"),
            config.cache.ttl_seconds
        ]),
        json!([true, 300]),
    );
    let config = fixtures.load(
        None,
        &[
            ("SEARCH_CACHE_TTL_SECONDS", "900"),
            ("SEARCH_LOG_LEVEL", "DEBUG"),
            ("SEARCH_DEFAULT_ENGINES", "wikipedia,brave"),
            ("SEARCH_FORMATS", "html,json"),
        ],
    );
    check(
        "test_env_var_global_settings",
        json!([
            config.cache.ttl_seconds,
            config.log_level,
            config.default_engines,
            config.search.formats
        ]),
        json!([900, "DEBUG", ["wikipedia", "brave"], ["html", "json"]]),
    );
    let config = fixtures.load(None, &[("ENGINE_BRAVE_API_KEY", "super-secret-key")]);
    check(
        "test_engine_api_key_from_env",
        json!(config.engines["brave"].api_key.expose() == Some("super-secret-key")),
        json!(true),
    );
    let config = fixtures.load(None, &[("HF_TOKEN", "hf-test-token")]);
    check(
        "test_huggingface_token_alias_from_env",
        json!(config.engines["huggingface"].api_key.expose() == Some("hf-test-token")),
        json!(true),
    );
    let config = fixtures.load(
        None,
        &[
            ("ENGINE_CENSYS_API_KEY", "censys-test-id"),
            ("ENGINE_CENSYS_API_SECRET", "censys-test-secret"),
        ],
    );
    let censys = &config.engines["censys"];
    check(
        "test_censys_api_secret_from_env",
        json!([
            censys.api_key.expose() == Some("censys-test-id"),
            censys.api_secret.expose() == Some("censys-test-secret")
        ]),
        json!([true, true]),
    );

    let config = fixtures.load(Some(
        "engines:\n  brave: {timeout_ms: 2000, max_results: 5}\ncache: {ttl_seconds: 600}\nsearch: {formats: [html, json]}\n"
    ), &[]);
    let brave = &config.engines["brave"];
    check(
        "test_config_file_overrides_defaults",
        json!([
            brave.timeout_ms,
            brave.max_results,
            brave.base_url,
            config.cache.ttl_seconds,
            config.search.formats
        ]),
        json!([2000, 5, BRAVE_URL, 600, ["html", "json"]]),
    );
    let config = fixtures.load(Some(
        "engines:\n  customapi: {base_url: 'https://custom.api/search', type: api, timeout_ms: 4000}\n"
    ), &[]);
    check(
        "test_config_file_adds_new_engine",
        json!([
            config.engines.contains_key("customapi"),
            config.engines["customapi"].base_url
        ]),
        json!([true, "https://custom.api/search"]),
    );
    let config = fixtures.load(
        Some("engines:\n  brave: {timeout_ms: 2000}\n"),
        &[("ENGINE_BRAVE_TIMEOUT_MS", "1")],
    );
    check(
        "test_env_var_overrides_config_file",
        json!(config.engines["brave"].timeout_ms),
        json!(1),
    );
}
