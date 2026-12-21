//! Exercise the native replay executable and all four pinned engine adapters.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::PathBuf,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let root = std::env::var_os("SLOPSEARX_TEST_TEMP_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = root.join(format!("ssx-replay-{}-{unique}", std::process::id()));
        fs::create_dir(&directory).unwrap();
        Self(directory)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn sha256(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn scenario(id: &str, engine: &str, url: &str, content_type: &str, body: &[u8]) -> Value {
    http_scenario(id, engine, url, content_type, 200, body)
}

fn http_scenario(
    id: &str,
    engine: &str,
    url: &str,
    content_type: &str,
    status: u16,
    body: &[u8],
) -> Value {
    json!({
        "engine": engine,
        "scenario_id": id,
        "request": {"method": "GET", "url": url},
        "outcome": {
            "kind": "http",
            "status_code": status,
            "headers": {"content-type": content_type},
            "body_base64": STANDARD.encode(body),
            "body_sha256": sha256(body),
        },
    })
}

fn dispatch(engine: &str, query: &str, base_url: &str, max_results: u8) -> Value {
    json!({
        "engine": engine,
        "query": query,
        "base_url": base_url,
        "max_results": max_results,
    })
}

#[test]
fn native_replay_command_uses_pinned_responses_and_reports_each_dispatch() {
    let rows = [
        scenario(
            "github",
            "github",
            "https://replay.example/github/search/repositories?q=synthetic+topic&per_page=2&page=1",
            "application/json",
            br#"{"total_count":1,"items":[{"full_name":"sample/project","html_url":"https://github.com/sample/project","description":"Synthetic repository fixture","stargazers_count":7}]}"#,
        ),
        scenario(
            "arxiv",
            "arxiv",
            "https://replay.example/arxiv/api/query?search_query=all%3A%22synthetic+topic%22&start=0&max_results=2&sortBy=relevance&sortOrder=descending",
            "application/atom+xml",
            br#"<feed xmlns="http://www.w3.org/2005/Atom">
              <entry><id>https://arxiv.org/abs/2601.12345</id>
              <title>Synthetic paper</title><summary>Fixture abstract.</summary>
              <published>2026-01-01T00:00:00Z</published></entry></feed>"#,
        ),
        scenario(
            "openalex",
            "openalex",
            "https://replay.example/openalex/works?search=synthetic%20topic&per_page=2",
            "application/json",
            br#"{"results":[{"id":"https://openalex.org/W123","doi":null,"title":"Synthetic work","relevance_score":1.2,"publication_date":"2025-01-01","abstract_inverted_index":{"Replay":[0],"fixture.":[1]}}]}"#,
        ),
        scenario(
            "wikipedia-first",
            "wikipedia",
            "https://replay.example/wikipedia/api.php?action=opensearch&search=synthetic+topic&limit=2&format=json&origin=*",
            "application/json",
            br#"["synthetic topic",["Synthetic topic"],["Fixture snippet"],["https://en.wikipedia.org/wiki/Synthetic_topic"]]"#,
        ),
        scenario(
            "wikipedia-second",
            "wikipedia",
            "https://replay.example/wikipedia/api.php?action=query&titles=Synthetic+topic&prop=extracts%7Cpageimages%7Cpageprops&exintro=1&explaintext=1&pithumbsize=300&format=json&origin=*",
            "application/json",
            br#"{"query":{"pages":{"123":{"pageid":123,"title":"Synthetic topic","extract":"Fixture article extract."}}}}"#,
        ),
    ];
    let bundle = serde_json::to_vec(&json!({
        "schema": "slopsearx-coverage-engine-replay/1",
        "mode": "synthetic-scenario",
        "scenarios": rows,
    }))
    .unwrap();
    let plan = json!({
        "schema": "slopsearx-coverage-replay-plan/1",
        "plan_id": "offline-four-engines",
        "dispatches": [
            dispatch("github", "synthetic topic", "https://replay.example/github", 2),
            dispatch("arxiv", "synthetic topic", "https://replay.example/arxiv/api/query", 2),
            dispatch("openalex", "synthetic topic", "https://replay.example/openalex", 2),
            dispatch("wikipedia", "synthetic topic", "https://replay.example/wikipedia/api.php", 2),
        ],
    });
    let directory = Scratch::new();
    let bundle_path = directory.0.join("bundle.json");
    let plan_path = directory.0.join("plan.json");
    fs::write(&bundle_path, &bundle).unwrap();
    fs::write(&plan_path, serde_json::to_vec(&plan).unwrap()).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
        .arg(&bundle_path)
        .arg(sha256(&bundle))
        .arg(&plan_path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr={} stdout={}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    let receipt_path = directory.0.join("native-result.json");
    let plan_pin = sha256(&fs::read(&plan_path).unwrap());
    let named = |pin: &str, destination: &std::path::Path| {
        Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
            .args(["replay", "--output"])
            .arg(destination)
            .arg("--plan")
            .arg(&plan_path)
            .arg("--input")
            .arg(&bundle_path)
            .args(["--plan-sha256", pin, "--input-sha256", &sha256(&bundle)])
            .output()
            .unwrap()
    };
    let bad_pin = named(&"0".repeat(64), &receipt_path);
    assert!(!bad_pin.status.success());
    assert!(String::from_utf8_lossy(&bad_pin.stderr).contains("plan-hash-mismatch"));
    assert!(!receipt_path.exists());

    let named_result = named(&plan_pin, &receipt_path);
    assert!(named_result.status.success(), "{:?}", named_result.stderr);
    assert!(named_result.stdout.is_empty());
    assert_eq!(fs::read(&receipt_path).unwrap(), output.stdout);
    let duplicate = named(&plan_pin, &receipt_path);
    assert!(!duplicate.status.success());
    assert!(String::from_utf8_lossy(&duplicate.stderr).contains("replay output already exists"));
    assert_eq!(fs::read(&receipt_path).unwrap(), output.stdout);
    let shared_output = directory.0.join("raced-result.json");
    let (first, second) = std::thread::scope(|scope| {
        let first = scope.spawn(|| named(&plan_pin, &shared_output));
        let second = named(&plan_pin, &shared_output);
        (first.join().unwrap(), second)
    });
    assert_ne!(first.status.success(), second.status.success());
    assert_eq!(fs::read(&shared_output).unwrap(), output.stdout);
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["plan_id"], "offline-four-engines");
    assert_eq!(result["complete"], true);
    assert_eq!(result["provider_requests"], 0);
    assert_eq!(result["replay"]["mode"], "synthetic-scenario");
    assert_eq!(result["replay"]["quality_credit"], false);
    assert_eq!(result["replay"]["denied_requests"], 0);
    assert_eq!(result["replay"]["unused_scenario_ids"], json!([]));
    assert_eq!(
        result["replay"]["consumed_scenario_ids"],
        json!([
            "github",
            "arxiv",
            "openalex",
            "wikipedia-first",
            "wikipedia-second"
        ])
    );
    let outcomes = result["outcomes"].as_array().unwrap();
    assert_eq!(outcomes.len(), 4);
    for (outcome, (engine, title, count)) in outcomes.iter().zip([
        ("github", "sample/project", 1),
        ("arxiv", "Synthetic paper", 1),
        ("openalex", "Synthetic work", 1),
        ("wikipedia", "Synthetic topic", 1),
    ]) {
        assert_eq!(outcome["engine"], engine);
        assert_eq!(outcome["status"], "ok");
        assert_eq!(outcome["results"].as_array().unwrap().len(), count);
        assert_eq!(outcome["results"][0]["title"], title);
    }
    let refused = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
        .arg(&bundle_path)
        .arg("0".repeat(64))
        .arg(&plan_path)
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert!(refused.stdout.is_empty());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("bundle-hash-mismatch"));
}

#[test]
fn native_replay_preserves_classified_failures_and_denies_unmatched_requests() {
    let github = "https://replay.example/github";
    let arxiv = "https://replay.example/arxiv/api/query";
    let openalex = "https://replay.example/openalex";
    let wikipedia = "https://replay.example/wikipedia/api.php";
    let github_url = format!("{github}/search/repositories?q=test&per_page=2&page=1");
    let arxiv_url = format!(
        "{arxiv}?search_query=all%3Atest&start=0&max_results=2&sortBy=relevance&sortOrder=descending"
    );
    let openalex_url = format!("{openalex}/works?search=test&per_page=2");
    let wikipedia_url =
        format!("{wikipedia}?action=opensearch&search=test&limit=2&format=json&origin=%2A");
    let fault = |id, engine, url, kind| {
        json!({
            "scenario_id": id,
            "engine": engine,
            "request": {"method": "GET", "url": url},
            "outcome": {"kind": kind},
        })
    };
    let bundle = serde_json::to_vec(&json!({
        "schema": "slopsearx-coverage-engine-replay/1",
        "mode": "synthetic-scenario",
        "scenarios": [
            http_scenario("blocked", "github", &github_url, "application/json", 403, b"forbidden"),
            http_scenario("limited", "arxiv", &arxiv_url, "application/atom+xml", 429, b"rate limited"),
            fault("timeout", "openalex", &openalex_url, "timeout"),
            fault("incomplete", "wikipedia", &wikipedia_url, "incomplete"),
            scenario("malformed", "github", &github_url, "application/json", b"{malformed"),
        ],
    }))
    .unwrap();
    let directory = Scratch::new();
    let bundle_path = directory.0.join("bundle.json");
    let plan_path = directory.0.join("plan.json");
    fs::write(&bundle_path, &bundle).unwrap();
    let run = |dispatches: Vec<Value>| {
        let plan = json!({
            "schema": "slopsearx-coverage-replay-plan/1",
            "plan_id": "offline-failure-classification",
            "dispatches": dispatches,
        });
        fs::write(&plan_path, serde_json::to_vec(&plan).unwrap()).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
            .arg(&bundle_path)
            .arg(sha256(&bundle))
            .arg(&plan_path)
            .output()
            .unwrap();
        let receipt: Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|error| panic!("{error}: {}", String::from_utf8_lossy(&output.stderr)));
        assert_eq!(receipt["provider_requests"], 0);
        assert_eq!(receipt["replay"]["quality_credit"], false);
        (output.status, receipt)
    };

    // A replay can finish successfully even when every captured adapter response is a failure.
    let (exit, receipt) = run(vec![
        dispatch("github", "test", github, 2),
        dispatch("arxiv", "test", arxiv, 2),
        dispatch("openalex", "test", openalex, 2),
        dispatch("wikipedia", "test", wikipedia, 2),
        dispatch("github", "test", github, 2),
    ]);
    let ids = json!(["blocked", "limited", "timeout", "incomplete", "malformed"]);
    assert!(exit.success(), "{receipt}");
    assert_eq!(receipt["complete"], true);
    assert_eq!(receipt["terminal"], "finished");
    assert_eq!(receipt["replay"]["consumed_scenario_ids"], ids);
    assert_eq!(receipt["replay"]["unused_scenario_ids"], json!([]));
    assert_eq!(receipt["replay"]["denied_requests"], 0);
    let outcomes = receipt["outcomes"].as_array().unwrap();
    let expected = [
        ("github", "blocked"),
        ("arxiv", "rate_limited"),
        ("openalex", "timeout"),
        ("wikipedia", "error"),
        ("github", "error"),
    ];
    assert_eq!(outcomes.len(), expected.len());
    for (outcome, (engine, status)) in outcomes.iter().zip(expected) {
        assert_eq!(outcome["engine"], engine);
        assert_eq!(outcome["status"], status);
        assert_eq!(outcome["results"], json!([]));
    }

    let (exit, receipt) = run(vec![dispatch("github", "unrecorded", github, 2)]);
    assert!(!exit.success(), "{receipt}");
    assert_eq!(receipt["complete"], false);
    assert_eq!(receipt["replay"]["consumed_scenario_ids"], json!([]));
    assert_eq!(receipt["replay"]["unused_scenario_ids"], ids);
    assert_eq!(receipt["replay"]["denied_requests"], 1);
    assert_eq!(receipt["outcomes"].as_array().unwrap().len(), 1);
    assert_eq!(receipt["outcomes"][0]["status"], "error");

    let denied_path = directory.0.join("denied-result.json");
    let named = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
        .args(["replay", "--plan"])
        .arg(&plan_path)
        .args(["--plan-sha256", &sha256(&fs::read(&plan_path).unwrap())])
        .arg("--input")
        .arg(&bundle_path)
        .args(["--input-sha256", &sha256(&bundle)])
        .arg("--output")
        .arg(&denied_path)
        .output()
        .unwrap();
    assert!(!named.status.success());
    assert!(named.stdout.is_empty());
    assert!(String::from_utf8_lossy(&named.stderr).contains("coverage replay incomplete"));
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(denied_path).unwrap()).unwrap(),
        receipt
    );

    let only_scenario = serde_json::to_vec(&json!({
        "schema": "slopsearx-coverage-engine-replay/1",
        "mode": "synthetic-scenario",
        "scenarios": [scenario("different-host", "github", "https://replay.example/other", "application/json", b"{}")],
    }))
    .unwrap();
    fs::write(&bundle_path, &only_scenario).unwrap();
    fs::write(
        &plan_path,
        serde_json::to_vec(&json!({
            "schema": "slopsearx-coverage-replay-plan/1",
            "plan_id": "offline-host-mismatch",
            "dispatches": [dispatch("github", "test", "https://unmatched.invalid", 2)]
        }))
        .unwrap(),
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
        .arg(&bundle_path)
        .arg(sha256(&only_scenario))
        .arg(&plan_path)
        .output()
        .unwrap();
    assert!(!output.status.success());
    let refused: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(refused["outcomes"][0]["status"], "error");
    assert_eq!(refused["provider_requests"], 0);
    assert_eq!(refused["replay"]["consumed_scenario_ids"], json!([]));
    assert_eq!(
        refused["replay"]["unused_scenario_ids"],
        json!(["different-host"])
    );
    assert_eq!(refused["replay"]["denied_requests"], 1);
}
