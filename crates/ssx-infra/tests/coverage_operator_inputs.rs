//! Exercise the read-only operator input command against the checked-in prospective bundle.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

static SCRATCH_SEQUENCE: AtomicU64 = AtomicU64::new(0);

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
        let sequence = SCRATCH_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = root.join(format!(
            "ssx-operator-inputs-{}-{unique}-{sequence}",
            std::process::id(),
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

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn set_private_file_mode(path: &Path) {
    #[cfg(unix)]
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    #[cfg(not(unix))]
    let _ = path;
}

fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn git_file(root: &Path, revision: &str, path: &str) -> Vec<u8> {
    let object = format!("{revision}:{path}");
    let output = Command::new("git")
        .current_dir(root)
        .args(["show", &object])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "could not read pinned fixture {path}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

fn registered_config(scratch: &Scratch) -> (PathBuf, String, BTreeMap<String, PathBuf>) {
    let root = repository_root();
    let bundle = root.join(
        "docs/experiments/evidence/coverage-first-study/registered-2026-10-11-startup-amended",
    );
    let development = bundle.join("development");
    let registration_source = development.join("initial-registration.json");
    let registration_bytes = fs::read(&registration_source).unwrap();
    let registration_value: Value = serde_json::from_slice(&registration_bytes).unwrap();
    let mut artifact_paths = BTreeMap::from([
        (
            "answer_assessment_plan".to_string(),
            development.join("answer-assessment-plan-shell.json"),
        ),
        (
            "candidate_identity".to_string(),
            bundle.join("candidate-runtime-identity.json"),
        ),
        (
            "capture_plan".to_string(),
            development.join("capture-plan.json"),
        ),
        ("cohorts".to_string(), bundle.join("cohorts.json")),
        (
            "coverage_source".to_string(),
            root.join("scripts/intent_ranking_coverage.py"),
        ),
        ("dependency_lock".to_string(), root.join("uv.lock")),
        ("initial_registration".to_string(), registration_source),
        (
            "production_rerank_source".to_string(),
            root.join("slopsearx/rerank.py"),
        ),
        ("protocol".to_string(), bundle.join("protocol.json")),
        (
            "qualified_source_closure".to_string(),
            bundle.join("current-qualified-source-closure.json"),
        ),
        (
            "reference_manifest".to_string(),
            development.join("reference-manifest-shell.json"),
        ),
    ]);
    let pinned_revision = registration_value["source_revision"].as_str().unwrap();
    let inputs = scratch.0.join("inputs");
    fs::create_dir_all(&inputs).unwrap();
    for (name, path) in &mut artifact_paths {
        let bytes = match name.as_str() {
            "coverage_source" => {
                git_file(&root, pinned_revision, "scripts/intent_ranking_coverage.py")
            }
            "dependency_lock" => git_file(&root, pinned_revision, "uv.lock"),
            _ => fs::read(&*path).unwrap(),
        };
        let copy = inputs.join(name);
        fs::write(&copy, bytes).unwrap();
        *path = copy;
    }
    let paths = artifact_paths
        .iter()
        .map(|(key, path)| (key.clone(), json!(path.to_string_lossy())))
        .collect::<serde_json::Map<String, Value>>();
    let private_paths = [
        "answer_api_key",
        "candidate_operator_token",
        "selector_api_key",
    ]
    .into_iter()
    .map(|key| {
        (
            key.to_string(),
            json!(scratch.0.join(format!("{key}.secret")).to_string_lossy()),
        )
    })
    .collect::<serde_json::Map<String, Value>>();
    let directory_keys = [
        "answer_archive",
        "answer_results",
        "capture_receipts",
        "grader_handoff",
        "lease_root",
        "operator_handoff",
        "selector_archive",
        "selector_results",
        "stage_inventory",
    ];
    let directories = directory_keys
        .into_iter()
        .map(|key| {
            (
                key.to_string(),
                json!(scratch.0.join(key).to_string_lossy()),
            )
        })
        .collect::<serde_json::Map<String, Value>>();
    let stage_uuid = registration_value["stage_uuid"].as_str().unwrap();
    let revision = pinned_revision;
    let config = json!({
        "schema": "coverage-operator-stage-config/1",
        "stage_uuid": stage_uuid,
        "packet_stage_uuid": "b2069153-3141-45ba-8a82-d665b9045a5c",
        "stage_kind": "development",
        "source_revision": revision,
        "candidate_base_url": "https://candidate.example",
        "answer_endpoint": "https://model.example/v1/chat/completions",
        "initial_registration_sha256": sha256(&registration_bytes),
        "forbidden_stage_uuids": ["d0e32110-d6dc-4940-8956-ced5a74ddc41"],
        "paths": paths,
        "private_paths": private_paths,
        "directories": directories,
    });
    let config_bytes = serde_json::to_vec(&config).unwrap();
    let config_path = scratch.0.join("operator-config.json");
    fs::write(&config_path, config_bytes).unwrap();
    set_private_file_mode(&config_path);
    let pin = sha256(&fs::read(&config_path).unwrap());
    (config_path, pin, artifact_paths)
}

fn invoke(config: &Path, pin: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
        .args(["verify-operator-inputs", "--config"])
        .arg(config)
        .args(["--config-sha256", pin])
        .output()
        .unwrap()
}

#[cfg(unix)]
#[test]
fn verify_operator_inputs_real_registered_bundle_without_authority() {
    let scratch = Scratch::new();
    let (config, pin, artifacts) = registered_config(&scratch);
    let output = invoke(&config, &pin);
    assert!(
        output.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    let summary: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(summary["status"], "operator-inputs-inspected");
    assert_eq!(
        summary["scope"],
        "config-and-registered-input-pin-checks-only"
    );
    assert_eq!(summary["config_sha256"], pin);
    assert_eq!(
        summary["measured_artifact_sha256"]
            .as_object()
            .unwrap()
            .len(),
        artifacts.len()
    );
    for (name, path) in &artifacts {
        assert_eq!(
            summary["measured_artifact_sha256"][name],
            sha256(&fs::read(path).unwrap())
        );
    }
    let registration: Value =
        serde_json::from_slice(&fs::read(&artifacts["initial_registration"]).unwrap()).unwrap();
    assert_eq!(
        summary["initial_registration_sha256"],
        sha256(&fs::read(&artifacts["initial_registration"]).unwrap())
    );
    assert_eq!(registration["stage_kind"], "development");
    assert_ne!(summary["status"], "static-preflight-passed");
    assert_eq!(
        summary["measured_unbound_artifacts"],
        json!(["candidate_identity"])
    );
    assert!(
        summary["verified_pin_bindings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|value| value == "protocol.cohorts_sha256")
    );
    assert!(
        summary["verified_pin_bindings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|value| value == "registration.pins.capture_plan")
    );
    assert!(!scratch.0.join("stage_inventory").exists());
    assert!(!scratch.0.join("lease_root").exists());
}

#[cfg(unix)]
#[test]
fn verify_operator_inputs_refuses_config_and_registration_pin_drift() {
    let scratch = Scratch::new();
    let (config, pin, artifacts) = registered_config(&scratch);
    let wrong_config_pin = "0".repeat(64);
    let output = invoke(&config, &wrong_config_pin);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("operator-config-pin-mismatch"));
    assert!(output.stdout.is_empty());

    let registration = &artifacts["initial_registration"];
    let mut bytes = fs::read(registration).unwrap();
    bytes.push(b' ');
    fs::write(registration, bytes).unwrap();
    let output = invoke(&config, &pin);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("operator-registration-pin-mismatch"));
    assert!(output.stdout.is_empty());
}

#[cfg(unix)]
#[test]
fn verify_operator_inputs_refuses_noncanonical_config_and_missing_artifact() {
    let scratch = Scratch::new();
    let (config, _pin, _artifacts) = registered_config(&scratch);
    let config_value: Value = serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
    let pretty = serde_json::to_vec_pretty(&config_value).unwrap();
    fs::write(&config, &pretty).unwrap();
    set_private_file_mode(&config);
    let output = invoke(&config, &sha256(&pretty));
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("operator-config-not-canonical"));
    assert!(output.stdout.is_empty());

    // Restore a canonical input, then remove one real referenced artifact.
    let (config, pin, artifacts) = registered_config(&scratch);
    fs::remove_file(&artifacts["capture_plan"]).unwrap();
    let output = invoke(&config, &pin);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("operator-input-file-unavailable"));
    assert!(output.stdout.is_empty());
    assert!(
        !String::from_utf8_lossy(&output.stderr).contains(&scratch.0.to_string_lossy().to_string())
    );
}

#[cfg(unix)]
#[test]
fn verify_operator_inputs_refuses_tampered_registered_cohort() {
    let scratch = Scratch::new();
    let (config, pin, artifacts) = registered_config(&scratch);
    let cohort_path = &artifacts["cohorts"];
    let mut cohort_bytes = fs::read(cohort_path).unwrap();
    cohort_bytes.push(b' ');
    fs::write(cohort_path, cohort_bytes).unwrap();
    let output = invoke(&config, &pin);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("operator-protocol-cohort-pin-mismatch")
    );
    assert!(output.stdout.is_empty());
}

#[cfg(unix)]
#[test]
fn verify_operator_inputs_refuses_nonprivate_config_and_symlink() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let scratch = Scratch::new();
    let (config, pin, artifacts) = registered_config(&scratch);
    fs::set_permissions(&config, fs::Permissions::from_mode(0o644)).unwrap();
    let output = invoke(&config, &pin);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("operator-config-file-not-private"));
    assert!(output.stdout.is_empty());

    set_private_file_mode(&config);
    let linked = scratch.0.join("operator-config-link.json");
    symlink(&config, &linked).unwrap();
    let output = invoke(&linked, &pin);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("operator-input-file-invalid"));
    assert!(output.stdout.is_empty());

    let cohort_path = &artifacts["cohorts"];
    fs::remove_file(cohort_path).unwrap();
    let repository_cohorts = repository_root().join(
        "docs/experiments/evidence/coverage-first-study/registered-2026-10-11-startup-amended/cohorts.json",
    );
    symlink(repository_cohorts, cohort_path).unwrap();
    let output = invoke(&config, &pin);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("operator-input-file-invalid"));
    assert!(output.stdout.is_empty());
}

fn add_nested_duplicate(bytes: &[u8], object_marker: &str) -> Vec<u8> {
    let source = std::str::from_utf8(bytes).unwrap();
    let key = format!("\"{object_marker}\"");
    let key_end = source.find(&key).unwrap() + key.len();
    let colon = source[key_end..].find(':').unwrap() + key_end;
    let object_start = source[colon + 1..].find('{').unwrap() + colon + 1;
    let mut mutated = source.to_string();
    mutated.insert_str(
        object_start + 1,
        "\"duplicate_probe\":0,\"duplicate_probe\":1,",
    );
    mutated.into_bytes()
}

fn repin_config_to_registration(config: &Path, registration: &Path) -> String {
    let mut value: Value = serde_json::from_slice(&fs::read(config).unwrap()).unwrap();
    value["initial_registration_sha256"] = json!(sha256(&fs::read(registration).unwrap()));
    let bytes = serde_json::to_vec(&value).unwrap();
    fs::write(config, &bytes).unwrap();
    set_private_file_mode(config);
    sha256(&bytes)
}

fn update_registration_pin(registration: &Path, name: &str, pin: &str) {
    let mut value: Value = serde_json::from_slice(&fs::read(registration).unwrap()).unwrap();
    value["pins"][name] = json!(pin);
    fs::write(registration, serde_json::to_vec(&value).unwrap()).unwrap();
}

#[cfg(unix)]
#[test]
fn verify_operator_inputs_refuses_nested_duplicate_keys_in_each_registered_document() {
    for (artifact_name, nested_object, expected_error) in [
        (
            "initial_registration",
            "pins",
            "operator-registration-json-invalid",
        ),
        ("protocol", "capture", "operator-protocol-json-invalid"),
        (
            "qualified_source_closure",
            "material_pins",
            "operator-source-closure-json-invalid",
        ),
    ] {
        let scratch = Scratch::new();
        let (config, _, artifacts) = registered_config(&scratch);
        let registration = &artifacts["initial_registration"];
        let artifact = &artifacts[artifact_name];
        let mutated = add_nested_duplicate(&fs::read(artifact).unwrap(), nested_object);
        fs::write(artifact, &mutated).unwrap();
        if artifact_name != "initial_registration" {
            update_registration_pin(registration, artifact_name, &sha256(&mutated));
        }
        let pin = repin_config_to_registration(&config, registration);
        let output = invoke(&config, &pin);
        assert!(
            !output.status.success(),
            "{artifact_name} unexpectedly passed"
        );
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(expected_error),
            "{artifact_name}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stdout.is_empty());
    }
}

#[cfg(not(unix))]
#[test]
fn verify_operator_inputs_refuses_private_config_without_platform_guarantees() {
    let scratch = Scratch::new();
    let (config, pin, _) = registered_config(&scratch);
    let output = invoke(&config, &pin);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("operator-config-private-file-validation-unavailable")
    );
    assert!(output.stdout.is_empty());
}

#[test]
fn verify_operator_inputs_help_lists_command_once() {
    let output = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
        .arg("--help")
        .output()
        .unwrap();
    assert!(output.status.success());
    let help = String::from_utf8(output.stdout).unwrap();
    assert_eq!(
        help.matches(
            "ssx-coverage-replay verify-operator-inputs --config PATH --config-sha256 SHA256"
        )
        .count(),
        1
    );
}
