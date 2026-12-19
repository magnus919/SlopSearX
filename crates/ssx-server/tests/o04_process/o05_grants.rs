//! Separate packaged-server startups prove that workflow grants leave public HTTP intact.
use super::*;
use serde_json::json;

const VARIABLES: [&str; 5] = [
    "MCP_GRANT_RETRIEVAL_RECEIPTS",
    "MCP_GRANT_SAVED_SEARCH_EVENTS",
    "MCP_GRANT_SAVED_SEARCHES",
    "MCP_GRANT_DEPENDENCY_DOSSIER",
    "MCP_GRANT_RESEARCH",
];

const SOURCE_CONTRACT: &str = include_str!("../../../../tests/fixtures/searxng_api_contract.json");

fn request(address: SocketAddr, method: &str, path: &str, params: &Value) -> (u16, String, String) {
    // Every literal in this pinned request corpus is already query/form-safe.
    let encoded = params
        .as_object()
        .unwrap()
        .iter()
        .map(|(key, value)| {
            let value = value
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| value.to_string());
            for token in [key, &value] {
                assert!(
                    !token.is_empty()
                        && token
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
                );
            }
            format!("{key}={value}")
        })
        .collect::<Vec<_>>()
        .join("&");
    if method == "GET" {
        return http_get_with_content_type(address, &format!("{path}?{encoded}"));
    }
    assert_eq!(method, "POST");
    let mut stream = TcpStream::connect_timeout(&address, IO_TIMEOUT).unwrap();
    stream.set_read_timeout(Some(IO_TIMEOUT)).unwrap();
    stream.set_write_timeout(Some(IO_TIMEOUT)).unwrap();
    write!(stream, "POST {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{encoded}", encoded.len()).unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    let (headers, body) = reply.split_once("\r\n\r\n").unwrap();
    let status = headers.split_whitespace().nth(1).unwrap().parse().unwrap();
    let content_type = headers
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        .unwrap()
        .1
        .trim();
    (status, content_type.to_owned(), body.to_owned())
}

fn matrix(address: SocketAddr, research: bool) -> serde_json::Map<String, Value> {
    let source: Value = serde_json::from_str(SOURCE_CONTRACT).unwrap();
    let mut records = serde_json::Map::new();
    let row = u8::from(research);
    for case in source["request_matrix"].as_array().unwrap() {
        let method = case["method"].as_str().unwrap();
        let path = case["path"].as_str().unwrap();
        let (status, media_type, body) = request(address, method, path, &case["params"]);
        let name = case["name"].as_str().unwrap();
        assert_eq!(status as u64, case["status"].as_u64().unwrap(), "{name}");
        assert!(
            media_type.starts_with(case["media_type"].as_str().unwrap()),
            "{name}"
        );
        let expected_error = case["error"].as_str();
        if let Some(error) = expected_error {
            let body: Value = serde_json::from_str(&body).unwrap();
            assert_eq!(body["error"], error);
        }
        records.insert(format!("tests/test_searxng_api_contract.py::test_request_matrix_matches_pinned_searxng_contract[{row}-{name}]"),
            json!({"status":status,"media_type":media_type,"error":expected_error,"method":method,
                "path":path,"params":case["params"],"research_enabled":research}));
    }
    let (status, health_media_type, body) = http_get_with_content_type(address, "/healthz");
    assert_eq!((status, body.as_str()), (200, "OK"));
    assert!(health_media_type.starts_with("text/plain"));
    let (status, body) = http_get(address, "/config");
    assert_eq!(status, 200);
    let config: Value = serde_json::from_str(&body).unwrap();
    assert!(config["categories"].is_array());
    for key in source["config"]["required_top_level"].as_array().unwrap() {
        assert!(config.get(key.as_str().unwrap()).is_some());
    }
    let first = config["engines"].as_array().unwrap().first().unwrap();
    for key in source["config"]["required_engine_fields"]
        .as_array()
        .unwrap()
    {
        assert!(first.get(key.as_str().unwrap()).is_some());
    }
    assert!(first.get("api_key").is_none());
    records.insert(format!("tests/test_searxng_api_contract.py::test_healthz_and_config_shape_match_reference[{row}]"),
        json!({"healthz":"OK","healthz_media_type":health_media_type,"config":config,"research_enabled":research}));
    records
}

fn result_fields(address: SocketAddr, data: &Value, research: bool) -> Value {
    let source: Value = serde_json::from_str(SOURCE_CONTRACT).unwrap();
    let first = data["results"].as_array().unwrap().first().unwrap();
    for key in source["config"]["required_result_fields"]
        .as_array()
        .unwrap()
    {
        assert!(first.get(key.as_str().unwrap()).is_some());
    }
    let url = first["url"].as_str().unwrap();
    let path = url.strip_prefix("https://www.npmjs.com").unwrap();
    assert_eq!(
        first["parsed_url"],
        json!(["https", "www.npmjs.com", path, "", "", ""])
    );
    assert!(data["meta"].is_object());
    assert!(first.get("tier").is_some());
    assert!(data["meta"].get("artifact").is_none());
    assert!(first.get("artifact").is_none());
    for key in ["source", "lineage"] {
        assert!(data.get(key).is_none());
        assert!(first.get(key).is_none());
    }
    let (status, media_type, _) =
        http_get_with_content_type(address, "/search?q=contract&format=yaml");
    assert_eq!(status, 200);
    assert!(media_type.starts_with("text/vnd.yaml+markdown"));
    json!({"status":status,"yaml_media_type":media_type,"result":first,"research_enabled":research})
}

fn public_command(config: &Path, socket: &Path, flags: [bool; 5]) -> Command {
    let mut command = Command::new(SERVER);
    command
        .args(["--listen", "127.0.0.1:0", "--engine", "npm"])
        .env_clear()
        .env("SLOPSEARX_CONFIG", config)
        .env("VALKEY_URL", format!("unix://{}", socket.display()));
    for (variable, enabled) in VARIABLES.into_iter().zip(flags) {
        command.env(variable, if enabled { "1" } else { "0" });
    }
    command
}

fn disabled_formats(root: &Path, index: usize, research: bool) -> (Value, Option<Value>) {
    let directory = root.join(format!("g{index}"));
    fs::create_dir(&directory).unwrap();
    let (_valkey, socket) = private_valkey(&directory);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let upstream = listener.local_addr().unwrap();
    let config = directory.join("config.yml");
    fs::write(
        &config,
        json!({
            "enable_suggestions":false,
            "search":{"formats":["html","json"]},
            "engines":{"npm":{"enabled":true,"base_url":format!("http://{upstream}/packages")},"openalex":{"enabled":true,"base_url":format!("http://{upstream}/scholarly")}}
        })
        .to_string(),
    )
    .unwrap();
    let mut command = public_command(&config, &socket, [false, false, false, false, research]);
    command.args(["--engine", "openalex"]);
    packaged_loopback::verify_config(
        &[
            ("npm", upstream, "/packages"),
            ("openalex", upstream, "/scholarly"),
        ],
        &command,
    )
    .unwrap();
    let (mut server, address) = start_fixture_process(command, "address");
    let source: Value = serde_json::from_str(SOURCE_CONTRACT).unwrap();
    let observed = source["disabled_formats"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(format, want)| {
            assert!(matches!(format.as_str(), "csv" | "rss"));
            let (status, media_type, _) =
                http_get_with_content_type(address, &format!("/search?q=contract&format={format}"));
            assert_eq!(status as u64, want["status"].as_u64().unwrap());
            assert!(media_type.starts_with(want["media_type"].as_str().unwrap()));
            (
                format.clone(),
                json!({"status":status,"media_type":media_type}),
            )
        })
        .collect::<serde_json::Map<_, _>>();
    assert_eq!(observed.len(), 2);
    let date_window = (!research).then(|| {
        let (status, body) = http_get(
            address,
            "/search?q=climate&engines=openalex&time_range=all&format=json",
        );
        assert_eq!(status, 400);
        let body: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["error"], "invalid_filter");
        assert_eq!(body["field"], "time_range");
        assert!(
            !body["message"]
                .as_str()
                .unwrap()
                .split_whitespace()
                .any(|word| word == "q")
        );
        json!({"status":status,"body":body,"engine":"openalex","upstream_dispatched":false})
    });
    stop_server(&mut server, address);
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    (
        json!({"status":403,"formats":observed,"upstream_dispatched":false,"research_enabled":research,"joined":true}),
        date_window,
    )
}

fn sample(root: &Path, index: usize, flags: [bool; 5], check_reference: bool) -> Value {
    let directory = root.join(format!("g{index}"));
    fs::create_dir(&directory).unwrap();
    let (_valkey, socket) = private_valkey(&directory);
    let (upstream, upstream_request) = single_upstream_fixture(
        "application/json",
        r#"{"objects":[
          {"package":{"name":"fixture-one","version":"1.0.0","description":"One","links":{"npm":"https://example.test/one"}}},
          {"package":{"name":"fixture-two","version":"1.0.0","description":"Two","links":{"npm":"https://example.test/two"}}},
          {"package":{"name":"fixture-three","version":"1.0.0","description":"Three","links":{"npm":"https://example.test/three"}}}
        ]}"#,
    );
    let config = directory.join("config.yml");
    fs::write(
        &config,
        json!({
            "enable_suggestions":false,
            "engines":{"npm":{"enabled":true,"base_url":format!("http://{upstream}/packages")}}
        })
        .to_string(),
    )
    .unwrap();
    let command = public_command(&config, &socket, flags);
    packaged_loopback::verify_config(&[("npm", upstream, "/packages")], &command).unwrap();
    let (mut server, address) = start_fixture_process(command, "address");
    assert_eq!(http_get(address, "/healthz"), (200, "OK".into()));
    let query = if check_reference {
        "contract"
    } else {
        "compatibility"
    };
    let (status, content_type, body) =
        http_get_with_content_type(address, &format!("/search?q={query}&format=json"));
    assert_eq!(status, 200, "grant settings {flags:?}");
    assert!(content_type.starts_with("application/json"));
    let mut data: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(data["query"], query);
    assert_eq!(data["number_of_results"], 3);
    let results = data["results"].as_array().unwrap();
    assert_eq!(results.len(), 3);
    for result in results {
        assert!(
            result["title"]
                .as_str()
                .is_some_and(|title| !title.is_empty())
        );
        assert!(result["url"].as_str().is_some_and(|url| !url.is_empty()));
    }
    let request = upstream_request.join().unwrap();
    assert!(request.starts_with("GET /packages?") && request.contains(query));
    let reference = check_reference.then(|| {
        let mut cases = matrix(address, flags[4]);
        let row = u8::from(flags[4]);
        cases.insert(format!("tests/test_searxng_api_contract.py::test_result_fields_are_required_but_slopsearx_extensions_are_allowed[{row}]"),
            result_fields(address, &data, flags[4]));
        cases
    });
    stop_server(&mut server, address);
    let meta = data["meta"].as_object_mut().unwrap();
    assert!(meta.remove("query_id").is_some());
    assert!(meta.remove("response_time_ms").is_some());
    if let Some(engine) = meta
        .get_mut("engine_status")
        .and_then(|statuses| statuses["npm"].as_object_mut())
    {
        // Live loopback transport timing is inherently request-specific.
        engine.remove("latency_ms");
    }
    json!({"variables":VARIABLES,"enabled":flags,"status":status,"content_type":content_type,
        "response":data,"reference":reference,"owned_upstream_request":request.trim(),"joined":true})
}

#[test]
#[ignore = "O05 requires an explicitly guarded no-Python run"]
fn public_search_is_independent_of_workflow_grants() {
    packaged_loopback::verify_current_isolation().unwrap();
    let scratch = Scratch::create();
    let mut observed = Vec::new();
    let mut records = serde_json::Map::new();
    for receipt in [false, true] {
        for event in [false, true] {
            for saved in [false, true] {
                let record = sample(
                    &scratch.0,
                    observed.len(),
                    [receipt, event, saved, false, false],
                    false,
                );
                let suffix = format!(
                    "{}-{}-{}",
                    u8::from(receipt),
                    u8::from(event),
                    u8::from(saved)
                );
                records.insert(format!("tests/test_server.py::TestSearchEndpoint::test_additive_mcp_grants_do_not_change_searxng_json[{suffix}]"), record.clone());
                observed.push(record);
            }
        }
    }
    let mut disabled_startups = 0;
    for research in [false, true] {
        let reference = sample(
            &scratch.0,
            observed.len(),
            [false, false, false, false, research],
            true,
        );
        records.extend(reference["reference"].as_object().unwrap().clone());
        observed.push(reference);
        let row = u8::from(research);
        let (denials, date_window) = disabled_formats(&scratch.0, 100 + usize::from(row), research);
        if !research {
            let csv = &denials["formats"]["csv"];
            assert_eq!(csv["status"], 403);
            assert!(csv["media_type"].as_str().unwrap().contains("text/csv"));
            records.insert(
                "tests/test_server.py::TestSearchEndpoint::test_disabled_format_returns_403".into(),
                csv.clone(),
            );
        }
        records.insert(format!("tests/test_searxng_api_contract.py::test_disabled_formats_fail_closed_like_reference[{row}]"),denials);
        if let Some(date_window) = date_window {
            records.insert(
                "tests/test_server.py::test_invalid_date_window_reports_filter_error".into(),
                date_window,
            );
        }
        disabled_startups += 1;
        let disabled = if research {
            let record = sample(
                &scratch.0,
                observed.len(),
                [false, false, false, false, true],
                false,
            );
            observed.push(record.clone());
            record
        } else {
            observed[0].clone()
        };
        for (name, flags) in [
            (
                "test_saved_event_grant_does_not_change_http_search",
                [false, true, false, false, research],
            ),
            (
                "test_dependency_dossier_grant_does_not_change_http_search",
                [false, false, false, true, research],
            ),
        ] {
            let enabled = if research || flags[3] {
                let record = sample(&scratch.0, observed.len(), flags, false);
                observed.push(record.clone());
                record
            } else {
                observed[2].clone()
            };
            assert_eq!(
                disabled["response"], enabled["response"],
                "{name} {flags:?}"
            );
            let row = u8::from(research);
            records.insert(
                format!("tests/test_searxng_api_contract.py::{name}[{row}]"),
                json!({"disabled":disabled,"enabled":enabled}),
            );
        }
    }
    for case in &observed {
        if case["reference"].is_null() {
            assert_eq!(case["response"], observed[0]["response"]);
        }
    }
    assert_eq!(records.len(), 42);
    println!(
        "O05_GRANTS {}",
        json!({"records":records,"distinct_startups":observed.len() + disabled_startups,"server_binary":SERVER})
    );
}
