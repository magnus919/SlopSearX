//! Case-level HTTP successors for the retained Python source assertions.
#![cfg(unix)]

#[path = "../../ssx-infra/tests/support/packaged_loopback.rs"]
#[allow(dead_code)]
mod loopback;

use reqwest::{Client, Method};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::SocketAddr,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::Duration,
};

const TIMEOUT: Duration = Duration::from_secs(5);

fn executable_sha256(path: &Path) -> String {
    Sha256::digest(fs::read(path).unwrap())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

struct Fixture {
    child: Child,
    address: SocketAddr,
    directory: PathBuf,
    receipt: Value,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

impl Fixture {
    fn start(binary: &Path, root: &Path, scenario: &str) -> Self {
        let directory = root.join(scenario);
        fs::create_dir(&directory).unwrap();
        let child = Command::new(binary)
            .arg(directory.join("dispatch.jsonl"))
            .args(["dark", "stdin", scenario])
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(fs::File::create(directory.join("stderr.log")).unwrap())
            .spawn()
            .unwrap();
        let mut fixture = Self {
            child,
            address: ([127, 0, 0, 1], 0).into(),
            directory,
            receipt: Value::Null,
        };
        let stdout = fixture.child.stdout.take().unwrap();
        let (send, result) = std::sync::mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let mut line = String::new();
            let read = BufReader::new(stdout).read_line(&mut line);
            let _ = send.send(read.map(|_| line));
        });
        let startup: Value =
            serde_json::from_str(&result.recv_timeout(TIMEOUT).unwrap().unwrap()).unwrap();
        fixture.address = startup["address"].as_str().unwrap().parse().unwrap();
        assert!(fixture.address.ip().is_loopback());
        assert_ne!(fixture.address.port(), 0);
        assert_eq!(startup["mode"], "offline-t02-fixture");
        fixture.receipt = json!({
            "scenario": scenario, "pid": fixture.child.id(), "startup": startup
        });
        fixture
    }

    fn calls(&self) -> Vec<Value> {
        fs::read_to_string(self.directory.join("dispatch.jsonl"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    async fn request(
        &self,
        client: &Client,
        method: &Method,
        path: &str,
        params: &[(&str, &str)],
    ) -> (u16, String) {
        let (status, _, body) = self.request_with_media(client, method, path, params).await;
        (status, body)
    }

    async fn request_with_media(
        &self,
        client: &Client,
        method: &Method,
        path: &str,
        params: &[(&str, &str)],
    ) -> (u16, String, String) {
        let encoded = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(params.iter().copied())
            .finish();
        let endpoint = format!("http://{}{path}", self.address);
        let request = if method == Method::GET {
            client.get(format!("{endpoint}?{encoded}"))
        } else {
            assert_eq!(*method, Method::POST);
            client
                .post(endpoint)
                .header("Content-Type", "application/x-www-form-urlencoded")
                .body(encoded)
        };
        let response = request.send().await.unwrap();
        let media = response.headers()["content-type"]
            .to_str()
            .unwrap()
            .to_owned();
        (
            response.status().as_u16(),
            media,
            response.text().await.unwrap(),
        )
    }

    async fn stop(mut self) -> Value {
        self.child
            .stdin
            .take()
            .unwrap()
            .write_all(b"STOP\n")
            .unwrap();
        let deadline = std::time::Instant::now() + TIMEOUT;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(
                    status.success(),
                    "native HTTP fixture failed during shutdown"
                );
                self.receipt["joined"] = json!(true);
                return std::mem::take(&mut self.receipt);
            }
            assert!(
                std::time::Instant::now() < deadline,
                "native shutdown timed out"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

async fn rejection(
    fixture: &Fixture,
    client: &Client,
    method: &Method,
    path: &str,
    params: &[(&str, &str)],
    expected: (&str, Option<&str>),
) -> Value {
    let before = fixture.calls();
    let (status, media, text) = fixture
        .request_with_media(client, method, path, params)
        .await;
    assert_eq!(status, 400, "{method} {path} {params:?}: {text}");
    assert!(
        media.starts_with("application/json"),
        "{method} {path} {params:?}: {media}"
    );
    let body: Value = serde_json::from_str(&text)
        .unwrap_or_else(|error| panic!("{method} {path} {params:?}: {error}"));
    assert_eq!(body["error"], expected.0, "{method} {path} {params:?}");
    if let Some(field) = expected.1 {
        assert_eq!(body["field"], field, "{method} {path} {params:?}");
    }
    assert_eq!(
        fixture.calls(),
        before,
        "rejected request reached the engine"
    );
    json!({"status": status, "method":method.as_str(), "path":path, "params":params,
        "body":body, "engine_call_delta":0})
}

async fn dates(fixture: &Fixture, client: &Client, records: &mut serde_json::Map<String, Value>) {
    let bad: [&[(&str, &str)]; 12] = [
        &[("date_from", "")],
        &[("date_from", "2023-02-29")],
        &[("date_to", "2024-02-30")],
        &[("date_from", "2024-03-01"), ("date_to", "2024-02-29")],
        &[("date_from", "2024-02-29"), ("time_range", "day")],
        &[("date_from", "2024-02-29"), ("engines", "contract")],
        &[
            ("date_from", "2024-02-29"),
            ("engines", "openalex,contract"),
        ],
        &[("fromDate", "2024-02-29")],
        &[("timeRange", "week")],
        &[("DateFrom", "2024-02-29")],
        &[("dateFrom", "2024-02-29")],
        &[("date_start", "2024-02-29")],
    ];
    let bounds = [
        (Some("2024-02-29"), Some("2024-02-29")),
        (Some("2024-02-29"), None),
        (None, Some("2024-02-29")),
    ];
    for method in [Method::GET, Method::POST] {
        let verb = method.as_str().to_ascii_lowercase();
        let common = [
            ("q", "climate"),
            ("format", "json"),
            ("engines", "openalex"),
        ];
        for (index, extra) in bad.iter().enumerate() {
            let mut params = common.to_vec();
            for &(field, value) in *extra {
                params.retain(|(key, _)| *key != field);
                params.push((field, value));
            }
            let receipt = rejection(
                fixture,
                client,
                &method,
                "/search",
                &params,
                ("invalid_filter", None),
            )
            .await;
            records.insert(
                format!("test_absolute_dates_reject_before_dispatch[{verb}-bad{index}]"),
                receipt,
            );
        }
        let mut repeated = common.to_vec();
        repeated.extend([("date_from", "bad"), ("date_from", "2024-02-29")]);
        let receipt = rejection(
            fixture,
            client,
            &method,
            "/search",
            &repeated,
            ("invalid_filter", Some("date_from")),
        )
        .await;
        records.insert(format!("test_repeated_date_bounds_reject[{verb}]"), receipt);
        for (format, expected_media) in [("csv", "text/csv"), ("rss", "application/rss+xml")] {
            let params = [
                ("q", "climate"),
                ("format", format),
                ("engines", "openalex"),
                ("date_from", "2024-02-29"),
            ];
            let before = fixture.calls();
            let (status, media, body) = fixture
                .request_with_media(client, &method, "/search", &params)
                .await;
            assert_eq!(status, 400, "{verb} {format}: {body}");
            assert!(
                media.starts_with(expected_media),
                "{verb} {format}: {media}"
            );
            assert!(
                body.contains("Bounded publication-date proof requires"),
                "{verb} {format}: {body}"
            );
            assert_eq!(fixture.calls(), before, "{verb} {format} dispatched");
            let receipt = json!({"status":status,"method":method.as_str(),"path":"/search",
                "params":params,"media_type":media,"body":body,"engine_call_delta":0});
            records.insert(
                format!(
                    "test_bounded_formats_without_proof_reject_before_dispatch[{verb}-{format}]"
                ),
                receipt,
            );
        }
        for path in ["/", "/search"] {
            for format in ["json", "yaml"] {
                for (index, (from, to)) in bounds.into_iter().enumerate() {
                    let mut params = vec![
                        ("q", "climate"),
                        ("format", format),
                        ("engines", "openalex"),
                    ];
                    params.extend(from.map(|value| ("date_from", value)));
                    params.extend(to.map(|value| ("date_to", value)));
                    let before = fixture.calls();
                    let (status, text) = fixture.request(client, &method, path, &params).await;
                    assert_eq!(status, 200, "{method} {path} {params:?}");
                    let data: Value = if format == "json" {
                        serde_json::from_str(&text).unwrap()
                    } else {
                        serde_saphyr::from_str(text.split_once("---\n").unwrap().0).unwrap()
                    };
                    let after = fixture.calls();
                    assert_eq!(after.len(), before.len() + 1);
                    let forwarded = after.last().unwrap();
                    assert_eq!(forwarded["date_from"], json!(from));
                    assert_eq!(forwarded["date_to"], json!(to));
                    assert_eq!(data["meta"]["engine_status"]["openalex"]["status"], "ok");
                    let proof = &data["meta"]["date_filter"];
                    assert_eq!(
                        proof["requested"],
                        json!({"date_from":from,"date_to":to,"time_range":null})
                    );
                    assert_eq!(proof["applied"], json!({"date_from":from,"date_to":to}));
                    assert_eq!(proof["status"], "enforced");
                    assert_eq!(proof["engines"], json!(["openalex"]));
                    assert_eq!(proof["enforced_by"], json!(["upstream:openalex"]));
                    assert_eq!(proof["warnings"], json!([]));
                    records.insert(
                        format!("test_absolute_dates_forward_and_prove_audited_scope[bounds{index}-{verb}-{path}-{format}]"),
                        json!({"status":status,"method":method.as_str(),"path":path,"params":params,
                            "engine_call_delta":1,"forwarded":forwarded,"proof":proof}),
                    );
                }
            }
        }
    }
}

async fn ordinary_controls(
    fixture: &Fixture,
    client: &Client,
    records: &mut serde_json::Map<String, Value>,
) {
    let query = [("q", "test"), ("format", "html")];
    let (status, media_type, body) = fixture
        .request_with_media(client, &Method::GET, "/search", &query)
        .await;
    assert_eq!(status, 200);
    assert!(media_type.contains("text/html"));
    assert!(body.contains("Search results for test"));
    records.insert(
        "TestSearchEndpoint::test_supported_formats[html-text/html-Search results for test]".into(),
        json!({"status":status,"media_type":media_type,"params":query,"body":body}),
    );
    let params = [
        ("q", "test"),
        ("language", "fr"),
        ("pageno", "2"),
        ("safesearch", "1"),
        ("time_range", "month"),
        ("categories", "news,tech"),
    ];
    let before = fixture.calls();
    let (status, media_type, _) = fixture
        .request_with_media(client, &Method::GET, "/search", &params)
        .await;
    assert_eq!(status, 200);
    assert!(media_type.contains("text/html"));
    let after = fixture.calls();
    assert_eq!(after.len(), before.len() + 1);
    let forwarded = after.last().unwrap();
    assert_eq!(forwarded["query"], "test");
    assert_eq!(forwarded["language"], "fr");
    assert_eq!(forwarded["pageno"], 2);
    assert_eq!(forwarded["safesearch"], 1);
    assert_eq!(forwarded["time_range"], "month");
    assert_eq!(forwarded["categories"], json!(["news", "tech"]));
    records.insert("TestSearchEndpoint::test_query_params_preserved".into(),
        json!({"status":status,"media_type":media_type,"params":params,"forwarded":forwarded,"engine_call_delta":1}));
    let (status, media_type, body) = fixture
        .request_with_media(
            client,
            &Method::GET,
            "/search",
            &[("q", "test"), ("format", "yaml")],
        )
        .await;
    assert_eq!(status, 200);
    assert!(media_type.starts_with("text/vnd.yaml+markdown"));
    assert!(body.contains("test"));
    assert!(body.contains("## Results Summary"));
    records.insert(
        "TestSearchEndpoint::test_yaml_format".into(),
        json!({"status":status,"media_type":media_type,"body":body}),
    );
    let (status, body) = fixture
        .request(
            client,
            &Method::GET,
            "/search",
            &[("q", "test"), ("format", "json")],
        )
        .await;
    assert_eq!(status, 200);
    let data: Value = serde_json::from_str(&body).unwrap();
    let meta = &data["meta"];
    assert!(meta["response_time_ms"].is_number());
    assert!(meta["cached"].is_boolean());
    assert!(meta["query_id"].as_str().unwrap().starts_with("ssx-"));
    assert!(meta["engine_status"].is_object());
    records.insert(
        "TestSearchEndpoint::test_meta_fields".into(),
        json!({"status":status,"meta":meta}),
    );
    let (status, body) = fixture
        .request(
            client,
            &Method::GET,
            "/search",
            &[("q", "test"), ("format", "json"), ("engines", "contract")],
        )
        .await;
    assert_eq!(status, 200);
    let data: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(data["number_of_results"], 3);
    records.insert(
        "TestSearchEndpoint::test_engines_filter".into(),
        json!({"status":status,"results":data["number_of_results"],"selected":"contract"}),
    );
    let before = fixture.calls();
    let (status, media_type, _) = fixture
        .request_with_media(
            client,
            &Method::GET,
            "/search",
            &[("q", "test"), ("engines", "nonexistent")],
        )
        .await;
    assert_eq!(status, 503);
    assert!(media_type.starts_with("text/html"));
    assert_eq!(fixture.calls(), before);
    records.insert(
        "TestSearchEndpoint::test_nonexistent_engine_filter".into(),
        json!({"status":status,"media_type":media_type,"engine_call_delta":0}),
    );
    let invalid = rejection(
        fixture,
        client,
        &Method::GET,
        "/search",
        &[("q", "test"), ("format", "json"), ("pageno", "not-an-int")],
        ("invalid_filter", None),
    )
    .await;
    records.insert(
        "TestSearchEndpoint::test_invalid_search_parameters_return_400[params2]".into(),
        invalid,
    );
}

const OUTCOMES: [&str; 3] = ["success", "failure", "rejected"];
const SERIES: [&str; 2] = [
    "slopsearx_http_search_completed_total",
    "slopsearx_http_search_duration_seconds_count",
];

async fn metric_counts(fixture: &Fixture, client: &Client) -> [[u64; 3]; 2] {
    let (status, text) = fixture.request(client, &Method::GET, "/metrics", &[]).await;
    assert_eq!(status, 200);
    SERIES.map(|series| {
        OUTCOMES.map(|outcome| {
            let prefix = format!("{series}{{outcome=\"{outcome}\"}} ");
            let mut values = text.lines().filter_map(|line| line.strip_prefix(&prefix));
            let count = values
                .next()
                .map(|v| v.parse::<u64>().unwrap())
                .unwrap_or(0);
            assert!(values.next().is_none(), "duplicate metric series: {prefix}");
            count
        })
    })
}

async fn metric_case(
    fixture: &Fixture,
    client: &Client,
    params: &[(&str, &str)],
    expected_status: u16,
    outcome: usize,
) -> Value {
    let before = metric_counts(fixture, client).await;
    let (status, _) = fixture
        .request(client, &Method::GET, "/search", params)
        .await;
    assert_eq!(status, expected_status);
    let after = metric_counts(fixture, client).await;
    let mut expected = before;
    for series in &mut expected {
        series[outcome] += 1;
    }
    assert_eq!(
        after, expected,
        "wrong counter or histogram delta for {params:?}"
    );
    json!({"status":status,"params":params,"outcome":OUTCOMES[outcome],"before":before,"after":after})
}

#[tokio::test]
#[ignore = "O05 requires an explicitly guarded no-Python run"]
async fn reviewed_http_cases_run_in_native_processes() {
    loopback::verify_current_isolation().unwrap();
    let binary = PathBuf::from(std::env::var_os("T02_NATIVE_SERVER_BINARY").unwrap());
    assert!(binary.is_absolute() && binary.is_file());
    let sha256 = executable_sha256(&binary);
    let base = PathBuf::from(std::env::var_os("SLOPSEARX_TEST_TEMP_ROOT").unwrap());
    let directory = base.join(format!("o05-http-{}", std::process::id()));
    fs::create_dir(&directory).unwrap();
    let client = Client::builder()
        .no_proxy()
        .timeout(TIMEOUT)
        .build()
        .unwrap();
    let mut records = serde_json::Map::new();
    let date = Fixture::start(&binary, &directory, "date-proof");
    dates(&date, &client, &mut records).await;
    let params = [
        ("q", "timeout"),
        ("format", "json"),
        ("engines", "openalex"),
        ("date_from", "2024-02-29"),
    ];
    let before = date.calls().len();
    let (status, raw) = date
        .request(&client, &Method::GET, "/search", &params)
        .await;
    assert_eq!(status, 503);
    let body: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(
        body["meta"]["engine_status"]["openalex"]["status"],
        "timeout"
    );
    assert_eq!(date.calls().len(), before + 1);
    records.insert("test_absolute_dates_upstream_failure_is_not_zero_matches".into(),
        json!({"status":status,"params":params,"status_openalex":body["meta"]["engine_status"]["openalex"]["status"],"engine_call_delta":1}));
    let date_process = date.stop().await;
    let ordinary = Fixture::start(&binary, &directory, "mock3");
    ordinary_controls(&ordinary, &client, &mut records).await;
    let ordinary_process = ordinary.stop().await;
    let default = Fixture::start(&binary, &directory, "contract");
    let safe = rejection(
        &default,
        &client,
        &Method::GET,
        "/search",
        &[
            ("q", "safe policy"),
            ("format", "json"),
            ("safesearch", "2"),
        ],
        ("invalid_filter", Some("safesearch")),
    )
    .await;
    assert_ne!(safe["body"]["message"], "Invalid value for 'safesearch'.");
    records.insert(
        "TestSearchEndpoint::test_strict_safesearch_is_rejected_before_dispatch".into(),
        safe,
    );
    for (name, path, query) in [
        ("TestSearchEndpoint::test_missing_query", "/search", None),
        ("TestSearchEndpoint::test_empty_query", "/search", Some("")),
        (
            "TestSearchEndpoint::test_whitespace_only_query",
            "/search",
            Some("   "),
        ),
        (
            "TestSearchEndpoint::test_root_machine_format_without_query_keeps_error_contract",
            "/",
            None,
        ),
    ] {
        let mut params = vec![("format", "json")];
        params.extend(query.map(|value| ("q", value)));
        let receipt = rejection(
            &default,
            &client,
            &Method::GET,
            path,
            &params,
            ("query_required", None),
        )
        .await;
        records.insert(name.into(), receipt);
    }
    for format in ["json", "yaml"] {
        let params = [
            ("q", "deadline"),
            ("format", format),
            ("interactive_timeout_ms", "10"),
        ];
        let (status, text) = default
            .request(&client, &Method::GET, "/search", &params)
            .await;
        assert_eq!(status, 503);
        let data: Value = if format == "json" {
            serde_json::from_str(&text).unwrap()
        } else {
            serde_saphyr::from_str(text.split_once("---\n").unwrap().0).unwrap()
        };
        assert_eq!(data["meta"]["deadline_exceeded"], true);
        let (invalid_status, _) = default
            .request(
                &client,
                &Method::GET,
                "/search",
                &[("q", "deadline"), ("interactive_timeout_ms", "0")],
            )
            .await;
        assert_eq!(invalid_status, 400);
        records.insert(format!("TestSearchEndpoint::test_interactive_deadline[{format}]"),
            json!({"status":status,"format":format,"deadline_exceeded":true,"invalid_zero_deadline_status":invalid_status}));
    }
    let before = metric_counts(&default, &client).await;
    for path in ["/", "/health"] {
        assert_eq!(
            default.request(&client, &Method::GET, path, &[]).await.0,
            200
        );
        assert_eq!(metric_counts(&default, &client).await, before);
    }
    records.insert(
        "test_landing_and_health_do_not_count_as_completed_searches".into(),
        json!({"paths":["/","/health"],"status":200,"before":before,"after":before}),
    );
    type MetricCase = (&'static [(&'static str, &'static str)], u16, usize);
    let metrics: [MetricCase; 6] = [
        (&[("q", "ok"), ("format", "json")], 200, 0),
        (&[("q", "error"), ("format", "json")], 503, 1),
        (&[("q", "timeout"), ("format", "json")], 503, 1),
        (
            &[("q", "ok"), ("format", "json"), ("pageno", "bad")],
            400,
            2,
        ),
        (&[("q", "ok"), ("format", "unknown")], 400, 2),
        (&[("format", "json")], 400, 2),
    ];
    for (index, (params, status, outcome)) in metrics.into_iter().enumerate() {
        let receipt = metric_case(&default, &client, params, status, outcome).await;
        records.insert(
            format!(
                "test_completed_search_metrics_cover_early_returns[params{index}-{status}-{}]",
                OUTCOMES[outcome]
            ),
            receipt,
        );
    }
    records.insert(
        "test_completed_search_outcome_classification[200-success]".into(),
        metric_case(
            &default,
            &client,
            &[("q", "ok"), ("format", "json")],
            200,
            0,
        )
        .await,
    );
    let default_process = default.stop().await;
    let denied = Fixture::start(&binary, &directory, "denied");
    records.insert(
        "test_completed_search_outcome_classification[429-failure]".into(),
        metric_case(
            &denied,
            &client,
            &[("q", "limited"), ("format", "json")],
            429,
            1,
        )
        .await,
    );
    assert!(denied.calls().is_empty());
    let denied_process = denied.stop().await;
    let restricted = Fixture::start(&binary, &directory, "restricted");
    records.insert(
        "test_completed_search_outcome_classification[403-rejected]".into(),
        metric_case(
            &restricted,
            &client,
            &[
                ("q", "restricted"),
                ("format", "json"),
                ("engines", "contract"),
            ],
            403,
            2,
        )
        .await,
    );
    assert!(restricted.calls().is_empty());
    let restricted_process = restricted.stop().await;
    assert_eq!(sha256, executable_sha256(&binary));
    println!(
        "O05_HTTP {}",
        json!({
            "binary_sha256":sha256,"metric_series":SERIES,"metric_outcomes":OUTCOMES,
            "processes":[date_process, ordinary_process, default_process, denied_process, restricted_process],
            "records":records
        })
    );
}
