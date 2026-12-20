use super::{
    calculator::{self, Inputs},
    closeout, digest, materials,
};
use serde_json::{Value, json};
use std::path::Path;

fn fixture() -> Value {
    let raw = super::GATE_ORACLE;
    assert_eq!(
        digest(raw),
        "5ca5065fecc1a7a9bde776693e5f23baac3aa7ae672d8eddf7dbca89b99c1408"
    );
    super::decode(raw).unwrap()
}

fn calculate(data: &Value, method: &str) -> calculator::Report {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let material = materials::load(&root, method).unwrap();
    let input: Inputs = serde_json::from_value(data.clone()).unwrap();
    calculator::calculate(&input, &material, &"b".repeat(64), true).unwrap()
}

fn evaluate(data: &Value, method: &str, expected: &Value) -> calculator::Report {
    let report = calculate(data, method);
    assert_eq!(report.receipt["status"], expected["status"]);
    assert_eq!(report.receipt["gates"], expected["gates"]);
    assert_eq!(
        report.receipt["band_companion_status"],
        expected["companion_status"]
    );
    assert_eq!(
        report.receipt["band_companion_gates"],
        expected["companion_gates"]
    );
    for assessor in ["A", "B"] {
        assert_eq!(
            report.metrics["ranking"][assessor]["mean_delta"],
            expected["ranking"][assessor]["mean"],
            "{assessor}"
        );
        assert_eq!(
            report.metrics["ranking"][assessor]["bootstrap_95"],
            expected["ranking"][assessor]["interval"]
        );
    }
    for assessor in ["R1", "R2"] {
        assert_eq!(
            report.metrics[format!("task_use_{assessor}")]["additional_completed"],
            expected["task_use"][assessor]
        );
    }
    report
}

#[test]
fn native_calculator_matches_original_independent_gates_and_missing_failure_controls() {
    let fixture = fixture();
    let name = fixture["method"].as_str().unwrap();
    let input = &fixture["input"];
    let base = evaluate(input, name, &fixture["expected"]);
    assert_eq!(base.receipt["status"], "pass");
    assert_eq!(
        input["resource_evidence"]["acquisition_engine_calls"]["brave"],
        0
    );
    assert_eq!(base.receipt["band_companion_status"], "pass");
    let cases = &fixture["cases"];
    let mut changed = input.clone();
    changed["resource_evidence"]["acquisition_engine_calls"]["brave"] = json!(1);
    evaluate(&changed, name, &cases["known_provider_failure"]);
    changed["navigation_observations"]["D27-N01"]["acquired_urls"] = json!([]);
    let mixed = evaluate(&changed, name, &cases["mixed_failure_and_unknown"]);
    assert_eq!(mixed.receipt["status"], "inconclusive");
    assert_eq!(
        mixed.receipt["gates"]["resource_and_terminal_guards"],
        false
    );

    let mut changed = input.clone();
    changed["navigation_observations"]["D27-N01"]["acquired_urls"] = json!([]);
    evaluate(&changed, name, &cases["navigation_missing"]);
    changed = input.clone();
    changed["navigation_observations"]["D27-N01"]["candidate_top1_url"] =
        json!("https://example.org/other");
    let wrong_rank = evaluate(&changed, name, &cases["navigation_wrong_rank"]);
    assert_eq!(wrong_rank.metrics["navigation"]["D27-N01"], false);

    changed = input.clone();
    changed["navigation_observations"]["D27-N01"]
        .as_object_mut()
        .unwrap()
        .remove("candidate_top1_url");
    let missing_rank = calculate(&changed, name);
    assert_eq!(missing_rank.receipt["status"], "inconclusive");
    assert_eq!(
        missing_rank.receipt["gates"]["exact_navigation_top1"],
        Value::Null
    );

    changed = input.clone();
    changed["selector"]["research_orders"]["D27-R01"]["candidate"] = json!(["missing"]);
    changed["navigation_observations"]["D27-N01"]["acquired_urls"] = json!([]);
    let failed_permutation_and_missing_rank = calculate(&changed, name);
    assert_eq!(
        failed_permutation_and_missing_rank.receipt["status"],
        "inconclusive"
    );
    assert_eq!(
        failed_permutation_and_missing_rank.receipt["gates"]["candidate_complete_pool_permutation"],
        false
    );
    assert_eq!(
        failed_permutation_and_missing_rank.receipt["gates"]["exact_navigation_top1"],
        Value::Null
    );

    for (field, value, reason) in [
        (
            "terminal_inventory_complete",
            json!(false),
            "terminal-inventory-incomplete",
        ),
        (
            "selector_usage",
            json!([{"operation_id":"unknown","status":"unavailable"}]),
            "selector-usage-unknown",
        ),
    ] {
        let mut unknown = input.clone();
        unknown["resource_evidence"][field] = value;
        let result = calculate(&unknown, name);
        assert_eq!(result.receipt["status"], "inconclusive");
        assert_eq!(
            result.receipt["gates"]["resource_and_terminal_guards"],
            Value::Null
        );
        assert_eq!(result.metrics["resources"]["reason"], reason);
    }

    changed = input.clone();
    changed["resource_evidence"]["w0_source_revision"] = json!("f".repeat(40));
    let wrong_control = calculate(&changed, name);
    assert_eq!(wrong_control.receipt["status"], "fail");
    assert_eq!(
        wrong_control.receipt["gates"]["resource_and_terminal_guards"],
        false
    );

    changed = input.clone();
    changed["resource_evidence"]["acquisition_engine_calls"]
        .as_object_mut()
        .unwrap()
        .remove("brave");
    evaluate(&changed, name, &cases["missing_engine_witness"]);

    changed = input.clone();
    changed["answer_outputs"]["answers"]["D27-R01"]["candidate"]["R1"]["tasks"][0]["arms"][0]["facet_assessments"]
        [0]["unsupported_material_claims"] = json!(["unsupported synthetic assertion"]);
    let independent = evaluate(&changed, name, &cases["independent_r1_hazard"]);
    assert_eq!(independent.receipt["gates"]["answer_R1_task_use"], false);
    assert_eq!(independent.receipt["gates"]["answer_R2_task_use"], true);

    changed = input.clone();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let material = materials::load(&root, name).unwrap();
    let threshold = material.protocol["phase_limits"]["selector_phase_ms"]
        .as_u64()
        .unwrap();
    changed["resource_evidence"]["selector_elapsed_ms"] = json!(threshold);
    evaluate(&changed, name, &cases["exact_resource_threshold"]);
    changed["resource_evidence"]["selector_elapsed_ms"] = json!(threshold + 1);
    evaluate(&changed, name, &cases["over_resource_threshold"]);
}

#[test]
fn original_v2_finalization_is_byte_bound_and_exact_deadline_is_refused() {
    let fixture = fixture();
    let historical = &fixture["historical_finalization"];
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let materials = materials::load(&root, historical["material_set"].as_str().unwrap()).unwrap();
    let stage = closeout::Stage {
        stage_uuid: historical["stage_uuid"].as_str().unwrap(),
        stage_kind: historical["stage_kind"].as_str().unwrap(),
        source_revision: historical["source_revision"].as_str().unwrap(),
        source_closure: historical["source_closure_sha256"].as_str(),
        companion: historical["companion_registered"].as_bool().unwrap(),
    };
    let mut documents = closeout::NAMES.map(|name| {
        historical["documents"][name]
            .as_str()
            .unwrap()
            .as_bytes()
            .to_vec()
    });
    let validated = closeout::verify(&stage, &materials, &documents, None).unwrap();
    assert_eq!(validated, historical["receipt"]);
    assert_eq!(validated["product_authorized"], false);
    let mut substituted: Value = serde_json::from_slice(&documents[1]).unwrap();
    let deadline = substituted["stage_deadline_seconds"].as_f64().unwrap();
    let start = substituted["stage_started_monotonic"].as_f64().unwrap();
    substituted["stage_elapsed_seconds"] = json!(deadline);
    substituted["observed_after_final_inventory_fsync_monotonic"] = json!(start + deadline);
    documents[1] = super::canonical(&substituted).unwrap();
    assert_eq!(
        closeout::verify(&stage, &materials, &documents, None).unwrap_err(),
        "finalization deadline reached before durable completion"
    );
    substituted["stage_elapsed_seconds"] = json!(deadline - 1.0);
    documents[1] = super::canonical(&substituted).unwrap();
    assert!(closeout::verify(&stage, &materials, &documents, None).is_err());
}
