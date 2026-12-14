//! Run the shipped CLI against the registered confirmation schedule.
#[path = "coverage_acquisition_schedule/collection.rs"]
mod collection;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use ssx_json::{JsonProfile, canonical_json_text};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::{SystemTime, UNIX_EPOCH},
};

const MANIFEST: &[u8] = include_bytes!(
    "../../../docs/experiments/evidence/coverage-first-study/registered-2026-10-12-acquisition-v2/confirmation/acquisition-manifest-v2-preview.json"
);
const PLAN: &[u8] = include_bytes!(
    "../../../docs/experiments/evidence/coverage-first-study/registered-2026-10-12-acquisition-v2/confirmation/acquisition-plan.json"
);
const MANIFEST_SHA: &str = "4e71c31cda6c2a8cbb163fe6a95a043e29e7eb6acb2bc5f48b232c0a7a701984";
const PLAN_SHA: &str = "f0e22fa2896d4a2d579f5bd4da9ed4e65a3b5f9b690b0e1beae6a776e2035a05";

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let root = std::env::var_os("SLOPSEARX_TEST_TEMP_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let seq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = root.join(format!(
            "ssx-acquisition-schedule-{}-{seq}",
            std::process::id()
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn run(&self, manifest: &[u8], digest: &str, plan: &[u8]) -> Output {
        let manifest_path = self.0.join("manifest.json");
        let plan_path = self.0.join("acquisition-plan.json");
        fs::write(&manifest_path, manifest).unwrap();
        fs::write(&plan_path, plan).unwrap();
        Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
            .arg("prepare-acquisition")
            .arg(manifest_path)
            .arg(digest)
            .arg(plan_path)
            .output()
            .unwrap()
    }

    fn replay(&self, operation: &str, scenarios: &[Value]) -> Output {
        let manifest_path = self.0.join("manifest.json");
        let plan_path = self.0.join("acquisition-plan.json");
        let bundle_path = self.0.join("bundle.json");
        let bundle = replay_bundle(scenarios);
        fs::write(&manifest_path, MANIFEST).unwrap();
        fs::write(&plan_path, PLAN).unwrap();
        fs::write(&bundle_path, &bundle).unwrap();
        Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
            .arg("replay-acquisition-operation")
            .arg(manifest_path)
            .arg(MANIFEST_SHA)
            .arg(plan_path)
            .arg(operation)
            .arg(bundle_path)
            .arg(digest(&bundle))
            .output()
            .unwrap()
    }

    fn bundle_pin(&self, scenarios: &[Value]) -> String {
        let bundle = replay_bundle(scenarios);
        let pin = digest(&bundle);
        fs::write(self.0.join(format!("{pin}.json")), bundle).unwrap();
        pin
    }

    fn compile_w0_request(
        &self,
        snapshots: &Path,
        pin: &str,
        operation: &str,
        variant: &str,
    ) -> Output {
        Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
            .arg("compile-w0-request")
            .arg(snapshots)
            .arg(pin)
            .arg(operation)
            .arg(variant)
            .output()
            .unwrap()
    }

    fn compile_coverage_request(&self, snapshots: &Path, pin: &str, operation: &str) -> Output {
        Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
            .arg("compile-coverage-request")
            .arg(snapshots)
            .arg(pin)
            .arg(operation)
            .output()
            .unwrap()
    }

    fn selector_inputs(&self, snapshots: &Path, pin: &str) -> Output {
        Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
            .arg("prepare-selector-inputs")
            .arg(snapshots)
            .arg(pin)
            .output()
            .unwrap()
    }

    fn replay_intent_manifest(
        &self,
        manifest: &[u8],
        stage_uuid: &str,
        source_revision: &str,
        archive: &Path,
        expected_ids: &str,
        result_pin: Option<&str>,
    ) -> Output {
        let path = self.0.join("intent-replay-manifest.json");
        fs::write(&path, manifest).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"));
        command
            .arg("replay-intent-ranking")
            .arg(&path)
            .arg(digest(manifest))
            .arg(stage_uuid)
            .arg(source_revision)
            .arg(archive)
            .arg(expected_ids);
        if let Some(pin) = result_pin {
            command.args(["--result-sha256", pin]);
        }
        command.output().unwrap()
    }

    fn replay_stage(&self, index: &Value, pin: Option<&str>, snapshots: Option<&Path>) -> Output {
        self.replay_stage_command(index, pin, snapshots)
            .output()
            .unwrap()
    }

    fn replay_stage_command(
        &self,
        index: &Value,
        pin: Option<&str>,
        snapshots: Option<&Path>,
    ) -> Command {
        let manifest_path = self.0.join("manifest.json");
        let plan_path = self.0.join("acquisition-plan.json");
        let index_path = self.0.join("index.json");
        let index = serde_json::to_vec(index).unwrap();
        fs::write(&manifest_path, MANIFEST).unwrap();
        fs::write(&plan_path, PLAN).unwrap();
        fs::write(&index_path, &index).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"));
        command
            .arg("replay-acquisition-stage")
            .arg(manifest_path)
            .arg(MANIFEST_SHA)
            .arg(plan_path)
            .arg(index_path)
            .arg(pin.map_or_else(|| digest(&index), str::to_owned));
        if let Some(directory) = snapshots {
            command.arg("--snapshots").arg(directory);
        }
        command
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn digest(value: &[u8]) -> String {
    Sha256::digest(value)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn replay_bundle(scenarios: &[Value]) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "schema": "slopsearx-coverage-engine-replay/1",
        "mode": "synthetic-scenario",
        "scenarios": scenarios,
    }))
    .unwrap()
}

fn canonical(value: &Value) -> Vec<u8> {
    let mut bytes = canonical_json_text(&value.to_string(), JsonProfile::Utf8Compact).unwrap();
    bytes.push(b'\n');
    bytes
}

fn accepted(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn assert_replay_rejected(output: Output, expected_error: &str) {
    assert!(!output.status.success(), "unexpected replay success");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(expected_error),
        "expected {expected_error:?}, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn denied(output: Output, reason: &str) {
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(reason),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn native_acquisition_schedule_preserves_all_registered_operations_and_budgets() {
    assert_eq!(digest(MANIFEST), MANIFEST_SHA);
    assert_eq!(digest(PLAN), PLAN_SHA);
    let scratch = Scratch::new();
    let output = accepted(scratch.run(MANIFEST, MANIFEST_SHA, PLAN));
    let operations = output["operations"].as_array().unwrap();
    assert_eq!(output["stage"], "confirmation");
    assert_eq!(output["manifest_sha256"], MANIFEST_SHA);
    assert_eq!(output["acquisition_plan_sha256"], PLAN_SHA);
    assert_eq!(
        output["execution_profile"],
        "coverage-acquisition-profile/2"
    );
    assert_eq!(output["request_timeout_seconds"], 30);
    assert_eq!(output["logical_query_timeout_seconds"], 30);
    assert_eq!(output["continue_after_ordinary_failure"], true);
    assert_eq!(output["planned_requests"], 34);
    assert_eq!(output["reserved_worst_case_requests"], 40);
    assert_eq!(output["provider_requests"], 0);
    assert_eq!(output["fresh_execution_authorized"], false);
    let actual_ids: Vec<_> = operations
        .iter()
        .map(|row| row["operation_id"].as_str().unwrap())
        .collect();
    assert_eq!(
        actual_ids,
        [
            "C-R01", "C-R02", "C-R03", "C-R04", "C-R05", "C-R06", "C-R07", "C-R08", "C-N01",
            "C-N02", "C-N03", "C-N04", "C-N05",
        ]
    );
    assert_eq!(operations[3]["engines"], json!(["github", "arxiv"]));
    assert_eq!(
        operations[4]["engines"],
        json!(["arxiv", "openalex", "github", "wikipedia"])
    );
    assert_eq!(operations[8]["engines"], json!(["github"]));
    assert!(operations[8]["target_url"].is_string());
    assert!(operations[0]["target_url"].is_null());
    let source: Value = serde_json::from_slice(PLAN).unwrap();
    for (operation, registered) in operations.iter().zip(source["tasks"].as_array().unwrap()) {
        assert_eq!(operation["engine_calls"], registered["engine_calls"]);
    }

    let mut v1: Value = serde_json::from_slice(MANIFEST).unwrap();
    v1.as_object_mut().unwrap().remove("execution_profile");
    v1["schema"] = json!("coverage-live-acquisition-manifest/1");
    let manifest = canonical(&v1);
    let legacy = accepted(scratch.run(&manifest, &digest(&manifest), PLAN));
    assert_eq!(legacy["request_timeout_seconds"], 10);
    assert_eq!(legacy["logical_query_timeout_seconds"], 10);
    assert_eq!(legacy["continue_after_ordinary_failure"], false);
    assert_eq!(legacy["operations"], output["operations"]);
}

#[test]
fn native_acquisition_schedule_rejects_scope_digest_order_and_budget_drift() {
    let scratch = Scratch::new();
    denied(
        scratch.run(MANIFEST, &"0".repeat(64), PLAN),
        "manifest digest mismatch",
    );
    denied(
        scratch.run(MANIFEST, MANIFEST_SHA, b"{}"),
        "plan digest mismatch",
    );
    let mut manifest: Value = serde_json::from_slice(MANIFEST).unwrap();
    manifest["research_cases"][0]["pool_plan"]["engines"] = json!(["github", "github"]);
    let duplicate = canonical(&manifest);
    denied(
        scratch.run(&duplicate, &digest(&duplicate), PLAN),
        "duplicate or unsupported acquisition engine",
    );

    for (key, reason) in [
        ("order", "operation identity or order mismatch"),
        ("scope", "engine call count or scope mismatch"),
        ("cap", "engine call count or scope mismatch"),
    ] {
        let mut plan: Value = serde_json::from_slice(PLAN).unwrap();
        match key {
            "order" => plan["tasks"].as_array_mut().unwrap().swap(0, 1),
            "scope" => plan["tasks"][0]["engine_calls"]["arxiv"] = json!(1),
            _ => plan["tasks"][0]["engine_calls"]["github"] = json!(2),
        }
        let plan = canonical(&plan);
        let mut baseline: Value = serde_json::from_slice(MANIFEST).unwrap();
        baseline["acquisition_plan_sha256"] = json!(digest(&plan));
        let baseline = canonical(&baseline);
        denied(scratch.run(&baseline, &digest(&baseline), &plan), reason);
    }
}

fn successful_scenario(engine: &str, url: &str, body: &Value) -> Value {
    let body = serde_json::to_vec(body).unwrap();
    json!({
        "engine": engine,
        "scenario_id": engine,
        "request": {"method": "GET", "url": url},
        "outcome": {
            "kind": "http",
            "status_code": 200,
            "headers": {"content-type": "application/json"},
            "body_base64": STANDARD.encode(&body),
            "body_sha256": digest(&body),
        },
    })
}

fn github_repository(repository: &str, query: &str) -> Value {
    successful_scenario(
        "github",
        &format!("https://api.github.com/search/repositories?q={query}&per_page=20&page=1"),
        &json!({"total_count": 1, "items": [{
            "full_name": repository,
            "html_url": format!("https://github.com/{repository}"),
            "description": "Synthetic repository fixture",
            "stargazers_count": 7,
        }]}),
    )
}

fn dependency_updates_scenarios() -> [Value; 2] {
    [
        github_repository("sample/project", "dependency+updates"),
        successful_scenario(
            "openalex",
            "https://api.openalex.org/works?search=dependency%20updates&per_page=20",
            &json!({"results": [{
                "id": "https://openalex.org/W123", "doi": null,
                "title": "Synthetic work", "relevance_score": 1.2,
                "publication_date": "2025-01-01",
                "abstract_inverted_index": {"Fixture.": [0]},
            }]}),
        ),
    ]
}

fn registered_forty_plus_pool_scenarios() -> Vec<Value> {
    const OPERATION: &str = "C-R07";
    const QUERY: &str = "infrastructure automation";
    const COUNT: usize = 11;
    let mut scenarios = Vec::new();

    let github_items: Vec<_> = (0..COUNT)
        .map(|index| {
            let repository = format!("fixture/c-r07-github-{index}");
            json!({
                "full_name": repository,
                "html_url": format!("https://github.com/{repository}"),
                "description": format!("Synthetic GitHub source {index} for {OPERATION}"),
                "stargazers_count": 100 - index,
            })
        })
        .collect();
    let github_url = {
        let mut url = url::Url::parse("https://api.github.com/search/repositories").unwrap();
        url.query_pairs_mut()
            .append_pair("q", QUERY)
            .append_pair("per_page", "20")
            .append_pair("page", "1");
        url.to_string()
    };
    scenarios.push(successful_scenario(
        "github",
        &github_url,
        &json!({"total_count": COUNT, "items": github_items}),
    ));

    let openalex_results: Vec<_> = (0..COUNT)
        .map(|index| {
            json!({
                "id": format!("https://openalex.org/W700{index}"),
                "doi": null,
                "title": format!("Synthetic OpenAlex source {index}"),
                "relevance_score": 1.0,
                "publication_date": "2025-01-01",
                "abstract_inverted_index": {"Deterministic": [0], "synthetic": [1], "evidence.": [2]},
            })
        })
        .collect();
    scenarios.push(successful_scenario(
        "openalex",
        "https://api.openalex.org/works?search=infrastructure%20automation&per_page=20",
        &json!({"results": openalex_results}),
    ));

    let arxiv_entries = (0..COUNT)
        .map(|index| {
            let paper = 70_000 + index;
            format!(
                "<entry><id>https://arxiv.org/abs/2301.{paper:05}</id><updated>2025-01-01T00:00:00Z</updated><published>2025-01-01T00:00:00Z</published><title>Synthetic arXiv source {index}</title><summary>Deterministic offline evidence for {OPERATION}.</summary><author><name>Fixture Author</name></author></entry>"
            )
        })
        .collect::<String>();
    let arxiv_body = format!(
        "<feed xmlns=\"http://www.w3.org/2005/Atom\" xmlns:arxiv=\"http://arxiv.org/schemas/atom\">{arxiv_entries}</feed>"
    );
    let arxiv_url = {
        let mut url = url::Url::parse("https://export.arxiv.org/api/query").unwrap();
        url.query_pairs_mut()
            .append_pair(
                "search_query",
                &ssx_infra::adapters::scholarly_wire::arxiv_query(QUERY),
            )
            .append_pair("start", "0")
            .append_pair("max_results", "20")
            .append_pair("sortBy", "relevance")
            .append_pair("sortOrder", "descending");
        url.to_string()
    };
    scenarios.push(replay_http_scenario(
        "arxiv",
        &format!("{OPERATION}-arxiv"),
        arxiv_url,
        arxiv_body.as_bytes(),
        "application/atom+xml",
    ));

    let titles: Vec<_> = (0..COUNT)
        .map(|index| format!("Synthetic_C_R07_{index}"))
        .collect();
    let display_titles: Vec<_> = titles.iter().map(|title| title.replace('_', " ")).collect();
    let opensearch_body = serde_json::to_vec(&json!([
        QUERY,
        display_titles,
        (0..COUNT)
            .map(|_| "Deterministic synthetic encyclopedia evidence")
            .collect::<Vec<_>>(),
        titles
            .iter()
            .map(|title| format!("https://en.wikipedia.org/wiki/{title}"))
            .collect::<Vec<_>>(),
    ]))
    .unwrap();
    let opensearch_url = {
        let mut url = url::Url::parse("https://en.wikipedia.org/w/api.php").unwrap();
        url.query_pairs_mut()
            .append_pair("action", "opensearch")
            .append_pair("search", QUERY)
            .append_pair("limit", "20")
            .append_pair("format", "json")
            .append_pair("origin", "*");
        url.to_string()
    };
    scenarios.push(replay_http_scenario(
        "wikipedia",
        &format!("{OPERATION}-wikipedia-search"),
        opensearch_url,
        &opensearch_body,
        "application/json",
    ));
    let title_list = display_titles.join("|");
    let pages: serde_json::Map<_, _> = titles
        .iter()
        .enumerate()
        .map(|(index, title)| {
            (
                index.to_string(),
                json!({
                    "title": title.replace('_', " "),
                    "extract": format!("Deterministic synthetic encyclopedia evidence for {OPERATION} item {index}."),
                    "pageprops": {},
                }),
            )
        })
        .collect();
    let details_body = serde_json::to_vec(&json!({"query":{"pages":pages}})).unwrap();
    let details_url = {
        let mut url = url::Url::parse("https://en.wikipedia.org/w/api.php").unwrap();
        url.query_pairs_mut()
            .append_pair("action", "query")
            .append_pair("titles", &title_list)
            .append_pair("prop", "extracts|pageimages|pageprops")
            .append_pair("exintro", "1")
            .append_pair("explaintext", "1")
            .append_pair("pithumbsize", "300")
            .append_pair("format", "json")
            .append_pair("origin", "*");
        url.to_string()
    };
    scenarios.push(replay_http_scenario(
        "wikipedia",
        &format!("{OPERATION}-wikipedia-details"),
        details_url,
        &details_body,
        "application/json",
    ));
    scenarios
}

fn replay_http_scenario(
    engine: &str,
    scenario_id: &str,
    url: String,
    body: &[u8],
    content_type: &str,
) -> Value {
    json!({
        "scenario_id": scenario_id,
        "engine": engine,
        "request": {"method":"GET", "url":url},
        "outcome": {
            "kind":"http",
            "status_code":200,
            "headers":{"content-type":content_type},
            "body_base64": STANDARD.encode(body),
            "body_sha256": digest(body),
        },
    })
}

#[test]
fn native_registered_operation_replays_ranked_research_and_navigation() {
    let scratch = Scratch::new();
    let research = accepted(scratch.replay("C-R01", &dependency_updates_scenarios()));
    assert_eq!(research["status"], "complete");
    assert_eq!(research["manifest_sha256"], MANIFEST_SHA);
    assert_eq!(research["acquisition_plan_sha256"], PLAN_SHA);
    assert_eq!(research["provider_requests"], 0);
    assert_eq!(research["fresh_execution_authorized"], false);
    assert_eq!(research["band_valid"], true);
    assert_eq!(research["replay"]["quality_credit"], false);
    assert_eq!(research["replay"]["unused_scenario_ids"], json!([]));
    assert_eq!(
        research["engine_calls"]["github"],
        json!({"maximum": 1, "admitted": 1, "denied": 0})
    );
    assert_eq!(
        research["engine_calls"]["openalex"],
        research["engine_calls"]["github"]
    );
    let response = &research["canonical_response"];
    assert_eq!(
        response["scope"]["selected_engines"],
        json!(["github", "openalex"])
    );
    assert_eq!(
        response["ranking_explanation"],
        "tier_then_cross_engine_presence"
    );
    assert_eq!(response["results"].as_array().unwrap().len(), 2);

    let navigation = accepted(scratch.replay(
        "C-N01",
        &[github_repository("docker/buildx", "docker+buildx")],
    ));
    assert_eq!(navigation["target_found_at_rank1"], true);
    assert_eq!(
        navigation["canonical_response"]["results"][0]["url"],
        "https://github.com/docker/buildx"
    );
}

#[test]
fn native_registered_operation_preserves_inconclusive_replay() {
    let scratch = Scratch::new();
    let output = scratch.replay(
        "C-N01",
        &[github_repository("sample/project", "docker+buildx")],
    );
    assert!(!output.status.success());
    let receipt: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(receipt["status"], "inconclusive");
    assert_eq!(receipt["target_found_at_rank1"], false);
    assert_eq!(
        receipt["failure_reasons"],
        json!(["exact_target_not_rank1"])
    );

    let wrong_request = scratch.replay(
        "C-N01",
        &[github_repository("docker/buildx", "other+query")],
    );
    assert!(!wrong_request.status.success());
    let receipt: Value = serde_json::from_slice(&wrong_request.stdout).unwrap();
    assert_eq!(receipt["status"], "inconclusive");
    assert_eq!(receipt["provider_requests"], 0);
    assert_eq!(receipt["replay"]["denied_requests"], 1);
    assert_eq!(receipt["replay"]["unused_scenario_ids"], json!(["github"]));
    let reasons = receipt["failure_reasons"].as_array().unwrap();
    assert!(reasons.contains(&json!("replay_request_denied")));
    assert!(reasons.contains(&json!("replay_scenario_unused")));
}

fn confirmation_replay_index(scratch: &Scratch) -> Value {
    let manifest: Value = serde_json::from_slice(MANIFEST).unwrap();
    let plan: Value = serde_json::from_slice(PLAN).unwrap();
    let research = scratch.bundle_pin(&dependency_updates_scenarios());
    let unmatched = scratch.bundle_pin(&[github_repository("sample/project", "unused+fixture")]);
    let operations: Vec<_> = plan["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|task| {
            let id = task["task_id"].as_str().unwrap();
            let target = manifest["navigation_targets"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["target_id"] == id);
            let bundle_sha256 = if let Some(target) = target {
                let repository = target["target_url"]
                    .as_str()
                    .unwrap()
                    .strip_prefix("https://github.com/")
                    .unwrap();
                let query = target["search_query"].as_str().unwrap().replace(' ', "+");
                scratch.bundle_pin(&[github_repository(repository, &query)])
            } else if id == "C-R01" {
                research.clone()
            } else {
                unmatched.clone()
            };
            json!({"operation_id": id, "bundle_sha256": bundle_sha256})
        })
        .collect();
    json!({
        "schema": "slopsearx-coverage-acquisition-replay-index/1",
        "stage_uuid": manifest["stage_uuid"],
        "manifest_sha256": MANIFEST_SHA,
        "operations": operations,
    })
}

#[test]
fn native_registered_stage_replays_in_order_after_fixture_failures() {
    let scratch = Scratch::new();
    let index = confirmation_replay_index(&scratch);
    let output = scratch.replay_stage(&index, None, None);
    assert!(!output.status.success());
    let receipt: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(receipt["status"], "inconclusive");
    assert_eq!(receipt["manifest_sha256"], MANIFEST_SHA);
    assert_eq!(receipt["acquisition_plan_sha256"], PLAN_SHA);
    assert_eq!(receipt["provider_requests"], 0);
    assert_eq!(receipt["fresh_execution_authorized"], false);
    assert_eq!(receipt["planned_requests"], 34);
    assert_eq!(receipt["reserved_worst_case_requests"], 40);
    let operations = receipt["operations"].as_array().unwrap();
    assert_eq!(operations.len(), 13);
    assert_eq!(
        receipt["failed_operation_ids"],
        json!([
            "C-R02", "C-R03", "C-R04", "C-R05", "C-R06", "C-R07", "C-R08"
        ])
    );
    for (offset, (operation, binding)) in operations
        .iter()
        .zip(index["operations"].as_array().unwrap())
        .enumerate()
    {
        assert_eq!(operation["operation_id"], binding["operation_id"]);
        assert_eq!(
            operation["replay"]["bundle_sha256"],
            binding["bundle_sha256"]
        );
        assert_eq!(
            operation["scheduled_offset_microseconds"],
            json!(offset * 7_000_001)
        );
        assert_eq!(operation["provider_requests"], 0);
    }
    assert_eq!(operations[0]["band_valid"], true);
    assert_eq!(operations[12]["target_found_at_rank1"], true);
    assert_eq!(operations[12]["status"], "complete");
    let actual: u64 = operations
        .iter()
        .flat_map(|operation| operation["engine_calls"].as_object().unwrap().values())
        .map(|engine| engine["admitted"].as_u64().unwrap())
        .sum();
    assert_eq!(receipt["admitted_replay_requests"], actual);
    assert!((7..=34).contains(&actual));
}

#[test]
fn native_registered_stage_refuses_unverified_index_or_bundle_before_execution() {
    let scratch = Scratch::new();
    let index = confirmation_replay_index(&scratch);
    denied(
        scratch.replay_stage(&index, Some(&"0".repeat(64)), None),
        "acquisition replay index digest mismatch",
    );
    let mut reordered = index.clone();
    reordered["operations"].as_array_mut().unwrap().swap(0, 1);
    denied(
        scratch.replay_stage(&reordered, None, None),
        "acquisition replay index operation order",
    );
    let last = &index["operations"][12];
    let pin = last["bundle_sha256"].as_str().unwrap();
    fs::write(scratch.0.join(format!("{pin}.json")), b"{}").unwrap();
    let snapshots = scratch.0.join("uncreated-snapshots");
    denied(
        scratch.replay_stage(&index, None, Some(&snapshots)),
        "C-N05: bundle-hash-mismatch",
    );
    assert!(!snapshots.exists());
}

#[test]
fn native_stage_skips_an_engine_after_its_observed_rate_limit() {
    let scratch = Scratch::new();
    let mut index = confirmation_replay_index(&scratch);
    let previous = index["operations"][8]["bundle_sha256"].as_str().unwrap();
    let bytes = fs::read(scratch.0.join(format!("{previous}.json"))).unwrap();
    let mut bundle: Value = serde_json::from_slice(&bytes).unwrap();
    bundle["scenarios"][0]["outcome"]["status_code"] = json!(429);
    let scenarios = bundle["scenarios"].as_array().unwrap();
    index["operations"][8]["bundle_sha256"] = json!(scratch.bundle_pin(scenarios));
    index["operations"][9]["bundle_sha256"] = json!(scratch.bundle_pin(&[]));

    let snapshots = scratch.0.join("cooldown-snapshots");
    let output = scratch.replay_stage(&index, None, Some(&snapshots));
    assert!(!output.status.success());
    let stage: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(stage["provider_requests"], 0);
    let origin = &stage["operations"][8];
    let skipped = &stage["operations"][9];
    assert_eq!(origin["operation_id"], "C-N01");
    assert_eq!(origin["engine_calls"]["github"]["admitted"], 1);
    assert_eq!(skipped["operation_id"], "C-N02");
    assert_eq!(skipped["engine_calls"]["github"]["admitted"], 0);
    assert_eq!(skipped["physical_controls"]["github"], json!([]));
    assert_eq!(skipped["replay"]["denied_requests"], 0);
    assert_eq!(skipped["replay"]["unused_scenario_ids"], json!([]));
    assert_eq!(
        skipped["canonical_response"]["engine_outcomes"][0]["status"],
        "rate_limited"
    );
    let cooldown = &skipped["prior_engine_cooldowns"][0];
    assert_eq!(cooldown["engine"], "github");
    assert_eq!(cooldown["operation_id"], "C-N01");
    assert_eq!(cooldown["observed_status"], 429);
    let sequence = cooldown["request_sequence"].as_u64().unwrap();
    let terminal =
        fs::read(snapshots.join(format!("http-attempts/http-{sequence:04}-final.json"))).unwrap();
    let terminal: Value = serde_json::from_slice(&terminal).unwrap();
    assert_eq!(terminal["attempt"]["dispatched"], true);
    assert_eq!(terminal["attempt"]["response_status"], 429);
}

#[test]
fn native_frozen_replay_snapshots_preserve_order_and_bind_every_artifact() {
    let scratch = Scratch::new();
    let index = confirmation_replay_index(&scratch);
    let snapshots = scratch.0.join("snapshots");
    let output = scratch.replay_stage(&index, None, Some(&snapshots));
    assert!(!output.status.success());
    let receipt: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(receipt["status"], "inconclusive");
    assert_eq!(
        fs::read(snapshots.join("acquisition-manifest.json")).unwrap(),
        MANIFEST
    );
    assert_eq!(
        fs::read(snapshots.join("acquisition-plan.json")).unwrap(),
        PLAN
    );
    let index_path = snapshots.join("frozen-replay-pool-index.json");
    let raw = fs::read(&index_path).unwrap();
    assert_eq!(
        receipt["snapshot_index"],
        json!({"file":"frozen-replay-pool-index.json", "sha256":digest(&raw)})
    );
    let frozen: Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(frozen["status"], "inconclusive");
    assert_eq!(frozen["stage_manifest_sha256"], MANIFEST_SHA);
    assert_eq!(frozen["acquisition_plan_sha256"], PLAN_SHA);
    assert_eq!(
        frozen["replay_index_sha256"],
        receipt["replay_index_sha256"]
    );
    assert_eq!(frozen["provider_requests"], 0);
    assert_eq!(frozen["fresh_execution_authorized"], false);
    assert_eq!(frozen["quality_credit"], false);
    assert_eq!(
        frozen["failed_operation_ids"],
        receipt["failed_operation_ids"]
    );
    let archive = &frozen["http_attempt_archive"];
    assert_eq!(archive["directory"], "http-attempts");
    let directory = snapshots.join("http-attempts");
    let attempts = archive["attempts"].as_array().unwrap();
    assert!(!attempts.is_empty());
    assert_eq!(directory.read_dir().unwrap().count(), 2 * attempts.len());
    let mut dispatched = 0;
    for (offset, row) in attempts.iter().enumerate() {
        let seq = offset + 1;
        assert_eq!(row["sequence"], seq);
        let start = fs::read(directory.join(format!("http-{seq:04}-start.json"))).unwrap();
        let terminal = fs::read(directory.join(format!("http-{seq:04}-final.json"))).unwrap();
        assert_eq!(row["start_sha256"], digest(&start));
        assert_eq!(row["final_sha256"], digest(&terminal));
        let start: Value = serde_json::from_slice(&start).unwrap();
        let terminal: Value = serde_json::from_slice(&terminal).unwrap();
        assert_eq!(start["schema"], "slopsearx-coverage-replay-http-start/1");
        assert_eq!(terminal["schema"], "slopsearx-coverage-replay-http-final/1");
        assert_eq!(start["sequence"], seq);
        assert_eq!(terminal["sequence"], seq);
        assert_eq!(terminal["start_sha256"], row["start_sha256"]);
        assert_eq!(start["fresh_execution_authorized"], false);
        assert!(
            frozen["operations"]
                .as_array()
                .unwrap()
                .iter()
                .any(|operation| operation["operation_id"] == start["operation_id"])
        );
        dispatched += usize::from(terminal["attempt"]["dispatched"].as_bool().unwrap());
    }
    assert_eq!(frozen["admitted_replay_requests"], dispatched);
    assert_eq!(receipt["admitted_replay_requests"], dispatched);
    let manifest: Value = serde_json::from_slice(MANIFEST).unwrap();
    let plans = manifest["research_cases"]
        .as_array()
        .unwrap()
        .iter()
        .chain(manifest["navigation_targets"].as_array().unwrap());
    let rows = frozen["operations"].as_array().unwrap();
    let operations = receipt["operations"].as_array().unwrap();
    assert_eq!(rows.len(), 13);
    for ((row, plan), operation) in rows.iter().zip(plans).zip(operations) {
        assert_eq!(row["operation_id"], operation["operation_id"]);
        assert_eq!(row["acquisition_status"], operation["status"]);
        let path = snapshots.join(row["file"].as_str().unwrap());
        let bytes = fs::read(&path).unwrap();
        assert_eq!(row["sha256"], digest(&bytes));
        assert_eq!(row["bytes"], bytes.len());
        let artifact: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(artifact["task_plan"], *plan);
        assert_eq!(artifact["operation"], *operation);
        let count = operation["pool_count"].as_u64().unwrap_or(0);
        let expected: Vec<_> = (0..count).map(|ordinal| format!("c{ordinal}")).collect();
        assert_eq!(artifact["native_order"], json!(expected));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        }
    }
    assert!(!snapshots.join(".frozen-replay-pool-index.pending").exists());
    denied(
        scratch.replay_stage(&index, None, Some(&snapshots)),
        "cannot create fresh frozen replay directory",
    );
    assert_eq!(fs::read(index_path).unwrap(), raw);
}

fn selector_snapshot_fixture(scratch: &Scratch) -> (PathBuf, String) {
    let snapshots = scratch.0.join("selector-snapshots");
    let output = scratch.replay_stage(&confirmation_replay_index(scratch), None, Some(&snapshots));
    assert!(!output.status.success());
    let receipt: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(receipt["status"], "inconclusive");
    let pin = receipt["snapshot_index"]["sha256"].as_str().unwrap();
    (snapshots, pin.to_owned())
}

fn selector_snapshot_fixture_with_large_research_pool(scratch: &Scratch) -> (PathBuf, String) {
    let mut index = confirmation_replay_index(scratch);
    let bundle = scratch.bundle_pin(&registered_forty_plus_pool_scenarios());
    let operation = index["operations"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|row| row["operation_id"] == "C-R07")
        .unwrap();
    operation["bundle_sha256"] = json!(bundle);
    let snapshots = scratch.0.join("selector-snapshots-large");
    let output = scratch.replay_stage(&index, None, Some(&snapshots));
    assert!(!output.status.success());
    let receipt: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(receipt["status"], "inconclusive");
    let pin = receipt["snapshot_index"]["sha256"].as_str().unwrap();
    (snapshots, pin.to_owned())
}

#[test]
fn native_frozen_selector_inputs_verify_membership_and_project_ranked_cards() {
    let scratch = Scratch::new();
    let (snapshots, pin) = selector_snapshot_fixture(&scratch);
    let prepared = accepted(scratch.selector_inputs(&snapshots, &pin));
    assert_eq!(
        prepared["schema"],
        "slopsearx-coverage-frozen-selector-inputs/1"
    );
    assert_eq!(prepared["status"], "inconclusive");
    assert_eq!(prepared["snapshot_index_sha256"], pin);
    assert_eq!(prepared["stage_manifest_sha256"], MANIFEST_SHA);
    assert_eq!(prepared["provider_requests"], 0);
    assert_eq!(prepared["fresh_execution_authorized"], false);
    assert_eq!(prepared["quality_credit"], false);

    let operations = prepared["operations"].as_array().unwrap();
    assert_eq!(operations.len(), 13);
    assert_eq!(operations[0]["operation_id"], "C-R01");
    let research = &operations[0]["selector_input"];
    assert_eq!(research["query"], "dependency updates");
    assert_eq!(research["incumbent_order"], json!(["c0", "c1"]));
    let manifest: Value = serde_json::from_slice(MANIFEST).unwrap();
    let plan = &manifest["research_cases"][0];
    assert_eq!(
        research["purpose"],
        format!(
            "{}\n{}",
            plan["task_question"].as_str().unwrap(),
            plan["purpose"].as_str().unwrap()
        )
    );
    assert_eq!(
        research["facets"][0],
        json!({"id": plan["critical_facets"][0]["facet_id"], "description": plan["critical_facets"][0]["definition"]})
    );
    let path = snapshots.join("operation-01.json");
    let original: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let results = original["operation"]["canonical_response"]["results"]
        .as_array()
        .unwrap();
    let cards = research["candidates"].as_array().unwrap();
    assert_eq!(cards.len(), 2);
    for (index, (card, result)) in cards.iter().zip(results).enumerate() {
        assert_eq!(card["id"], format!("c{index}"));
        assert_eq!(card["title"], result["title"]);
        assert!(card["snippet"].is_string());
    }
    assert_eq!(operations[1]["status"], "inconclusive");
    assert!(operations[1]["selector_input"].is_null());
    assert_eq!(operations[12]["status"], "complete");
    let navigation = &operations[12]["selector_input"];
    assert_eq!(navigation["incumbent_order"], json!(["c0"]));
    assert_eq!(
        navigation["candidates"][0]["url"],
        manifest["navigation_targets"][4]["target_url"]
    );
}

#[test]
fn native_frozen_research_projects_a_valid_pool_after_an_engine_rate_limit() {
    let scratch = Scratch::new();
    let mut index = confirmation_replay_index(&scratch);
    let mut research = dependency_updates_scenarios();
    research[1]["outcome"]["status_code"] = json!(429);
    index["operations"][0]["bundle_sha256"] = json!(scratch.bundle_pin(&research));
    let snapshots = scratch.0.join("partial-pools");
    let output = scratch.replay_stage(&index, None, Some(&snapshots));
    assert!(!output.status.success());
    let receipt: Value = serde_json::from_slice(&output.stdout).unwrap();
    let pin = receipt["snapshot_index"]["sha256"].as_str().unwrap();

    let prepared = accepted(scratch.selector_inputs(&snapshots, pin));
    let operation = &prepared["operations"][0];
    assert_eq!(prepared["status"], "inconclusive");
    assert_eq!(operation["status"], "inconclusive");
    assert_eq!(operation["pool_status"], "complete");
    assert_eq!(
        operation["selector_input"]["incumbent_order"],
        json!(["c0"])
    );
    assert_eq!(
        operation["selector_input"]["candidates"][0]["url"],
        "https://github.com/sample/project"
    );
    let compiled = accepted(scratch.compile_coverage_request(&snapshots, pin, "C-R01"));
    assert_eq!(compiled["operation_id"], "C-R01");
    assert_eq!(compiled["provider_requests"], 0);
    denied(
        scratch.compile_w0_request(&snapshots, pin, "C-R01", "base"),
        "W0 request requires at least two frozen cards",
    );

    let path = snapshots.join("frozen-replay-pool-index.json");
    let original = fs::read(&path).unwrap();
    let mut frozen: Value = serde_json::from_slice(&original).unwrap();
    let availability_path = snapshots.join("engine-availability.json");
    let original_availability = fs::read(&availability_path).unwrap();
    assert_eq!(
        frozen["availability_sha256"],
        digest(&original_availability)
    );
    let mut availability: Value = serde_json::from_slice(&original_availability).unwrap();
    assert_eq!(availability["schema"], "coverage-engine-availability/1");
    assert_eq!(availability["stage_uuid"], receipt["stage_uuid"]);
    assert_eq!(availability["operations"].as_array().unwrap().len(), 13);
    let engines = availability["operations"][0]["engines"].as_array().unwrap();
    assert!(engines.contains(&json!({"engine":"github","status":"ok","result_count":1})));
    assert!(
        engines.contains(&json!({"engine":"openalex","status":"rate_limited","result_count":0}))
    );
    availability["operations"][0]["engines"][0]["result_count"] = json!(42);
    let tampered = canonical(&availability);
    fs::write(&availability_path, &tampered).unwrap();
    denied(
        scratch.selector_inputs(&snapshots, pin),
        "frozen replay digest mismatch",
    );
    let mut rebound = frozen.clone();
    rebound["availability_sha256"] = json!(digest(&tampered));
    let rebound = canonical(&rebound);
    fs::write(&path, &rebound).unwrap();
    denied(
        scratch.selector_inputs(&snapshots, &digest(&rebound)),
        "frozen replay engine availability does not match snapshots",
    );
    fs::write(availability_path, original_availability).unwrap();
    frozen["operations"][0]["pool_status"] = json!("inconclusive");
    let raw = canonical(&frozen);
    fs::write(&path, &raw).unwrap();
    denied(
        scratch.selector_inputs(&snapshots, &digest(&raw)),
        "frozen replay pool eligibility mismatch",
    );

    for row in frozen["operations"].as_array_mut().unwrap() {
        row.as_object_mut().unwrap().remove("pool_status");
    }
    frozen
        .as_object_mut()
        .unwrap()
        .remove("availability_sha256");
    let legacy = canonical(&frozen);
    fs::write(&path, &legacy).unwrap();
    let prepared = accepted(scratch.selector_inputs(&snapshots, &digest(&legacy)));
    assert!(prepared["operations"][0]["selector_input"].is_null());
}

#[test]
fn native_frozen_selector_inputs_reject_bad_pins_tampering_and_reordered_rows() {
    let scratch = Scratch::new();
    let (snapshots, pin) = selector_snapshot_fixture(&scratch);
    denied(
        scratch.selector_inputs(&snapshots, &"0".repeat(64)),
        "frozen replay digest mismatch",
    );

    let first_receipt = snapshots.join("http-attempts/http-0001-final.json");
    let receipt_bytes = fs::read(&first_receipt).unwrap();
    fs::write(&first_receipt, b"{}").unwrap();
    denied(
        scratch.selector_inputs(&snapshots, &pin),
        "frozen replay HTTP receipt digest mismatch",
    );
    fs::write(first_receipt, receipt_bytes).unwrap();

    let last_pool = snapshots.join("operation-13.json");
    let original = fs::read(&last_pool).unwrap();
    let mut tampered = original.clone();
    tampered[1] = b' ';
    fs::write(&last_pool, tampered).unwrap();
    denied(
        scratch.selector_inputs(&snapshots, &pin),
        "frozen replay digest mismatch",
    );
    fs::write(last_pool, original).unwrap();

    let index = snapshots.join("frozen-replay-pool-index.json");
    let mut reordered: Value = serde_json::from_slice(&fs::read(&index).unwrap()).unwrap();
    reordered["operations"].as_array_mut().unwrap().swap(0, 1);
    let mut bytes = serde_json::to_vec(&reordered).unwrap();
    bytes.push(b'\n');
    fs::write(index, &bytes).unwrap();
    denied(
        scratch.selector_inputs(&snapshots, &digest(&bytes)),
        "frozen replay pool membership or filename mismatch",
    );
}

#[test]
fn native_coverage_request_compiles_only_verified_complete_research() {
    let scratch = Scratch::new();
    let (snapshots, pin) = selector_snapshot_fixture(&scratch);
    let compiled = accepted(scratch.compile_coverage_request(&snapshots, &pin, "C-R01"));
    assert_eq!(compiled["schema"], "slopsearx-coverage-research-request/1");
    assert_eq!(compiled["operation_id"], "C-R01");
    assert_eq!(compiled["snapshot_index_sha256"], pin);
    assert_eq!(compiled["provider_requests"], 0);
    assert_eq!(compiled["fresh_execution_authorized"], false);
    assert_eq!(compiled["quality_credit"], false);
    assert_eq!(compiled["question_count"], 4);

    let body = compiled["request_json"].as_str().unwrap().as_bytes();
    assert_eq!(compiled["request_sha256"], digest(body));
    assert_eq!(compiled["request_bytes"], body.len());
    let request: Value = serde_json::from_slice(body).unwrap();
    assert_eq!(request["model"], ssx_application::rerank::MODEL);
    assert_eq!(request["state"]["query"], "dependency updates");
    assert_eq!(request["state"]["candidates"].as_array().unwrap().len(), 2);
    assert_eq!(request["questions"]["score:c0"]["type"], "score");
    assert_eq!(request["questions"]["profile:c1"]["type"], "choice");

    for operation in ["C-R02", "C-N01"] {
        denied(
            scratch.compile_coverage_request(&snapshots, &pin, operation),
            "coverage request requires a complete frozen research operation",
        );
    }
    denied(
        scratch.compile_coverage_request(&snapshots, &"0".repeat(64), "C-R01"),
        "frozen replay digest mismatch",
    );
}

#[test]
fn native_w0_request_compiles_frozen_base_repeat_rotate_navigation_and_neutral() {
    let scratch = Scratch::new();
    let mut index = confirmation_replay_index(&scratch);
    let navigation = successful_scenario(
        "github",
        "https://api.github.com/search/repositories?q=docker+buildx&per_page=20&page=1",
        &json!({"total_count": 2, "items": [
            {"full_name":"docker/buildx", "html_url":"https://github.com/docker/buildx",
                "description":"Synthetic official navigation card", "stargazers_count":7},
            {"full_name":"other/second", "html_url":"https://github.com/other/second",
                "description":"Synthetic alternative navigation card", "stargazers_count":1},
        ]}),
    );
    index["operations"][8]["bundle_sha256"] = json!(scratch.bundle_pin(&[navigation]));
    let snapshots = scratch.0.join("w0-snapshots");
    let replay = scratch.replay_stage(&index, None, Some(&snapshots));
    let receipt: Value = serde_json::from_slice(&replay.stdout).unwrap();
    let pin = receipt["snapshot_index"]["sha256"].as_str().unwrap();
    let compile =
        |operation, variant| scratch.compile_w0_request(&snapshots, pin, operation, variant);

    let base = accepted(compile("C-R01", "base"));
    let repeat = accepted(compile("C-R01", "repeat"));
    let rotate = accepted(compile("C-R01", "rotate"));
    assert_eq!(base["schema"], "slopsearx-coverage-w0-request/1");
    assert_eq!(base["operation_id"], "research-01-base-w0");
    assert_eq!(repeat["operation_id"], "research-01-repeat-w0");
    assert_eq!(rotate["operation_id"], "research-01-rotate-w0");
    assert_eq!(base["acquisition_operation_id"], "C-R01");
    assert_eq!(base["snapshot_index_sha256"], pin);
    assert_eq!(base["provider_requests"], 0);
    assert_eq!(base["fresh_execution_authorized"], false);
    assert_eq!(base["quality_credit"], false);
    assert_eq!(base["request_sha256"], repeat["request_sha256"]);
    assert_eq!(
        base["operation_input_sha256"],
        repeat["operation_input_sha256"]
    );
    assert_ne!(base["request_sha256"], rotate["request_sha256"]);
    assert_eq!(base["candidate_source_ids"], json!(["c0", "c1"]));
    assert_eq!(rotate["candidate_source_ids"], json!(["c1", "c0"]));
    let base_body = base["request_json"].as_str().unwrap();
    let rotated_body = rotate["request_json"].as_str().unwrap();
    assert_eq!(base["request_sha256"], digest(base_body.as_bytes()));
    let base_request: Value = serde_json::from_str(base_body).unwrap();
    let rotated_request: Value = serde_json::from_str(rotated_body).unwrap();
    assert_eq!(rotated_request["state"]["candidates"][0]["id"], "c0");
    assert_eq!(
        rotated_request["state"]["candidates"][0]["url"],
        base_request["state"]["candidates"][1]["url"]
    );

    let neutral = accepted(compile("neutral-w0-first40", "base"));
    assert_eq!(neutral["operation_id"], "neutral-w0-first40");
    assert!(neutral["snapshot_sha256"].is_null());
    assert_eq!(
        neutral["candidate_source_ids"].as_array().unwrap().len(),
        40
    );
    assert_eq!(
        neutral["request_sha256"],
        "42c156cb53d96de6e6803223dd02869c5d0009a41acd8b61685e5dc53131a3ad"
    );

    denied(
        compile("C-N02", "base"),
        "W0 request requires at least two frozen cards",
    );
    denied(
        compile("C-N01", "rotate"),
        "W0 variant is not registered for this operation",
    );
    denied(
        compile("C-R02", "base"),
        "W0 request requires a complete frozen operation",
    );
    denied(
        scratch.compile_w0_request(&snapshots, &"0".repeat(64), "C-R01", "base"),
        "frozen replay digest mismatch",
    );

    let navigation = accepted(compile("C-N01", "base"));
    assert_eq!(navigation["operation_id"], "navigation-01-w0");
    let body: Value = serde_json::from_str(navigation["request_json"].as_str().unwrap()).unwrap();
    assert_eq!(
        body["state"]["candidates"][0]["url"],
        "https://github.com/docker/buildx"
    );
    assert_eq!(
        body["state"]["candidates"][1]["url"],
        "https://github.com/other/second"
    );
}

fn save_selector_archive(
    request: &Value,
    stage: &Path,
    slot: &Path,
    operation: &str,
    body: &[u8],
    request_pin: &Value,
) -> String {
    fs::create_dir_all(slot).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        for path in [stage, slot] {
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
    }
    let receipt = json!({
        "schema": "intent-ranking-response-archive/1",
        "stage_uuid": request["stage_uuid"],
        "operation_id": operation,
        "request_body_sha256": request_pin,
        "source_revision": request["source_revision"],
        "complete": true,
        "status": "complete",
        "http_status": 200,
        "response_body_sha256": digest(body),
        "response_body_bytes": body.len(),
    });
    let receipt = format!("{receipt}\n");
    for (path, bytes) in [
        (slot.join("receipt.json"), receipt.as_bytes()),
        (slot.join("response.bin"), body),
    ] {
        fs::write(&path, bytes).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
        }
    }
    digest(receipt.as_bytes())
}

#[test]
fn native_w0_response_replay_binds_archives_and_preserves_v1_fallback() {
    let scratch = Scratch::new();
    let (snapshots, pin) = selector_snapshot_fixture(&scratch);
    let request = accepted(scratch.compile_w0_request(&snapshots, &pin, "C-R01", "rotate"));
    let root = scratch.0.join("w0-archive");
    let stage = root.join(request["stage_uuid"].as_str().unwrap());
    let slot = stage.join(request["operation_id"].as_str().unwrap());
    let save = |body: &[u8], request_pin: &Value| {
        save_selector_archive(
            &request,
            &stage,
            &slot,
            request["operation_id"].as_str().unwrap(),
            body,
            request_pin,
        )
    };
    let replay = |receipt_pin: &str| {
        Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
            .arg("replay-w0-response")
            .arg(&snapshots)
            .arg(&pin)
            .args(["C-R01", "rotate"])
            .arg(&root)
            .arg(receipt_pin)
            .output()
            .unwrap()
    };

    let duplicate = br#"{"model":"jev-1.13.0","answers":{"c0":{"type":"score","score":9,"score":1},"c1":{"type":"score","score":4}},"usage":{"input_tokens":12,"output_tokens":3}}"#;
    let request_pin = &request["request_sha256"];
    let receipt_pin = save(duplicate, request_pin);
    let ranked = accepted(replay(&receipt_pin));
    assert_eq!(ranked["status"], "applied");
    assert_eq!(ranked["ordered_ids"], json!(["c1", "c0"]));
    assert_eq!(ranked["ordered_source_ids"], json!(["c0", "c1"]));
    assert_eq!(ranked["current_strict_json_compatible"], false);
    assert_eq!(
        ranked["current_strict_json_reason"],
        "strict_json_rejected:ValueError"
    );
    assert_eq!(
        ranked["usage"],
        json!({"input_tokens":"12","output_tokens":"3"})
    );
    assert_eq!(ranked["archive_receipt_sha256"], receipt_pin);
    assert_eq!(ranked["response_sha256"], digest(duplicate));
    assert_eq!(ranked["provider_requests"], 0);
    assert_eq!(ranked["fresh_execution_authorized"], false);
    assert_eq!(ranked["quality_credit"], false);
    assert!(ranked.get("response").is_none());
    denied(
        replay(&"0".repeat(64)),
        "W0 archive receipt digest mismatch",
    );
    fs::write(slot.join("response.bin"), b"altered").unwrap();
    denied(
        replay(&receipt_pin),
        "W0 archive response digest or length mismatch",
    );
    let wrong_request = save(duplicate, &json!("0".repeat(64)));
    denied(
        replay(&wrong_request),
        "W0 archive receipt binding mismatch",
    );

    let tied = br#"{"model":"jev-1.13.0","answers":{"c1":{"type":"score","score":3},"c0":{"type":"score","score":3.0}}}"#;
    let stable = accepted(replay(&save(tied, request_pin)));
    assert_eq!(stable["status"], "applied");
    assert_eq!(stable["current_strict_json_compatible"], true);
    assert_eq!(stable["ordered_source_ids"], json!(["c1", "c0"]));

    let fallback = accepted(replay(&save(b"not JSON", request_pin)));
    assert_eq!(fallback["status"], "fallback");
    assert_eq!(fallback["ordered_ids"], Value::Null);
    assert_eq!(fallback["ordered_source_ids"], json!(["c1", "c0"]));
    assert_eq!(fallback["current_strict_json_compatible"], false);
    assert_eq!(fallback["usage"], Value::Null);
}

fn coverage_fixture_response<'a>(
    compiled: &Value,
    candidates: impl IntoIterator<Item = (&'a str, usize, &'a str)>,
) -> Value {
    let mut answers = serde_json::Map::new();
    for (id, score, choice) in candidates {
        let legend: serde_json::Map<_, _> =
            compiled["questions"][format!("score:{id}")]["criteria"]
                .as_array()
                .unwrap()
                .iter()
                .enumerate()
                .map(|(index, name)| (index.to_string(), name.clone()))
                .collect();
        let probabilities: serde_json::Map<_, _> = (0..10)
            .map(|index| (index.to_string(), json!(usize::from(index == score))))
            .collect();
        answers.insert(
            format!("score:{id}"),
            json!({"type": "score", "score": score, "legend": legend, "probabilities": probabilities, "confidence": 1}),
        );
        let options: serde_json::Map<_, _> =
            compiled["questions"][format!("profile:{id}")]["criteria"]
                .as_object()
                .unwrap()
                .keys()
                .map(|key| (key.clone(), json!(usize::from(key == choice))))
                .collect();
        answers.insert(
            format!("profile:{id}"),
            json!({"type": "choice", "choice": choice, "probabilities": options, "confidence": 1}),
        );
    }
    json!({
        "model": compiled["model"],
        "answers": answers,
        "usage": {"input_tokens": 12, "output_tokens": 3},
    })
}

#[test]
fn native_coverage_response_replay_validates_distributions_and_reserves_facets() {
    let scratch = Scratch::new();
    let (snapshots, pin) = selector_snapshot_fixture(&scratch);
    let request = accepted(scratch.compile_coverage_request(&snapshots, &pin, "C-R01"));
    let compiled: Value = serde_json::from_str(request["request_json"].as_str().unwrap()).unwrap();
    let facet = compiled["state"]["facets"][0]["id"].as_str().unwrap();
    let lead = format!("facets:{facet}");
    let mut response =
        coverage_fixture_response(&compiled, [("c0", 9, "none"), ("c1", 5, lead.as_str())]);
    let root = scratch.0.join("coverage-archive");
    let stage = root.join(request["stage_uuid"].as_str().unwrap());
    let save = |variant: &str, body: &[u8], request_pin: &Value| {
        let operation = format!("research-01-{variant}-candidate");
        let slot = stage.join(&operation);
        save_selector_archive(&request, &stage, &slot, &operation, body, request_pin)
    };
    let replay = |variant, receipt_pin: &str| {
        Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
            .arg("replay-coverage-response")
            .arg(&snapshots)
            .arg(&pin)
            .args(["C-R01", variant])
            .arg(&root)
            .arg(receipt_pin)
            .output()
            .unwrap()
    };

    let request_pin = &request["request_sha256"];
    let original = serde_json::to_vec(&response).unwrap();
    let receipt = save("base", &original, request_pin);
    let selected = accepted(replay("base", &receipt));
    assert_eq!(selected["status"], "selected");
    assert_eq!(selected["reason"], "partial_facet_lead_reservation");
    assert_eq!(selected["ordered_ids"], json!(["c1", "c0"]));
    assert_eq!(selected["audit"]["reserved_facets"][facet], "c1");
    assert_eq!(
        selected["audit"]["score_audit"]["c0"]["mean_validation"],
        "exact"
    );
    assert_eq!(
        selected["audit"]["usage"],
        json!({"input_tokens": 12, "output_tokens": 3})
    );
    assert_eq!(
        selected["operation_input_sha256"],
        request["operation_input_sha256"]
    );
    assert_eq!(selected["archive_receipt_sha256"], receipt);
    assert_eq!(selected["response_sha256"], digest(&original));
    assert_eq!(selected["provider_requests"], 0);
    assert_eq!(selected["fresh_execution_authorized"], false);
    assert_eq!(selected["quality_credit"], false);

    let rotate_pin = save("rotate", &original, request_pin);
    let rotated = accepted(replay("rotate", &rotate_pin));
    assert_eq!(rotated["ordered_ids"], selected["ordered_ids"]);
    assert_eq!(rotated["request_sha256"], selected["request_sha256"]);
    assert_ne!(
        rotated["operation_input_sha256"],
        selected["operation_input_sha256"]
    );
    denied(
        replay("base", &rotate_pin),
        "coverage archive receipt digest mismatch",
    );
    let wrong_request = save("base", &original, &json!("0".repeat(64)));
    denied(
        replay("base", &wrong_request),
        "coverage archive receipt binding mismatch",
    );

    let mut score_probabilities = serde_json::Map::new();
    for level in 0..10 {
        score_probabilities.insert(level.to_string(), json!(0.1));
    }
    response["answers"]["score:c0"]["score"] = json!(4.45);
    response["answers"]["score:c0"]["probabilities"] = json!(score_probabilities);
    let rounded = serde_json::to_vec(&response).unwrap();
    let ranked = accepted(replay("base", &save("base", &rounded, request_pin)));
    assert_eq!(
        ranked["audit"]["score_audit"]["c0"]["mean_validation"],
        "hundredth-rounding-interval"
    );
    assert_eq!(ranked["audit"]["score_audit"]["c0"]["score"], 4.45);

    response["answers"]["profile:c1"]["probabilities"][lead.as_str()] = json!(0.5);
    response["answers"]["profile:c1"]["probabilities"]["none"] = json!(0.5_f64.next_down());
    let tied = serde_json::to_vec(&response).unwrap();
    let ranked = accepted(replay("base", &save("base", &tied, request_pin)));
    assert_eq!(ranked["audit"]["profiles"]["c1"]["tied_maximum"], true);
    assert_eq!(ranked["audit"]["unknown_profile_ids"], json!(["c1"]));
    assert_eq!(ranked["reason"], "no_eligible_facet_leads_score_ranked");

    response["answers"]["score:c0"]["probabilities"]["0"] = json!(0.111);
    let impossible = serde_json::to_vec(&response).unwrap();
    let duplicate = String::from_utf8(original.clone())
        .unwrap()
        .replace("\"confidence\":1", "\"confidence\":1,\"confidence\":1");
    let unknown_question = String::from_utf8(original)
        .unwrap()
        .replace("score:c0", "score:unknown");
    for raw in [
        &impossible[..],
        duplicate.as_bytes(),
        unknown_question.as_bytes(),
        b"bad",
    ] {
        let fallback = accepted(replay("base", &save("base", raw, request_pin)));
        assert_eq!(fallback["status"], "fallback");
        assert_eq!(fallback["reason"], "invalid_response");
        assert_eq!(fallback["ordered_ids"], json!(["c0", "c1"]));
        assert_eq!(fallback["audit"], json!({}));
    }
}

#[test]
fn native_intent_ranking_manifest_replays_pinned_requests_and_archives() {
    let scratch = Scratch::new();
    let help = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
        .arg("--help")
        .output()
        .unwrap();
    assert!(help.status.success());
    let help = String::from_utf8(help.stdout).unwrap();
    assert_eq!(
        help.matches("ssx-coverage-replay replay-intent-ranking")
            .count(),
        1
    );
    let (snapshots, snapshot_pin) = selector_snapshot_fixture(&scratch);
    let inputs = accepted(scratch.selector_inputs(&snapshots, &snapshot_pin));
    let selector_input = inputs["operations"][0]["selector_input"].clone();
    let compiled_receipt =
        accepted(scratch.compile_coverage_request(&snapshots, &snapshot_pin, "C-R01"));
    let compiled: Value =
        serde_json::from_str(compiled_receipt["request_json"].as_str().unwrap()).unwrap();
    let facets = selector_input["facets"].as_array().unwrap();
    let lead = format!("facets:{}", facets[0]["id"].as_str().unwrap());
    let candidates = compiled["state"]["candidates"].as_array().unwrap();
    let scored: Vec<_> = candidates
        .iter()
        .enumerate()
        .map(|(index, card)| (card["id"].as_str().unwrap(), 8 - index, lead.as_str()))
        .collect();
    let response = serde_json::to_vec(&coverage_fixture_response(&compiled, scored)).unwrap();

    let archive = scratch.0.join("intent-ranking-archive");
    let stage = archive.join(inputs["stage_uuid"].as_str().unwrap());
    let operation_ids = ["d1-base", "d2-base"];
    let mut rows = Vec::new();
    let mut receipt_pins = Vec::new();
    for operation_id in operation_ids {
        let slot = stage.join(operation_id);
        let receipt_pin = save_selector_archive(
            &compiled_receipt,
            &stage,
            &slot,
            operation_id,
            &response,
            &compiled_receipt["request_sha256"],
        );
        receipt_pins.push(receipt_pin.clone());
        rows.push(json!({
            "operation_id": operation_id,
            "request_body_sha256": compiled_receipt["request_sha256"],
            "receipt_sha256": receipt_pin,
            "query": selector_input["query"],
            "purpose": selector_input["purpose"],
            "facets": selector_input["facets"],
            "candidates": selector_input["candidates"],
            "incumbent_order": selector_input["incumbent_order"],
        }));
    }
    let manifest = canonical(&json!({
        "schema": "intent-ranking-offline-replay-manifest/1",
        "stage_uuid": inputs["stage_uuid"],
        "source_revision": inputs["source_revision"],
        "operations": rows,
    }));
    let stage_uuid = inputs["stage_uuid"].as_str().unwrap();
    let source_revision = inputs["source_revision"].as_str().unwrap();
    let operation_inventory = operation_ids.join(",");
    let first = scratch.replay_intent_manifest(
        &manifest,
        stage_uuid,
        source_revision,
        &archive,
        &operation_inventory,
        None,
    );
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let result: Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(result["schema"], "intent-ranking-offline-replay-result/1");
    assert_eq!(result["status"], "diagnostic_only");
    assert_eq!(result["manifest_sha256"], digest(&manifest));
    assert_eq!(result["results"].as_array().unwrap().len(), 2);
    assert_eq!(result["results"][0]["operation_id"], "d1-base");
    assert_eq!(result["results"][1]["operation_id"], "d2-base");
    assert!(
        result["results"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["status"] == "selected")
    );
    // Frozen by running the legacy Python replay function against this exact
    // fixture and archive; it guards parity independently of Rust self-checks.
    assert_eq!(
        result["result_sha256"],
        "a173f99abe0a269047d9b2d1b66819271a85865cb95d08af28ddd77eb466f11b"
    );
    let duplicate_key_manifest = String::from_utf8(manifest.clone()).unwrap().replacen(
        "\"schema\":",
        "\"schema\":\"duplicate\",\"schema\":",
        1,
    );
    let duplicate_key = scratch.replay_intent_manifest(
        duplicate_key_manifest.as_bytes(),
        stage_uuid,
        source_revision,
        &archive,
        &operation_inventory,
        None,
    );
    assert!(!duplicate_key.status.success());
    assert!(String::from_utf8_lossy(&duplicate_key.stderr).contains("manifest-duplicate-key"));
    let wrong_stage = scratch.replay_intent_manifest(
        &manifest,
        "00000000-0000-4000-8000-000000000001",
        source_revision,
        &archive,
        &operation_inventory,
        None,
    );
    assert!(!wrong_stage.status.success());
    assert!(String::from_utf8_lossy(&wrong_stage.stderr).contains("stage-binding-mismatch"));
    assert_eq!(result["results"][0]["receipt_sha256"], receipt_pins[0]);
    let mut digest_input = result.clone();
    let expected_result_sha = digest_input
        .as_object_mut()
        .unwrap()
        .remove("result_sha256")
        .unwrap();
    let canonical_result =
        ssx_json::canonical_json_text(&digest_input.to_string(), JsonProfile::Utf8Compact).unwrap();
    assert_eq!(expected_result_sha, digest(&canonical_result));
    let pinned = scratch.replay_intent_manifest(
        &manifest,
        stage_uuid,
        source_revision,
        &archive,
        &operation_inventory,
        Some(expected_result_sha.as_str().unwrap()),
    );
    assert!(
        pinned.status.success(),
        "{}",
        String::from_utf8_lossy(&pinned.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&pinned.stdout).unwrap(),
        result
    );

    let reject = |raw: &[u8], ids: &str, expected_source: &str, error: &str| {
        assert_replay_rejected(
            scratch.replay_intent_manifest(raw, stage_uuid, expected_source, &archive, ids, None),
            error,
        );
    };
    reject(
        &manifest,
        &operation_inventory,
        &"f".repeat(40),
        "source-revision-binding-mismatch",
    );
    reject(
        &manifest,
        "d1-base",
        source_revision,
        "operation-inventory-count",
    );
    reject(
        &manifest,
        "d1-base,d3-base",
        source_revision,
        "operation-inventory-mismatch",
    );
    reject(
        &manifest,
        "d2-base,d1-base",
        source_revision,
        "operation-inventory-order",
    );
    reject(
        &manifest,
        "d1-base,d1-base",
        source_revision,
        "expected-operation-duplicate",
    );
    reject(
        &manifest,
        "d1-base,invalid/id",
        source_revision,
        "expected-operation-id-invalid",
    );

    let mut wrong_schema: Value = serde_json::from_slice(&manifest).unwrap();
    wrong_schema["schema"] = json!("intent-ranking-offline-replay-manifest/2");
    reject(
        &canonical(&wrong_schema),
        &operation_inventory,
        source_revision,
        "manifest-schema-unsupported",
    );
    let mut extra_manifest_field: Value = serde_json::from_slice(&manifest).unwrap();
    extra_manifest_field["extra"] = json!(true);
    reject(
        &canonical(&extra_manifest_field),
        &operation_inventory,
        source_revision,
        "manifest-schema",
    );
    let mut extra_operation_field: Value = serde_json::from_slice(&manifest).unwrap();
    extra_operation_field["operations"][0]["extra"] = json!(true);
    reject(
        &canonical(&extra_operation_field),
        &operation_inventory,
        source_revision,
        "operation-schema",
    );
    let mut duplicate_operation: Value = serde_json::from_slice(&manifest).unwrap();
    duplicate_operation["operations"][1]["operation_id"] = json!("d1-base");
    reject(
        &canonical(&duplicate_operation),
        &operation_inventory,
        source_revision,
        "operation-inventory-duplicate",
    );
    let mut mismatched_operation: Value = serde_json::from_slice(&manifest).unwrap();
    mismatched_operation["operations"][1]["operation_id"] = json!("d3-base");
    reject(
        &canonical(&mismatched_operation),
        &operation_inventory,
        source_revision,
        "operation-inventory-mismatch",
    );
    let mut invalid_operation_input: Value = serde_json::from_slice(&manifest).unwrap();
    invalid_operation_input["operations"][0]["query"] = json!(42);
    reject(
        &canonical(&invalid_operation_input),
        &operation_inventory,
        source_revision,
        "operation-input-invalid",
    );
    reject(
        b"{",
        &operation_inventory,
        source_revision,
        "manifest-json-invalid",
    );
    let deeply_nested = format!("{}{}", "[".repeat(130), "]".repeat(130));
    reject(
        deeply_nested.as_bytes(),
        &operation_inventory,
        source_revision,
        "manifest-json-invalid",
    );
    for (raw, error) in [
        (&b"{\"n\":NaN}"[..], "manifest-nonfinite:NaN"),
        (&b"{\"n\":Infinity}"[..], "manifest-nonfinite:Infinity"),
        (&b"{\"n\":-Infinity}"[..], "manifest-nonfinite:-Infinity"),
        (&b"{\"n\":1e9999}"[..], "manifest-nonfinite"),
        (&b"{\"n\":-1E9999}"[..], "manifest-nonfinite"),
    ] {
        reject(raw, &operation_inventory, source_revision, error);
    }
    for malformed_key in [b"{NaN:1}".as_slice(), b"{NaN :1}".as_slice()] {
        reject(
            malformed_key,
            &operation_inventory,
            source_revision,
            "manifest-json-invalid",
        );
    }
    let mut spaced_malformed_key = b"{NaN".to_vec();
    spaced_malformed_key.extend(std::iter::repeat_n(b' ', 50_000));
    spaced_malformed_key.extend_from_slice(b":1}");
    reject(
        &spaced_malformed_key,
        &operation_inventory,
        source_revision,
        "manifest-json-invalid",
    );
    for quoted in ["NaN", "Infinity", "-Infinity", "1e9999"] {
        let raw = format!(r#"{{"schema":"x","marker":"{quoted}"}}"#);
        reject(
            raw.as_bytes(),
            &operation_inventory,
            source_revision,
            "manifest-schema",
        );
    }
    let mut huge_integer = b"{\"n\":".to_vec();
    huge_integer.extend(std::iter::repeat_n(b'9', 5000));
    huge_integer.push(b'}');
    reject(
        &huge_integer,
        &operation_inventory,
        source_revision,
        "manifest-json-invalid",
    );

    let invalid_pin = scratch.replay_intent_manifest(
        &manifest,
        stage_uuid,
        source_revision,
        &archive,
        &operation_inventory,
        Some("0".repeat(64).as_str()),
    );
    assert!(!invalid_pin.status.success());
    assert!(String::from_utf8_lossy(&invalid_pin.stderr).contains("result-digest-mismatch"));
    let bad_manifest_pin = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
        .arg("replay-intent-ranking")
        .arg(scratch.0.join("intent-replay-manifest.json"))
        .arg("bad")
        .arg(stage_uuid)
        .arg(source_revision)
        .arg(&archive)
        .arg(&operation_inventory)
        .output()
        .unwrap();
    assert!(!bad_manifest_pin.status.success());
    assert!(
        String::from_utf8_lossy(&bad_manifest_pin.stderr)
            .contains("expected-manifest-digest-invalid")
    );

    let mut bad_request_rows: Value = serde_json::from_slice(&manifest).unwrap();
    bad_request_rows["operations"][0]["request_body_sha256"] = json!("0".repeat(64));
    let bad_request_manifest = canonical(&bad_request_rows);
    let empty_archive = scratch.0.join("empty-archive");
    fs::create_dir(&empty_archive).unwrap();
    let rejected_before_archive = scratch.replay_intent_manifest(
        &bad_request_manifest,
        stage_uuid,
        source_revision,
        &empty_archive,
        &operation_inventory,
        None,
    );
    assert!(!rejected_before_archive.status.success());
    assert!(
        String::from_utf8_lossy(&rejected_before_archive.stderr)
            .contains("request-body-binding-mismatch")
    );

    // A receipt-valid response that cannot be parsed is a diagnostic fallback.
    // Replacing the bytes without updating its receipt must fail as archive
    // corruption, distinguishing untrusted storage from provider bad data.
    let slot = archive.join(stage_uuid).join("d2-base");
    fs::remove_dir_all(&slot).unwrap();
    let fallback_receipt = save_selector_archive(
        &compiled_receipt,
        &stage,
        &slot,
        "d2-base",
        b"{invalid response",
        &compiled_receipt["request_sha256"],
    );
    rows[1]["receipt_sha256"] = json!(fallback_receipt);
    let fallback_manifest = canonical(&json!({
        "schema": "intent-ranking-offline-replay-manifest/1",
        "stage_uuid": stage_uuid,
        "source_revision": source_revision,
        "operations": rows,
    }));
    let fallback = scratch.replay_intent_manifest(
        &fallback_manifest,
        stage_uuid,
        source_revision,
        &archive,
        &operation_inventory,
        None,
    );
    assert!(
        fallback.status.success(),
        "{}",
        String::from_utf8_lossy(&fallback.stderr)
    );
    let fallback: Value = serde_json::from_slice(&fallback.stdout).unwrap();
    assert_eq!(fallback["results"][1]["status"], "fallback");
    assert_eq!(fallback["results"][1]["reason"], "invalid_response");
    assert_eq!(
        fallback["results"][1]["ordered_ids"],
        selector_input["incumbent_order"]
    );
    assert_eq!(fallback["results"][1]["audit"], json!({}));
    assert_eq!(
        fallback["result_sha256"],
        "8d4eb09ec81ed82ec84e61b816b895df585733d6800b6e13e465401413c21249"
    );

    let incomplete = archive.join(stage_uuid).join("d2-base");
    fs::write(incomplete.join("response.json"), b"corrupted after receipt").unwrap();
    let refused_corruption = scratch.replay_intent_manifest(
        &fallback_manifest,
        stage_uuid,
        source_revision,
        &archive,
        &operation_inventory,
        None,
    );
    assert!(!refused_corruption.status.success());
    assert!(
        String::from_utf8_lossy(&refused_corruption.stderr).contains("response-archive-invalid")
    );
    fs::remove_dir_all(incomplete).unwrap();
    let refused = scratch.replay_intent_manifest(
        &manifest,
        stage_uuid,
        source_revision,
        &archive,
        &operation_inventory,
        None,
    );
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("response-archive-invalid"));
}

#[test]
fn native_selector_stage_binds_registered_inventory_and_paired_orders() {
    const REGISTRATION: &[u8] = include_bytes!(
        "../../../docs/experiments/evidence/coverage-first-study/registered-2026-10-12-acquisition-v2/confirmation/initial-registration.json"
    );
    const REGISTRATION_PIN: &str =
        "b06d70a4a41e54e45af7f579b90792cd437ec2cef7fa3ca1fb0416b345b62cdd";
    let scratch = Scratch::new();
    let (snapshots, snapshot_pin) = selector_snapshot_fixture_with_large_research_pool(&scratch);
    let registration_path = scratch.0.join("registration.json");
    let index_path = scratch.0.join("selector-archive-index.json");
    fs::write(&registration_path, REGISTRATION).unwrap();
    let registration: Value = serde_json::from_slice(REGISTRATION).unwrap();
    let archive = scratch.0.join("selector-stage-archive");
    let stage = archive.join(registration["stage_uuid"].as_str().unwrap());
    let mut archived = serde_json::Map::new();
    for (acquisition_id, operation_id, variant) in [
        ("neutral-w0-first40", "neutral-w0-first40", "base"),
        ("C-R01", "research-01-base-w0", "base"),
        ("neutral-candidate-80", "neutral-candidate-80", "base"),
        ("C-R01", "research-01-base-candidate", "base"),
        ("C-R07", "research-07-base-w0", "base"),
        ("C-R07", "research-07-base-candidate", "base"),
        ("C-R07", "research-07-rotate-w0", "rotate"),
    ] {
        let is_w0 = operation_id.ends_with("w0") || operation_id == "neutral-w0-first40";
        let compiled = if is_w0 {
            accepted(scratch.compile_w0_request(&snapshots, &snapshot_pin, acquisition_id, variant))
        } else {
            accepted(scratch.compile_coverage_request(&snapshots, &snapshot_pin, acquisition_id))
        };
        let request: Value =
            serde_json::from_str(compiled["request_json"].as_str().unwrap()).unwrap();
        let candidates = request["state"]["candidates"].as_array().unwrap();
        let body = if is_w0 {
            let answers: serde_json::Map<_, _> = candidates
                .iter()
                .map(|candidate| {
                    let id = candidate["id"].as_str().unwrap();
                    let score = if id == "c1" { 8 } else { 3 };
                    (id.to_owned(), json!({"type":"score","score":score}))
                })
                .collect();
            json!({"model":request["model"],"answers":answers})
        } else {
            let facet = request["state"]["facets"][0]["id"].as_str().unwrap();
            let lead = format!("facets:{facet}");
            let candidates = candidates.iter().map(|candidate| {
                let id = candidate["id"].as_str().unwrap();
                if id == "c1" {
                    (id, 5, lead.as_str())
                } else {
                    (id, 9, "none")
                }
            });
            coverage_fixture_response(&request, candidates)
        };
        let body_bytes = if is_w0 && variant == "rotate" {
            b"not JSON".to_vec()
        } else {
            serde_json::to_vec(&body).unwrap()
        };
        let slot = stage.join(operation_id);
        let receipt = save_selector_archive(
            &compiled,
            &stage,
            &slot,
            operation_id,
            &body_bytes,
            &compiled["request_sha256"],
        );
        archived.insert(operation_id.to_owned(), json!(receipt));
    }
    let operations: Vec<_> = registration["operation_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| json!({"operation_id":id,"receipt_sha256":archived.get(id.as_str().unwrap())}))
        .collect();
    assert_eq!(operations.len(), 39);
    let index = json!({
        "schema": "slopsearx-coverage-selector-archive-index/1",
        "stage_uuid": registration["stage_uuid"],
        "source_revision": registration["source_revision"],
        "registration_sha256": REGISTRATION_PIN,
        "snapshot_index_sha256": snapshot_pin,
        "operations": operations,
    });
    let run = |index: &Value, registration_pin: &str| {
        let bytes = serde_json::to_vec(index).unwrap();
        fs::write(&index_path, &bytes).unwrap();
        Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
            .arg("replay-selector-stage")
            .arg(&snapshots)
            .arg(&snapshot_pin)
            .arg(&registration_path)
            .arg(registration_pin)
            .arg(&archive)
            .arg(&index_path)
            .arg(digest(&bytes))
            .output()
            .unwrap()
    };
    let result = run(&index, REGISTRATION_PIN);
    assert!(!result.status.success());
    let report: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(report["status"], "inconclusive");
    assert_eq!(report["operations"].as_array().unwrap().len(), 39);
    assert_eq!(
        report["operations"][0]["replay"]["ordered_ids"]
            .as_array()
            .unwrap()
            .len(),
        40
    );
    assert_eq!(
        report["operations"][1]["replay"]["ordered_ids"]
            .as_array()
            .unwrap()
            .len(),
        80
    );
    assert_eq!(
        report["operations"][14]["operation_id"],
        "research-07-base-w0"
    );
    assert_eq!(report["operations"][14]["replay"]["status"], "applied");
    assert_eq!(
        report["operations"][14]["replay"]["ordered_ids"]
            .as_array()
            .unwrap()
            .len(),
        40
    );
    let ranked_full = report["research_orders"]["C-R07"]["w0"].as_array().unwrap();
    assert_eq!(ranked_full.len(), 44);
    assert_eq!(ranked_full[0], "c1");
    assert_eq!(ranked_full[1], "c0");
    assert_eq!(
        ranked_full[40..]
            .iter()
            .map(Value::as_str)
            .collect::<Option<Vec<_>>>(),
        Some(vec!["c40", "c41", "c42", "c43"])
    );
    assert_eq!(
        ranked_full
            .iter()
            .map(Value::as_str)
            .collect::<Option<std::collections::BTreeSet<_>>>()
            .expect("every ranked identifier is a string")
            .len(),
        ranked_full.len()
    );
    assert_eq!(
        report["operations"][28]["operation_id"],
        "research-07-rotate-w0"
    );
    let rotated_fallback = report["operations"][28]["replay"].clone();
    assert_eq!(rotated_fallback["status"], "fallback");
    let rotated_prefix = rotated_fallback["ordered_ids"].as_array().unwrap();
    assert_eq!(rotated_prefix.len(), 40);
    assert_eq!(rotated_prefix[0], "c1");
    assert_eq!(rotated_prefix[39], "c0");
    assert_eq!(
        report["operations"][6]["unavailable"],
        "acquisition_unavailable"
    );
    assert_eq!(
        report["operations"][18]["unavailable"],
        "archive_response_absent"
    );
    assert_eq!(report["operations"][38]["operation_id"], "navigation-05-w0");
    assert_eq!(
        report["research_orders"]["C-R01"],
        json!({"w0":["c1","c0"],"candidate":["c1","c0"]})
    );
    assert_eq!(report["research_orders"]["C-R07"]["w0"], json!(ranked_full));
    assert_eq!(
        report["research_orders"]["C-R07"]["candidate"]
            .as_array()
            .unwrap()
            .len(),
        44
    );
    assert_eq!(report["provider_requests"], 0);
    assert_eq!(report["fresh_execution_authorized"], false);
    assert_eq!(report["quality_credit"], false);
    denied(
        run(&index, &"0".repeat(64)),
        "selector stage input digest mismatch",
    );

    let mut permuted = index.clone();
    permuted["operations"].as_array_mut().unwrap().swap(2, 3);
    denied(
        run(&permuted, REGISTRATION_PIN),
        "selector archive index binding or operation order mismatch",
    );

    let extra = stage.join("unlisted-slot");
    fs::create_dir(&extra).unwrap();
    denied(
        run(&index, REGISTRATION_PIN),
        "selector archive slot inventory mismatch",
    );
    fs::remove_dir(extra).unwrap();

    let mut bad_receipt = index.clone();
    bad_receipt["operations"][3]["receipt_sha256"] = json!("0".repeat(64));
    denied(
        run(&bad_receipt, REGISTRATION_PIN),
        "archive receipt digest mismatch",
    );
}

#[test]
fn native_acquisition_records_guarded_physical_dispatch_without_following_redirect() {
    let scratch = Scratch::new();
    let mut fixture = github_repository("docker/buildx", "docker+buildx");
    fixture["outcome"]["status_code"] = json!(302);
    fixture["outcome"]["headers"]["location"] = json!("https://example.invalid/redirect");
    let output = scratch.replay("C-N01", &[fixture]);
    assert!(!output.status.success());
    let receipt: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(receipt["status"], "inconclusive");
    assert_eq!(receipt["provider_requests"], 0);
    assert_eq!(
        receipt["physical_controls"]["github"][0]["dispatched"],
        true
    );
    assert_eq!(
        receipt["physical_controls"]["github"][0]["outcome"],
        "redirect_not_allowed"
    );
    assert_eq!(receipt["engine_calls"]["github"]["admitted"], 1);
    assert_eq!(
        receipt["replay"]["consumed_scenario_ids"],
        json!(["github"])
    );
    assert_eq!(receipt["replay"]["denied_requests"], 0);
}
