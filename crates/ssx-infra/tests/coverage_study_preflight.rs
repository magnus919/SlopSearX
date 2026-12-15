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

fn reseal_material(input: &mut Value, material: &str, changed: &[u8]) {
    let pin = sha256(changed);
    input["materials_base64"][material] = json!(STANDARD.encode(changed));
    input["expected_pins"][material] = json!(pin);
    if material == "capture_plan" || material == "acquisition_plan" {
        input[format!("{material}_base64")] = json!(STANDARD.encode(changed));
    }
    let registration = STANDARD
        .decode(input["registration_base64"].as_str().unwrap())
        .unwrap();
    let mut registration: Value = serde_json::from_slice(&registration).unwrap();
    registration["pins"][material] = json!(pin);
    let registration = serde_json::to_vec(&registration).unwrap();
    input["registration_base64"] = json!(STANDARD.encode(&registration));
    input["expected_registration_sha256"] = json!(sha256(&registration));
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
}
