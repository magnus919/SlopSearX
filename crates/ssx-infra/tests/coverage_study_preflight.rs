//! Real-binary checks against a deterministic fixture produced by the Python contract.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, path::PathBuf, process::Command};

#[path = "support/test_temp_root.rs"]
mod test_temp_root;

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let root =
            test_temp_root::configured_scratch_root(std::env::var_os("SLOPSEARX_TEST_TEMP_ROOT"))
                .expect("configure SLOPSEARX_TEST_TEMP_ROOT");
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = root.join(format!(
            "ssx-study-preflight-{}-{unique}",
            std::process::id()
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn reseal_registration(input: &mut Value, registration: Value) {
    let registration = serde_json::to_vec(&registration).unwrap();
    input["registration_base64"] = json!(STANDARD.encode(&registration));
    input["expected_registration_sha256"] = json!(sha256(&registration));
}

fn registration(input: &Value) -> Value {
    let raw = STANDARD
        .decode(input["registration_base64"].as_str().unwrap())
        .unwrap();
    serde_json::from_slice(&raw).unwrap()
}

fn reseal_material(input: &mut Value, material: &str, changed: &[u8]) {
    let pin = sha256(changed);
    input["materials_base64"][material] = json!(STANDARD.encode(changed));
    input["expected_pins"][material] = json!(pin);
    if material == "capture_plan" || material == "acquisition_plan" {
        input[format!("{material}_base64")] = json!(STANDARD.encode(changed));
    }
    let mut registration = registration(input);
    registration["pins"][material] = json!(pin);
    reseal_registration(input, registration);
}

#[test]
fn native_study_preflight_checks_pinned_python_fixture_and_resealed_mutations() {
    const FIXTURE: &[u8] = include_bytes!("fixtures/study-preflight-development.json");
    const FIXTURE_SHA: &str = "a4341da0a049f0715adfc3010dfc275bfe3ba5b8b6e0f0f58811d4adf37da274";
    assert_eq!(sha256(FIXTURE), FIXTURE_SHA);
    let scratch = Scratch::new();
    let path = scratch.0.join("preflight.json");
    let run = |raw: &[u8], pin: &str| {
        fs::write(&path, raw).unwrap();
        Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
            .arg("preflight-study")
            .arg(&path)
            .arg(pin)
            .output()
            .unwrap()
    };
    let result = run(FIXTURE, FIXTURE_SHA);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let prepared: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(prepared["status"], "preflight-verified-not-admitted");
    assert_eq!(prepared["fresh_execution_authorized"], false);
    assert_eq!(prepared["acquisition_calls"], 26);
    assert_eq!(prepared["scraper_calls"], 13);
    assert_eq!(prepared["operation_ids"].as_array().unwrap().len(), 39);
    assert!(!run(FIXTURE, &"0".repeat(64)).status.success());

    #[cfg(unix)]
    {
        // A sparse file checks the raw bound without producing a large body.
        let oversized = scratch.0.join("oversized-envelope.json");
        fs::File::create(&oversized)
            .unwrap()
            .set_len(192_000_001)
            .unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
            .arg("preflight-study")
            .arg(&oversized)
            .arg(FIXTURE_SHA)
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("preflight-envelope-size"));
    }

    for (material, field, replacement) in [
        (
            "task_input_manifest",
            "compiled_request_sha256",
            json!("0".repeat(64)),
        ),
        ("capture_plan", "health_calls", json!(true)),
        (
            "acquisition_plan",
            "engine_calls",
            json!({"wikipedia": 3, "arxiv": 1, "github": 0, "openalex": 0}),
        ),
    ] {
        let mut input: Value = serde_json::from_slice(FIXTURE).unwrap();
        let raw = STANDARD
            .decode(input["materials_base64"][material].as_str().unwrap())
            .unwrap();
        let mut doc: Value = serde_json::from_slice(&raw).unwrap();
        match material {
            "task_input_manifest" => doc["research_tasks"][0][field] = replacement,
            "capture_plan" => doc[field] = replacement,
            _ => doc["tasks"][0][field] = replacement,
        }
        let changed = serde_json::to_vec(&doc).unwrap();
        reseal_material(&mut input, material, &changed);
        let raw = serde_json::to_vec(&input).unwrap();
        let result = run(&raw, &sha256(&raw));
        assert!(!result.status.success(), "{material}");
        let expected = match material {
            "task_input_manifest" => "input-compiled-request-mismatch",
            "capture_plan" => "plan-schema",
            _ => "acquisition-per-task-limit",
        };
        assert!(
            String::from_utf8_lossy(&result.stderr).contains(expected),
            "{material}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    for (schema, depth, accepted) in [
        ("coverage-selector-input-map/2-registered", 0, true),
        ("unsupported/99", 0, false),
        ("unsupported/99", 110, false),
    ] {
        let mut input: Value = serde_json::from_slice(FIXTURE).unwrap();
        let protocol = if depth == 0 {
            format!(
                r#"{{"selector_input_map_schema":"{schema}","selector_input_map_status":"registered","large_integer":{}}}"#,
                "9".repeat(400)
            )
        } else {
            format!(
                r#"{{"selector_input_map_schema":"{schema}","nested":{}0{}}}"#,
                "[".repeat(depth),
                "]".repeat(depth)
            )
        };
        reseal_material(&mut input, "protocol", protocol.as_bytes());
        let raw = serde_json::to_vec(&input).unwrap();
        let result = run(&raw, &sha256(&raw));
        assert_eq!(
            result.status.success(),
            accepted,
            "{schema} depth {depth}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    // A small, deeply nested value would otherwise cause repeated full copies
    // or quadratic rescanning. The envelope must fail before schema decoding.
    let nested = format!(
        r#"{{"nested":{}"{}"{}}}"#,
        "[".repeat(110),
        "x".repeat(4096),
        "]".repeat(110)
    );
    let result = run(nested.as_bytes(), &sha256(nested.as_bytes()));
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("json-depth-limit"));

    let mut confirmation: Value = serde_json::from_slice(FIXTURE).unwrap();
    let companion = b"independent companion";
    let companion_pin = sha256(companion);
    let closure = STANDARD
        .decode(
            confirmation["materials_base64"]["qualified_source_closure"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
    let mut closure: Value = serde_json::from_slice(&closure).unwrap();
    closure["schema"] = json!("coverage-study-qualified-source-closure/2");
    closure["material_pins"]["band_companion"] = json!(companion_pin);
    closure["source_pins"] = json!({"example":"b".repeat(64)});
    reseal_material(
        &mut confirmation,
        "qualified_source_closure",
        &serde_json::to_vec(&closure).unwrap(),
    );
    confirmation["band_companion_base64"] = json!(STANDARD.encode(companion));
    confirmation["expected_band_companion_sha256"] = json!(companion_pin);
    confirmation["expected_source_pins"] = closure["source_pins"].clone();
    let mut reg = registration(&confirmation);
    reg["stage_kind"] = json!("confirmation");
    reg["band_companion_sha256"] = json!(companion_pin);
    reseal_registration(&mut confirmation, reg);
    let receipt = json!({
        "schema":"coverage-study-development-gate-receipt/1",
        "stage_uuid":"00000000-0000-0000-0000-000000000063",
        "stage_kind":"development", "status":"passed",
        "protocol_sha256":confirmation["expected_pins"]["protocol"],
        "source_revision":confirmation["expected_source_revision"],
        "source_closure_sha256":confirmation["expected_pins"]["qualified_source_closure"],
        "result_sha256":"e".repeat(64)
    });
    let receipt_raw = serde_json::to_vec(&receipt).unwrap();
    confirmation["development_receipt_base64"] = json!(STANDARD.encode(&receipt_raw));
    confirmation["expected_development_receipt_sha256"] = json!(sha256(&receipt_raw));
    confirmation["expected_development_stage_uuid"] = json!("00000000-0000-0000-0000-000000000063");
    let raw = serde_json::to_vec(&confirmation).unwrap();
    let result = run(&raw, &sha256(&raw));
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    for (field, expected) in [
        ("expected_stage_uuid", "preflight-envelope-schema"),
        (
            "expected_development_stage_uuid",
            "development-stage-uuid-invalid",
        ),
        (
            "expected_source_pins",
            "qualified-source-code-pins-required",
        ),
        (
            "band_companion_base64",
            "band-companion-binding-incomplete-or-mismatch",
        ),
        (
            "development_receipt_base64",
            "confirmation-needs-sealed-development-pass",
        ),
    ] {
        let mut invalid = confirmation.clone();
        invalid.as_object_mut().unwrap().remove(field);
        let raw = serde_json::to_vec(&invalid).unwrap();
        let result = run(&raw, &sha256(&raw));
        assert!(!result.status.success(), "missing {field}");
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(stderr.contains(expected), "missing {field}: {stderr}");
    }
    let mut invalid = confirmation.clone();
    invalid["expected_source_pins"]["example"] = json!("c".repeat(64));
    let raw = serde_json::to_vec(&invalid).unwrap();
    let result = run(&raw, &sha256(&raw));
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("qualified-source-code-pin-mismatch"));
    let mut invalid = confirmation;
    let mut failed = receipt;
    failed["status"] = json!("failed");
    let failed = serde_json::to_vec(&failed).unwrap();
    invalid["development_receipt_base64"] = json!(STANDARD.encode(&failed));
    invalid["expected_development_receipt_sha256"] = json!(sha256(&failed));
    let raw = serde_json::to_vec(&invalid).unwrap();
    let result = run(&raw, &sha256(&raw));
    assert!(!result.status.success());
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("development-receipt-binding-mismatch")
    );
}
