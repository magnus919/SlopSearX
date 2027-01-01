//! Successors for the original Python configuration construction and loading cases.
#![cfg(unix)]

use serde_json::{Value, json};
use ssx_config::{
    CacheConfig, Config, ConfigScalar, EngineConfig, RankingConfig, load_config, load_config_with,
};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

const BRAVE_URL: &str = "https://api.search.brave.com/res/v1/web/search";
const CHILD_CASE: &str = "SSX_O05_CONFIG_CHILD_CASE";
const CHILD_MARKER: &str = "O05_CONFIG_CHILD ";
const LEGACY_DEFAULT_PATH: &str = "/etc/slopsearx/config.yaml";

struct Fixtures(PathBuf);
struct DefaultFile(PathBuf);

impl Fixtures {
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::var_os("SLOPSEARX_TEST_TEMP_ROOT").expect("registered fixture root");
        assert!(
            Path::new(&root).is_absolute(),
            "fixture root must be absolute"
        );
        let root = fs::canonicalize(root).unwrap();
        let path = root.join(format!("ssx-o05-config-{}-{nonce}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn load_explicit(&self, yaml: Option<&str>, env: &[(&str, &str)]) -> Config {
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

    fn observe_default(&self, case: &str, env: &[(&str, &str)]) -> Value {
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "original_layered_configuration_predicates",
                "--include-ignored",
                "--show-output",
                "--test-threads=1",
            ])
            .current_dir(&self.0)
            .env_clear()
            .env(CHILD_CASE, case)
            .envs(env.iter().copied())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{case}: isolated configuration child failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8(output.stdout).unwrap();
        let mut rows = stdout
            .lines()
            .filter_map(|line| line.strip_prefix(CHILD_MARKER));
        let observed =
            serde_json::from_str(rows.next().expect("missing default-path observation")).unwrap();
        assert!(
            rows.next().is_none(),
            "{case}: duplicate default-path observation"
        );
        observed
    }

    fn check_default(&self, case: &str, env: &[(&str, &str)], expected: Value) {
        check(
            case,
            self.observe_default(case, env),
            default_path_observation(false, expected),
        );
    }

    fn private_default_dir(&self) -> PathBuf {
        let root = self.0.parent().unwrap();
        let private = fs::canonicalize(
            std::env::var_os("SSX_O05_CONFIG_DEFAULT_DIR").expect("private default fixture mount"),
        )
        .unwrap();
        assert!(private != root && private.starts_with(root));
        let default_dir = Path::new(LEGACY_DEFAULT_PATH).parent().unwrap();
        assert_ne!(private, fs::canonicalize(default_dir).unwrap());
        let mount = fs::metadata(default_dir).unwrap();
        let source = fs::metadata(&private).unwrap();
        assert_eq!(
            (mount.dev(), mount.ino()),
            (source.dev(), source.ino()),
            "default directory must be mounted from the private fixture"
        );
        assert!(!private.join("config.yaml").try_exists().unwrap());
        private
    }
}

impl DefaultFile {
    fn new(directory: &Path) -> Self {
        let path = directory.join("config.yaml");
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)
            .unwrap();
        let cleanup = Self(path);
        file.write_all(b"cache:\n  ttl_seconds: 731\n").unwrap();
        cleanup
    }
}

impl Drop for DefaultFile {
    fn drop(&mut self) {
        fs::remove_file(&self.0).unwrap();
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

fn default_path_observation(present: bool, value: Value) -> Value {
    let input = if present {
        "no-argument-default-file-present"
    } else {
        "no-argument-default-file-absent"
    };
    json!({"input": input, "value": value})
}

fn observe_default(case: &str) {
    let path = Path::new(LEGACY_DEFAULT_PATH);
    let present = case == "known_default_file";
    assert_eq!(
        path.try_exists().unwrap(),
        present,
        "{case}: unexpected default configuration presence"
    );
    let config = load_config(None).unwrap();
    let value = match case {
        "test_defaults_only" => {
            let brave = &config.engines["brave"];
            json!([
                config.engines.contains_key("brave"),
                brave.max_results,
                brave.base_url,
                config.cache.ttl_seconds
            ])
        }
        "test_env_var_global_settings" => json!([
            config.cache.ttl_seconds,
            config.log_level,
            config.default_engines,
            config.search.formats
        ]),
        "test_engine_api_key_from_env" => {
            json!(config.engines["brave"].api_key.expose() == Some("super-secret-key"))
        }
        "test_huggingface_token_alias_from_env" => {
            json!(config.engines["huggingface"].api_key.expose() == Some("hf-test-token"))
        }
        "test_censys_api_secret_from_env" => {
            let censys = &config.engines["censys"];
            json!([
                censys.api_key.expose() == Some("censys-test-id"),
                censys.api_secret.expose() == Some("censys-test-secret")
            ])
        }
        "known_default_file" => json!(config.cache.ttl_seconds),
        _ => panic!("unexpected default-path configuration case"),
    };
    assert_eq!(
        path.try_exists().unwrap(),
        present,
        "{case}: default configuration presence changed"
    );
    println!("{CHILD_MARKER}{}", default_path_observation(present, value));
}

#[test]
#[ignore = "requires the O05 sandbox and private absolute default configuration mount"]
fn original_layered_configuration_predicates() {
    if let Ok(case) = std::env::var(CHILD_CASE) {
        observe_default(&case);
        return;
    }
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
    let default_dir = fixtures.private_default_dir();
    let absent = fixtures.observe_default("test_defaults_only", &[]);
    let present = {
        let _file = DefaultFile::new(&default_dir);
        fixtures.observe_default("known_default_file", &[])
    };
    check(
        "test_defaults_only",
        json!({"missing": absent, "known_file_control": present}),
        json!({
            "missing": default_path_observation(false, json!([true, 20, BRAVE_URL, 300])),
            "known_file_control": default_path_observation(true, json!(731)),
        }),
    );
    let config = fixtures.load_explicit(None, &[]);
    check(
        "test_missing_config_file_is_not_error",
        json!([
            config.engines.contains_key("brave"),
            config.cache.ttl_seconds
        ]),
        json!([true, 300]),
    );
    fixtures.check_default(
        "test_env_var_global_settings",
        &[
            ("SEARCH_CACHE_TTL_SECONDS", "900"),
            ("SEARCH_LOG_LEVEL", "DEBUG"),
            ("SEARCH_DEFAULT_ENGINES", "wikipedia,brave"),
            ("SEARCH_FORMATS", "html,json"),
        ],
        json!([900, "DEBUG", ["wikipedia", "brave"], ["html", "json"]]),
    );
    fixtures.check_default(
        "test_engine_api_key_from_env",
        &[("ENGINE_BRAVE_API_KEY", "super-secret-key")],
        json!(true),
    );
    fixtures.check_default(
        "test_huggingface_token_alias_from_env",
        &[("HF_TOKEN", "hf-test-token")],
        json!(true),
    );
    fixtures.check_default(
        "test_censys_api_secret_from_env",
        &[
            ("ENGINE_CENSYS_API_KEY", "censys-test-id"),
            ("ENGINE_CENSYS_API_SECRET", "censys-test-secret"),
        ],
        json!([true, true]),
    );

    let config = fixtures.load_explicit(Some(
        "cache:\n  ttl_seconds: 600\nengines:\n  brave:\n    max_results: 5\n    timeout_ms: 2000\nsearch:\n  formats:\n  - html\n  - json\n"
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
    let config = fixtures.load_explicit(Some(
        "engines:\n  customapi:\n    base_url: https://custom.api/search\n    timeout_ms: 4000\n    type: api\n"
    ), &[]);
    check(
        "test_config_file_adds_new_engine",
        json!([
            config.engines.contains_key("customapi"),
            config.engines["customapi"].base_url
        ]),
        json!([true, "https://custom.api/search"]),
    );
    let config = fixtures.load_explicit(
        Some("engines:\n  brave:\n    timeout_ms: 2000\n"),
        &[("ENGINE_BRAVE_TIMEOUT_MS", "1")],
    );
    check(
        "test_env_var_overrides_config_file",
        json!(config.engines["brave"].timeout_ms),
        json!(1),
    );
}
