//! Run the shipped CLI against the registered confirmation schedule.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use ssx_json::{JsonProfile, canonical_json_text};
use std::{
    fs,
    path::PathBuf,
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
