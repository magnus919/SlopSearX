//! Exercise the read-only operator input command against the checked-in prospective bundle.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

#[path = "support/test_temp_root.rs"]
mod test_temp_root;
use test_temp_root::configured_scratch_root;

#[cfg(target_os = "linux")]
#[path = "coverage_operator_positive/mod.rs"]
mod positive;

static SCRATCH_SEQUENCE: AtomicU64 = AtomicU64::new(0);
const LEGACY_COMPACT_ACQUISITION_PLAN_SHA256: &str =
    "ba891f165859d7262ae3e691c8fe9512755ee06039524b5dc159c5dbd218fb51";

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let root = configured_scratch_root(std::env::var_os("SLOPSEARX_TEST_TEMP_ROOT"))
            .expect("configure SLOPSEARX_TEST_TEMP_ROOT for this test run");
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

#[test]
fn scratch_root_requires_explicit_nonempty_configuration() {
    assert!(configured_scratch_root(None).is_err());
    assert!(configured_scratch_root(Some(std::ffi::OsString::new())).is_err());
    assert!(configured_scratch_root(Some("relative-root".into())).is_err());
    let current = std::env::current_dir().unwrap();
    assert_eq!(
        configured_scratch_root(Some(current.clone().into_os_string())).unwrap(),
        current
    );
    let missing = current.join(format!("missing-test-root-{}", std::process::id()));
    assert!(configured_scratch_root(Some(missing.into_os_string())).is_err());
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

#[test]
fn operator_frozen_data_matches_approved_legacy_sources_and_registered_artifact_bytes() {
    const DATA_SHA256: &str = "07d7ca260c918ce971a086c593b6d3f6e73ae9ccb6f9fc8320ddc3f73d67f83d";
    const LEGACY_RESOLVERS: &[(&str, &str)] = &[
        (
            "scripts/coverage_band_companion.py",
            "64d1603575a2c948f64649a810db90784d5b54ba2d6882b45a6dc299d35463fd",
        ),
        (
            "scripts/coverage_study_acquire.py",
            "efd5f2a8672befc7d269316acb4b40ebcbe70595562ce864ebb958f2016e52ac",
        ),
        (
            "scripts/coverage_operator_runner.py",
            "649b8cfee99cb25e88042d6bb7d5840de7a86e44d6a68b26513f997df6009324",
        ),
    ];
    let root = repository_root();
    let data_bytes = fs::read(
        root.join("crates/ssx-infra/src/bin/ssx-coverage-replay/operator_frozen_data.json"),
    )
    .unwrap();
    assert_eq!(sha256(&data_bytes), DATA_SHA256);
    let data: Value = serde_json::from_slice(&data_bytes).unwrap();
    assert_eq!(data["schema"], "slopsearx-operator-frozen-data/1");
    assert_eq!(data["qualified_source_pins"].as_array().unwrap().len(), 16);
    assert_eq!(
        data["saved_corpus_source_pin_additions"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    for (path, expected) in LEGACY_RESOLVERS {
        assert_eq!(
            sha256(&fs::read(root.join(path)).unwrap()),
            *expected,
            "{path}"
        );
    }

    let material_rows = data["frozen_v4_materials"].as_array().unwrap();
    let mut material_names: Vec<_> = material_rows
        .iter()
        .map(|row| row["material_set"].as_str().unwrap())
        .collect();
    material_names.sort_unstable();
    assert_eq!(
        material_names,
        [
            "input-corrected-method-materials",
            "research-task-use-method-materials"
        ]
    );
    let evidence = root.join("docs/experiments/evidence/coverage-first-study");
    for row in material_rows {
        let name = row["material_set"].as_str().unwrap();
        let materials = evidence.join(name);
        let protocol_bytes = fs::read(materials.join("protocol.json")).unwrap();
        let cohorts_bytes = fs::read(materials.join("cohorts.json")).unwrap();
        let companion_bytes = fs::read(materials.join("band-companion-contract.json")).unwrap();
        assert_eq!(
            sha256(&protocol_bytes),
            row["protocol_sha256"],
            "{name}/protocol.json"
        );
        assert_eq!(
            sha256(&cohorts_bytes),
            row["cohorts_sha256"],
            "{name}/cohorts.json"
        );
        assert_eq!(
            sha256(&companion_bytes),
            row["companion_sha256"],
            "{name}/band-companion-contract.json"
        );
        let protocol: Value = serde_json::from_slice(&protocol_bytes).unwrap();
        assert_eq!(
            protocol["acquisition"],
            data["frozen_v4_acquisition_profile"]
        );
    }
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
    invoke_with_checkout(config, pin, None)
}

fn invoke_with_checkout(config: &Path, pin: &str, checkout: Option<&Path>) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"));
    command
        .args(["verify-operator-inputs", "--config"])
        .arg(config)
        .args(["--config-sha256", pin]);
    if let Some(checkout) = checkout {
        command.arg("--checkout").arg(checkout);
    }
    command.output().unwrap()
}

#[cfg(unix)]
#[test]
fn inspect_saved_origin_cli_refuses_missing_and_substituted_public_archive() {
    let scratch = Scratch::new();
    let missing_collection = scratch.0.join("missing-registered-origin-collection");
    let missing_capture = scratch.0.join("missing-registered-origin-capture");
    let missing = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
        .args(["inspect-saved-origin"])
        .arg(&missing_collection)
        .arg(&missing_capture)
        .output()
        .unwrap();
    assert!(!missing.status.success());
    assert!(missing.stdout.is_empty());

    let collection = scratch.0.join("substituted-origin-collection");
    let capture = scratch.0.join("substituted-origin-capture");
    fs::create_dir(&collection).unwrap();
    fs::create_dir(&capture).unwrap();
    fs::set_permissions(&collection, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(&capture, fs::Permissions::from_mode(0o700)).unwrap();
    let collection_file = collection.join("substituted-pool.json");
    let capture_file = capture.join("substituted-inventory.json");
    fs::write(&collection_file, b"not the registered saved origin\n").unwrap();
    fs::write(&capture_file, b"{}\n").unwrap();
    set_private_file_mode(&collection_file);
    set_private_file_mode(&capture_file);
    let substituted = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
        .args(["inspect-saved-origin"])
        .arg(&collection)
        .arg(&capture)
        .output()
        .unwrap();
    assert!(!substituted.status.success());
    assert!(substituted.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&substituted.stderr)
            .contains("saved corpus package digest mismatch")
    );
}

#[test]
fn dispatch_registered_selector_route_refuses_malformed_wire_before_authority_or_network() {
    let scratch = Scratch::new();
    let lease = scratch.0.join("lease");
    fs::create_dir(&lease).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"));
    command
        .arg("dispatch-registered-selector")
        .arg(&lease)
        .current_dir(&scratch.0)
        .env_clear()
        .env("LANG", "C.UTF-8");
    #[cfg(target_os = "linux")]
    command.stdin(Stdio::piped());
    #[cfg(not(target_os = "linux"))]
    command.stdin(Stdio::null());
    let stdout_path = scratch.0.join("child.stdout");
    let stderr_path = scratch.0.join("child.stderr");
    command
        .stdout(Stdio::from(fs::File::create(&stdout_path).unwrap()))
        .stderr(Stdio::from(fs::File::create(&stderr_path).unwrap()));
    let mut child = command.spawn().unwrap();
    #[cfg(target_os = "linux")]
    {
        use std::io::Write;
        child
            .stdin
            .take()
            .unwrap()
            .write_all(b"{\"permit_json\":\"{}\"}")
            .unwrap();
    }

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if child.try_wait().unwrap().is_some() {
            break;
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("selector route refusal exceeded its bounded timeout");
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let status = child.wait().unwrap();
    assert!(!status.success());
    assert!(fs::read(&stdout_path).unwrap().is_empty());
    let stderr = fs::read_to_string(&stderr_path).unwrap();
    #[cfg(target_os = "linux")]
    assert!(stderr.contains("invalid selector wire input"), "{stderr}");
    #[cfg(not(target_os = "linux"))]
    {
        assert!(stderr.contains("Usage: ssx-coverage-replay"), "{stderr}");
        assert!(!stderr.contains("invalid selector wire input"));
    }
    assert_eq!(fs::read_dir(&lease).unwrap().count(), 0);
}

#[cfg(unix)]
fn inspect_guarded_driver(config: &Path, pin: &str, checkout: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
        .args(["guarded-driver", "inspect", "--config"])
        .arg(config)
        .args(["--config-sha256", pin, "--checkout"])
        .arg(checkout)
        .output()
        .unwrap()
}

#[cfg(unix)]
fn git_fixture(root: &Path, args: &[&str]) -> Output {
    let output = Command::new("git")
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_AUTHOR_DATE", "2000-01-01T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2000-01-01T00:00:00Z")
        .arg("--no-pager")
        .arg("-c")
        .arg("core.hooksPath=/dev/null")
        .arg("-c")
        .arg("core.fsmonitor=false")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "Git scratch fixture failed for {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

#[cfg(unix)]
fn synthetic_checkout(
    config_path: &Path,
    artifacts: &BTreeMap<String, PathBuf>,
    scratch: &Scratch,
) -> (PathBuf, String) {
    let checkout = scratch.0.join("source-checkout");
    fs::create_dir(&checkout).unwrap();
    git_fixture(&checkout, &["init", "--quiet"]);
    git_fixture(&checkout, &["config", "user.name", "Checkout Fixture"]);
    git_fixture(
        &checkout,
        &["config", "user.email", "checkout-fixture@example.invalid"],
    );
    for (name, relative) in [
        ("coverage_source", "scripts/intent_ranking_coverage.py"),
        ("production_rerank_source", "slopsearx/rerank.py"),
        ("dependency_lock", "uv.lock"),
    ] {
        let target = checkout.join(relative);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::copy(&artifacts[name], &target).unwrap();
    }
    fs::write(
        checkout.join("filter-probe.py"),
        b"tracked unrelated filter probe\n",
    )
    .unwrap();
    git_fixture(&checkout, &["add", "--", "."]);
    git_fixture(
        &checkout,
        &["commit", "--quiet", "-m", "registered checkout fixture"],
    );
    let revision = String::from_utf8_lossy(&git_fixture(&checkout, &["rev-parse", "HEAD"]).stdout)
        .trim()
        .to_string();

    let closure_path = &artifacts["qualified_source_closure"];
    let mut closure: Value = serde_json::from_slice(&fs::read(closure_path).unwrap()).unwrap();
    closure["source_revision"] = json!(revision);
    for name in [
        "coverage_source",
        "production_rerank_source",
        "dependency_lock",
    ] {
        closure["material_pins"][name] = json!(sha256(
            &fs::read(checkout.join(match name {
                "coverage_source" => "scripts/intent_ranking_coverage.py",
                "production_rerank_source" => "slopsearx/rerank.py",
                "dependency_lock" => "uv.lock",
                _ => unreachable!(),
            }))
            .unwrap()
        ));
    }
    let closure_bytes = serde_json::to_vec(&closure).unwrap();
    fs::write(closure_path, &closure_bytes).unwrap();

    let registration_path = &artifacts["initial_registration"];
    let mut registration: Value =
        serde_json::from_slice(&fs::read(registration_path).unwrap()).unwrap();
    registration["source_revision"] = json!(revision);
    registration["pins"]["qualified_source_closure"] = json!(sha256(&closure_bytes));
    for name in [
        "coverage_source",
        "production_rerank_source",
        "dependency_lock",
    ] {
        registration["pins"][name] = closure["material_pins"][name].clone();
    }
    let registration_bytes = serde_json::to_vec(&registration).unwrap();
    fs::write(registration_path, &registration_bytes).unwrap();

    let mut config: Value = serde_json::from_slice(&fs::read(config_path).unwrap()).unwrap();
    config["source_revision"] = json!(revision);
    config["initial_registration_sha256"] = json!(sha256(&registration_bytes));
    for (name, relative) in [
        ("coverage_source", "scripts/intent_ranking_coverage.py"),
        ("production_rerank_source", "slopsearx/rerank.py"),
        ("dependency_lock", "uv.lock"),
    ] {
        config["paths"][name] = json!(checkout.join(relative).to_string_lossy());
    }
    let config_bytes = serde_json::to_vec(&config).unwrap();
    fs::write(config_path, &config_bytes).unwrap();
    set_private_file_mode(config_path);
    (checkout, sha256(&config_bytes))
}

#[cfg(unix)]
fn synthetic_frozen_checkout(
    config_path: &Path,
    artifacts: &BTreeMap<String, PathBuf>,
    scratch: &Scratch,
) -> (PathBuf, String) {
    let root = repository_root();
    let checkout = scratch.0.join("frozen-source-checkout");
    fs::create_dir(&checkout).unwrap();
    git_fixture(&checkout, &["init", "--quiet"]);
    git_fixture(
        &checkout,
        &["config", "user.name", "Frozen Checkout Fixture"],
    );
    git_fixture(
        &checkout,
        &["config", "user.email", "frozen-checkout@example.invalid"],
    );
    for (name, relative) in [
        ("coverage_source", "scripts/intent_ranking_coverage.py"),
        ("production_rerank_source", FROZEN_RERANK_PATH),
        ("dependency_lock", "uv.lock"),
        ("current_rerank_fixture", "slopsearx/rerank.py"),
    ] {
        let target = checkout.join(relative);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        if name == "current_rerank_fixture" {
            fs::copy(root.join(relative), &target).unwrap();
        } else {
            fs::copy(&artifacts[name], &target).unwrap();
        }
    }
    for (_, relative) in qualified_source_files() {
        let target = checkout.join(&relative);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::copy(root.join(relative), &target).unwrap();
    }
    git_fixture(&checkout, &["add", "--", "."]);
    git_fixture(
        &checkout,
        &[
            "commit",
            "--quiet",
            "-m",
            "frozen registered source fixture",
        ],
    );
    let revision = String::from_utf8_lossy(&git_fixture(&checkout, &["rev-parse", "HEAD"]).stdout)
        .trim()
        .to_string();

    let closure_path = &artifacts["qualified_source_closure"];
    let mut closure: Value = serde_json::from_slice(&fs::read(closure_path).unwrap()).unwrap();
    closure["source_revision"] = json!(revision);
    for (name, relative) in [
        ("coverage_source", "scripts/intent_ranking_coverage.py"),
        ("production_rerank_source", FROZEN_RERANK_PATH),
        ("dependency_lock", "uv.lock"),
    ] {
        closure["material_pins"][name] = json!(sha256(&fs::read(checkout.join(relative)).unwrap()));
    }
    for (name, relative) in qualified_source_files() {
        closure["source_pins"][name.as_str()] =
            json!(sha256(&fs::read(checkout.join(relative)).unwrap()));
    }
    let closure_bytes = serde_json::to_vec(&closure).unwrap();
    fs::write(closure_path, &closure_bytes).unwrap();

    let registration_path = &artifacts["initial_registration"];
    let mut registration: Value =
        serde_json::from_slice(&fs::read(registration_path).unwrap()).unwrap();
    registration["source_revision"] = json!(revision);
    registration["pins"]["qualified_source_closure"] = json!(sha256(&closure_bytes));
    for name in [
        "coverage_source",
        "production_rerank_source",
        "dependency_lock",
    ] {
        registration["pins"][name] = closure["material_pins"][name].clone();
    }
    let registration_bytes = serde_json::to_vec(&registration).unwrap();
    fs::write(registration_path, &registration_bytes).unwrap();

    let mut config: Value = serde_json::from_slice(&fs::read(config_path).unwrap()).unwrap();
    config["source_revision"] = json!(revision);
    config["initial_registration_sha256"] = json!(sha256(&registration_bytes));
    for (name, relative) in [
        ("coverage_source", "scripts/intent_ranking_coverage.py"),
        ("production_rerank_source", FROZEN_RERANK_PATH),
        ("dependency_lock", "uv.lock"),
    ] {
        config["paths"][name] = json!(checkout.join(relative).to_string_lossy());
    }
    let config_bytes = serde_json::to_vec(&config).unwrap();
    fs::write(config_path, &config_bytes).unwrap();
    set_private_file_mode(config_path);
    (checkout, sha256(&config_bytes))
}

#[cfg(unix)]
#[test]
fn verify_operator_inputs_refuses_historical_noncanonical_candidate_identity() {
    let scratch = Scratch::new();
    let (config, pin, _artifacts) = registered_config(&scratch);
    let output = invoke(&config, &pin);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("operator-candidate-identity-invalid")
    );
    assert!(output.stdout.is_empty());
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

fn canonicalize_candidate_identity(path: &Path) {
    let value: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let mut bytes = serde_json::to_vec(&value).unwrap();
    bytes.push(b'\n');
    fs::write(path, bytes).unwrap();
}

fn repin_synthetic_acquisition_plan(config: &Path, registration: &Path) -> String {
    update_registration_pin(
        registration,
        "acquisition_plan",
        LEGACY_COMPACT_ACQUISITION_PLAN_SHA256,
    );
    repin_config_to_registration(config, registration)
}

fn synthetic_registered_config(scratch: &Scratch) -> (PathBuf, String, BTreeMap<String, PathBuf>) {
    let (config, _, artifacts) = registered_config(scratch);
    canonicalize_candidate_identity(&artifacts["candidate_identity"]);
    let pin = repin_synthetic_acquisition_plan(&config, &artifacts["initial_registration"]);
    (config, pin, artifacts)
}

#[cfg(unix)]
const FROZEN_RERANK_PATH: &str =
    "docs/experiments/evidence/coverage-first-study/w0-rerank-v1.py.txt";

#[cfg(unix)]
fn qualified_source_files() -> Vec<(String, String)> {
    let data = operator_frozen_data_fixture();
    data["qualified_source_pins"]
        .as_array()
        .unwrap()
        .iter()
        .map(|pin| {
            (
                pin["name"].as_str().unwrap().to_owned(),
                pin["path"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

#[cfg(unix)]
fn operator_frozen_data_fixture() -> Value {
    serde_json::from_str(include_str!(
        "../src/bin/ssx-coverage-replay/operator_frozen_data.json"
    ))
    .unwrap()
}

#[cfg(unix)]
fn registered_frozen_material_pin(material_set: &str, field: &str) -> String {
    operator_frozen_data_fixture()["frozen_v4_materials"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["material_set"] == material_set)
        .and_then(|row| row[field].as_str())
        .unwrap_or_else(|| panic!("unrecognized registered frozen material {material_set}/{field}"))
        .to_owned()
}

#[cfg(unix)]
fn fresh_synthetic_stage_uuid() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let counter = SCRATCH_SEQUENCE.fetch_add(1, Ordering::Relaxed) as u128;
    let value = nanos ^ (u128::from(std::process::id()) << 64) ^ counter;
    let mut raw = format!("{value:032x}").into_bytes();
    raw[12] = b'4';
    raw[16] = b'8';
    let raw = String::from_utf8(raw).unwrap();
    format!(
        "{}-{}-{}-{}-{}",
        &raw[..8],
        &raw[8..12],
        &raw[12..16],
        &raw[16..20],
        &raw[20..]
    )
}

#[cfg(unix)]
fn registered_frozen_v4_config(
    scratch: &Scratch,
    stage_kind: &str,
) -> (PathBuf, String, BTreeMap<String, PathBuf>) {
    registered_frozen_v4_config_from_material_sets(
        scratch,
        stage_kind,
        "research-task-use-method-materials",
        "research-task-use-method-materials",
        "research-task-use-method-materials",
    )
}

#[cfg(unix)]
fn registered_frozen_v4_config_from_material_sets(
    scratch: &Scratch,
    stage_kind: &str,
    protocol_material_set: &str,
    cohorts_material_set: &str,
    companion_material_set: &str,
) -> (PathBuf, String, BTreeMap<String, PathBuf>) {
    let root = repository_root();
    let evidence = root.join("docs/experiments/evidence/coverage-first-study");
    let protocol_materials = evidence.join(protocol_material_set);
    let cohorts_materials = evidence.join(cohorts_material_set);
    let companion_materials = evidence.join(companion_material_set);
    let stage = evidence
        .join("prospective-2026-10-13-band-companion-v3")
        .join(stage_kind);
    let (config_path, _, mut artifacts) = registered_config(scratch);
    let mut config: Value = serde_json::from_slice(&fs::read(&config_path).unwrap()).unwrap();
    let fixture_registration = stage.join("initial-registration.json");
    let mut registration: Value =
        serde_json::from_slice(&fs::read(fixture_registration).unwrap()).unwrap();
    let stage_uuid = fresh_synthetic_stage_uuid();
    let source_revision =
        String::from_utf8_lossy(&git_fixture(&root, &["rev-parse", "HEAD"]).stdout)
            .trim()
            .to_string();

    let inputs = scratch.0.join("frozen-inputs");
    fs::create_dir_all(&inputs).unwrap();
    let fixture_paths = [
        ("protocol", protocol_materials.join("protocol.json")),
        ("cohorts", cohorts_materials.join("cohorts.json")),
        (
            "band_companion",
            companion_materials.join("band-companion-contract.json"),
        ),
        (
            "candidate_identity",
            evidence
                .join("prospective-2026-10-13-band-companion-v3")
                .join("candidate-runtime-identity.json"),
        ),
        (
            "reference_manifest",
            stage.join("reference-manifest-shell.json"),
        ),
        (
            "answer_assessment_plan",
            stage.join("answer-assessment-plan-shell.json"),
        ),
        ("capture_plan", stage.join("capture-plan.json")),
    ];
    for (name, source) in fixture_paths {
        let target = inputs.join(name);
        let mut bytes = fs::read(source).unwrap();
        if name == "candidate_identity" {
            let value: Value = serde_json::from_slice(&bytes).unwrap();
            bytes = serde_json::to_vec(&value).unwrap();
            bytes.push(b'\n');
        } else if name == "protocol" {
            let expected = registered_frozen_material_pin(protocol_material_set, "protocol_sha256");
            assert_eq!(sha256(&bytes), expected);
        } else if name == "cohorts" {
            let expected = registered_frozen_material_pin(cohorts_material_set, "cohorts_sha256");
            assert_eq!(sha256(&bytes), expected);
        } else if name == "band_companion" {
            let expected =
                registered_frozen_material_pin(companion_material_set, "companion_sha256");
            assert_eq!(sha256(&bytes), expected);
        } else if matches!(
            name,
            "reference_manifest" | "answer_assessment_plan" | "capture_plan"
        ) {
            let mut value: Value = serde_json::from_slice(&bytes).unwrap();
            value["stage_uuid"] = json!(stage_uuid);
            if name == "capture_plan" {
                let cohorts: Value = serde_json::from_slice(
                    &fs::read(cohorts_materials.join("cohorts.json")).unwrap(),
                )
                .unwrap();
                let stage_row = cohorts["stages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|row| row["stage"] == stage_kind)
                    .unwrap();
                let ids = stage_row["research_cases"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|row| row["task_id"].clone())
                    .chain(
                        stage_row["navigation_targets"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|row| row["target_id"].clone()),
                    )
                    .collect::<Vec<_>>();
                for (row, id) in value["tasks"].as_array_mut().unwrap().iter_mut().zip(ids) {
                    row["task_id"] = id;
                }
            }
            bytes = serde_json::to_vec(&value).unwrap();
        }
        fs::write(&target, bytes).unwrap();
        artifacts.insert(name.to_string(), target);
    }
    let coverage_source = root.join("scripts/intent_ranking_coverage.py");
    let rerank_source = evidence.join("w0-rerank-v1.py.txt");
    let dependency_lock = root.join("uv.lock");
    artifacts.insert("coverage_source".to_string(), coverage_source.clone());
    artifacts.insert(
        "production_rerank_source".to_string(),
        rerank_source.clone(),
    );
    artifacts.insert("dependency_lock".to_string(), dependency_lock.clone());

    let protocol_bytes = fs::read(&artifacts["protocol"]).unwrap();
    let cohorts_bytes = fs::read(&artifacts["cohorts"]).unwrap();
    let companion_bytes = fs::read(&artifacts["band_companion"]).unwrap();
    let source_pins = qualified_source_files()
        .into_iter()
        .map(|(name, relative)| (name, json!(sha256(&fs::read(root.join(relative)).unwrap()))))
        .collect::<serde_json::Map<String, Value>>();
    let closure = json!({
        "schema": "coverage-study-qualified-source-closure/2",
        "source_revision": source_revision,
        "material_pins": {
            "coverage_source": sha256(&fs::read(&coverage_source).unwrap()),
            "production_rerank_source": sha256(&fs::read(&rerank_source).unwrap()),
            "dependency_lock": sha256(&fs::read(&dependency_lock).unwrap()),
            "band_companion": sha256(&companion_bytes),
        },
        "source_pins": source_pins,
    });
    let closure_path = inputs.join("qualified_source_closure");
    let closure_bytes = serde_json::to_vec(&closure).unwrap();
    fs::write(&closure_path, &closure_bytes).unwrap();
    artifacts.insert("qualified_source_closure".to_string(), closure_path);

    let cohorts: Value = serde_json::from_slice(&cohorts_bytes).unwrap();
    let stage_row = cohorts["stages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["stage"] == stage_kind)
        .unwrap();
    let mut task_ids = stage_row["research_cases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["task_id"].clone())
        .chain(
            stage_row["navigation_targets"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row["target_id"].clone()),
        )
        .collect::<Vec<_>>();
    let mut acquisition_tasks = Vec::with_capacity(task_ids.len());
    for row in stage_row["research_cases"].as_array().unwrap() {
        let engines = row["pool_plan"]["engines"].as_array().unwrap();
        let engine_calls = ["wikipedia", "arxiv", "github", "openalex"]
            .into_iter()
            .map(|engine| {
                let count = if engines.iter().any(|value| value == engine) {
                    if engine == "wikipedia" { 2 } else { 1 }
                } else {
                    0
                };
                (engine.to_string(), json!(count))
            })
            .collect::<serde_json::Map<_, _>>();
        acquisition_tasks.push(json!({"task_id": row["task_id"], "engine_calls": engine_calls}));
    }
    for row in stage_row["navigation_targets"].as_array().unwrap() {
        acquisition_tasks.push(json!({
            "task_id": row["target_id"],
            "engine_calls": {"wikipedia": 0, "arxiv": 0, "github": 1, "openalex": 0}
        }));
    }
    let acquisition_plan = serde_json::to_vec(&json!({
        "schema": "coverage-study-acquisition-plan/1",
        "stage_uuid": stage_uuid,
        "tasks": acquisition_tasks,
    }))
    .unwrap();
    let capture_bytes = fs::read(&artifacts["capture_plan"]).unwrap();
    let coverage_bytes = fs::read(&coverage_source).unwrap();
    let rerank_bytes = fs::read(&rerank_source).unwrap();
    let dependency_bytes = fs::read(&dependency_lock).unwrap();
    let reference_bytes = fs::read(&artifacts["reference_manifest"]).unwrap();
    let answer_bytes = fs::read(&artifacts["answer_assessment_plan"]).unwrap();
    let static_pins = [
        ("protocol", protocol_bytes.as_slice()),
        ("qualified_source_closure", closure_bytes.as_slice()),
        ("coverage_source", coverage_bytes.as_slice()),
        ("production_rerank_source", rerank_bytes.as_slice()),
        ("dependency_lock", dependency_bytes.as_slice()),
        ("reference_manifest", reference_bytes.as_slice()),
        ("answer_assessment_plan", answer_bytes.as_slice()),
        ("acquisition_plan", acquisition_plan.as_slice()),
        ("capture_plan", capture_bytes.as_slice()),
    ];
    let mut pins = serde_json::Map::new();
    for (name, bytes) in static_pins {
        pins.insert(name.to_string(), json!(sha256(bytes)));
    }
    pins.insert("task_input_manifest".to_string(), json!("b".repeat(64)));
    pins.insert("source_capture_manifest".to_string(), json!("c".repeat(64)));
    registration["stage_uuid"] = json!(stage_uuid);
    registration["stage_kind"] = json!(stage_kind);
    registration["source_revision"] = json!(source_revision);
    registration["pins"] = Value::Object(pins);
    registration["task_ids"] = Value::Array(std::mem::take(&mut task_ids));
    registration["band_companion_sha256"] = json!(sha256(&companion_bytes));
    let registration_bytes = serde_json::to_vec(&registration).unwrap();
    fs::write(&artifacts["initial_registration"], &registration_bytes).unwrap();

    config["stage_uuid"] = json!(stage_uuid);
    config["stage_kind"] = json!(stage_kind);
    config["source_revision"] = json!(source_revision);
    config["initial_registration_sha256"] = json!(sha256(&registration_bytes));
    let paths = config["paths"].as_object_mut().unwrap();
    for name in [
        "coverage_source",
        "production_rerank_source",
        "dependency_lock",
    ] {
        paths.insert(name.to_string(), json!(artifacts[name].to_string_lossy()));
    }
    paths.insert(
        "band_companion".to_string(),
        json!(artifacts["band_companion"].to_string_lossy()),
    );
    for name in [
        "protocol",
        "cohorts",
        "qualified_source_closure",
        "candidate_identity",
        "reference_manifest",
        "answer_assessment_plan",
        "capture_plan",
        "initial_registration",
    ] {
        paths.insert(name.to_string(), json!(artifacts[name].to_string_lossy()));
    }
    let config_bytes = serde_json::to_vec(&config).unwrap();
    fs::write(&config_path, &config_bytes).unwrap();
    set_private_file_mode(&config_path);
    (config_path, sha256(&config_bytes), artifacts)
}

#[cfg(unix)]
#[test]
fn verify_operator_inputs_refuses_malformed_or_per_stage_input_modes() {
    let scratch = Scratch::new();
    let (config, _pin, artifacts) = synthetic_registered_config(&scratch);
    let protocol_path = &artifacts["protocol"];
    let mut protocol: Value = serde_json::from_slice(&fs::read(protocol_path).unwrap()).unwrap();
    protocol["pool_input_mode"] = json!("live-acquisition/1");
    protocol["pool_input_mode_by_stage"] = Value::Null;
    let bytes = serde_json::to_vec(&protocol).unwrap();
    fs::write(protocol_path, &bytes).unwrap();
    let registration_path = &artifacts["initial_registration"];
    update_registration_pin(registration_path, "protocol", &sha256(&bytes));
    let pin = repin_config_to_registration(&config, registration_path);
    let output = invoke(&config, &pin);
    assert!(
        output.status.success(),
        "explicit live input mode rejected: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    for (mutation, expected_error) in [
        (
            "incomplete-stage-map",
            "operator-plan-input-mode-not-supported",
        ),
        (
            "malformed-stage-map",
            "operator-plan-input-mode-not-supported",
        ),
        (
            "malformed-global-mode",
            "operator-protocol-input-mode-invalid",
        ),
    ] {
        let scratch = Scratch::new();
        let (config, _pin, artifacts) = synthetic_registered_config(&scratch);
        let protocol_path = &artifacts["protocol"];
        let mut protocol: Value =
            serde_json::from_slice(&fs::read(protocol_path).unwrap()).unwrap();
        match mutation {
            "incomplete-stage-map" => {
                protocol["pool_input_mode_by_stage"] = json!({"development": "live-acquisition/1"});
            }
            "malformed-stage-map" => {
                protocol["pool_input_mode_by_stage"] = json!("live-acquisition/1")
            }
            "malformed-global-mode" => protocol["pool_input_mode"] = json!(null),
            _ => unreachable!(),
        }
        let bytes = serde_json::to_vec(&protocol).unwrap();
        fs::write(protocol_path, &bytes).unwrap();
        let registration_path = &artifacts["initial_registration"];
        update_registration_pin(registration_path, "protocol", &sha256(&bytes));
        let pin = repin_config_to_registration(&config, registration_path);
        let output = invoke(&config, &pin);
        assert!(!output.status.success(), "{mutation} unexpectedly passed");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(expected_error),
            "{mutation}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stdout.is_empty());
    }
}

#[cfg(unix)]
#[test]
fn verify_operator_inputs_refuses_frozen_or_saved_sources_for_live_mode() {
    for (field, value, expected_error) in [
        (
            "saved_origin",
            json!({}),
            "operator-config-saved-origin-mode-mismatch",
        ),
        (
            "native_frozen_collection",
            json!({"executable":"/bin/true","executable_sha256":"0000000000000000000000000000000000000000000000000000000000000000"}),
            "operator-config-native-frozen-collection-mode-mismatch",
        ),
    ] {
        let scratch = Scratch::new();
        let (config, _, _) = synthetic_registered_config(&scratch);
        let mut config_value: Value = serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
        config_value[field] = value;
        let bytes = serde_json::to_vec(&config_value).unwrap();
        fs::write(&config, &bytes).unwrap();
        set_private_file_mode(&config);
        let pin = sha256(&bytes);
        let output = invoke(&config, &pin);
        assert!(!output.status.success(), "{field} unexpectedly passed");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(expected_error),
            "{field}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stdout.is_empty());
    }
}

#[cfg(unix)]
#[test]
fn verify_operator_inputs_reconstructs_registered_plans_without_authority() {
    let scratch = Scratch::new();
    let (config, pin, artifacts) = synthetic_registered_config(&scratch);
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
        "config-registered-input-and-plan-checks-only"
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
    assert_eq!(
        summary["registered_plan"]["acquisition_plan_sha256"],
        LEGACY_COMPACT_ACQUISITION_PLAN_SHA256
    );
    assert_eq!(summary["registered_plan"]["capture_scraper_calls"], 640);
    assert_eq!(summary["registered_plan"]["capture_health_calls"], 1);
    assert_eq!(
        summary["registered_plan"]["task_ids"]
            .as_array()
            .unwrap()
            .len(),
        13
    );
    assert_eq!(
        summary["registered_plan"]["operation_ids"]
            .as_array()
            .unwrap()
            .len(),
        39
    );
    for binding in [
        "registration.pins.acquisition_plan",
        "registration.task_ids",
        "registration.operation_ids",
        "capture_plan.stage_task_inventory",
        "candidate_identity.canonical_schema",
        "protocol.capture_bounds",
    ] {
        assert!(
            summary["verified_pin_bindings"]
                .as_array()
                .unwrap()
                .contains(&json!(binding))
        );
    }
    assert_eq!(
        summary["measured_unbound_artifacts"],
        json!(["candidate_identity"])
    );
    assert!(!scratch.0.join("stage_inventory").exists());
    assert!(!scratch.0.join("lease_root").exists());
}

#[cfg(unix)]
#[test]
fn verify_operator_inputs_checkout_mode_binds_synthetic_registered_revision() {
    let scratch = Scratch::new();
    let (config, _, artifacts) = synthetic_registered_config(&scratch);
    let (checkout, pin) = synthetic_checkout(&config, &artifacts, &scratch);
    let output = invoke_with_checkout(&config, &pin, Some(&checkout));
    assert!(
        output.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    let summary: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(summary["status"], "operator-inputs-inspected");
    let checkout_summary = &summary["checkout_verification"];
    assert_eq!(checkout_summary["status"], "checkout-inputs-inspected");
    let checkout_revision =
        String::from_utf8_lossy(&git_fixture(&checkout, &["rev-parse", "HEAD"]).stdout)
            .trim()
            .to_string();
    assert_eq!(checkout_summary["source_revision"], checkout_revision);
    assert_eq!(
        checkout_summary["scope"],
        "registered-source-checkout-and-private-root-metadata-only"
    );
    for (name, relative) in [
        ("coverage_source", "scripts/intent_ranking_coverage.py"),
        ("production_rerank_source", "slopsearx/rerank.py"),
        ("dependency_lock", "uv.lock"),
    ] {
        assert_eq!(
            checkout_summary["source_sha256"][name],
            sha256(&fs::read(checkout.join(relative)).unwrap())
        );
    }
    assert_eq!(
        checkout_summary["private_roots"].as_object().unwrap().len(),
        9
    );
    assert!(
        checkout_summary["private_roots"]
            .as_object()
            .unwrap()
            .values()
            .all(|state| state == "missing")
    );
    assert!(artifacts["answer_assessment_plan"].exists());
    assert!(!scratch.0.join("answer_archive").exists());

    let wrong_pin = "0".repeat(64);
    let output = invoke_with_checkout(&config, &wrong_pin, Some(&checkout));
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("operator-config-pin-mismatch"));
    assert!(output.stdout.is_empty());
}

#[cfg(unix)]
#[test]
fn guarded_driver_inspection_emits_registered_untrusted_facts() {
    let scratch = Scratch::new();
    let (config_path, _, artifacts) = registered_frozen_v4_config(&scratch, "confirmation");
    let (checkout, _) = synthetic_frozen_checkout(&config_path, &artifacts, &scratch);
    let mut config: Value = serde_json::from_slice(&fs::read(&config_path).unwrap()).unwrap();
    let development_stage_uuid = fresh_synthetic_stage_uuid();
    let receipt_path = scratch.0.join("synthetic-development-binding.json");
    let receipt = json!({
        "schema": "coverage-study-development-gate-receipt/1",
        "stage_uuid": development_stage_uuid,
        "stage_kind": "development",
        "status": "passed",
        "protocol_sha256": sha256(&fs::read(&artifacts["protocol"]).unwrap()),
        "source_revision": config["source_revision"],
        "source_closure_sha256": sha256(&fs::read(&artifacts["qualified_source_closure"]).unwrap()),
        "result_sha256": sha256(b"test-only synthetic receipt binding"),
    });
    let receipt_bytes = serde_json::to_vec(&receipt).unwrap();
    fs::write(&receipt_path, &receipt_bytes).unwrap();
    set_private_file_mode(&receipt_path);
    config["development_receipt_sha256"] = json!(sha256(&receipt_bytes));
    config["development_stage_uuid"] = json!(development_stage_uuid);
    config["private_paths"]["development_pass_receipt"] = json!(receipt_path.to_string_lossy());
    let config_bytes = serde_json::to_vec(&config).unwrap();
    fs::write(&config_path, &config_bytes).unwrap();
    set_private_file_mode(&config_path);
    let config_pin = sha256(&config_bytes);

    let output = inspect_guarded_driver(&config_path, &config_pin, &checkout);
    assert!(
        output.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    let input: Value = serde_json::from_slice(&output.stdout).unwrap();
    let facts_fields = [
        "schema",
        "inspection_scope",
        "config_sha256",
        "checkout_source_sha256",
        "development_receipt_binding_status",
        "development_receipt_sha256",
        "development_stage_uuid",
        "development_result_sha256",
        "stage_uuid",
        "stage_kind",
        "source_revision",
        "registration_sha256",
        "pins",
        "navigation_skip_reasons",
        "operation_ids",
        "acquisition_calls",
        "scraper_calls",
        "health_calls",
        "selector_input_map_required",
        "selector_input_map_schema",
    ]
    .into_iter()
    .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        input
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<std::collections::BTreeSet<_>>(),
        facts_fields
    );
    assert_eq!(
        input["schema"],
        "coverage-guarded-driver-untrusted-stage-facts/1"
    );
    assert_eq!(
        input["inspection_scope"],
        "registered-config-checkout-stage-plans-and-receipt-binding-only"
    );
    assert_eq!(input["stage_kind"], "confirmation");
    assert_eq!(
        input["checkout_source_sha256"].as_object().unwrap().len(),
        19
    );
    assert_eq!(input["pins"].as_object().unwrap().len(), 11);
    assert_eq!(
        input["navigation_skip_reasons"].as_array().unwrap().len(),
        5
    );
    assert!(input["operation_ids"].as_array().unwrap().len() <= 39);
    assert_eq!(input["health_calls"], 1);
    assert!(input["selector_input_map_required"].is_boolean());
    assert!(
        input["selector_input_map_schema"].is_null()
            || input["selector_input_map_schema"].is_string()
    );
    let canonical_cli_facts =
        ssx_json::canonical_json_text(&input.to_string(), ssx_json::JsonProfile::Utf8Compact)
            .unwrap();
    let canonical_roundtrip: Value = serde_json::from_slice(&canonical_cli_facts).unwrap();
    assert_eq!(
        ssx_json::canonical_json_text(
            &canonical_roundtrip.to_string(),
            ssx_json::JsonProfile::Utf8Compact,
        )
        .unwrap(),
        canonical_cli_facts
    );
    assert_eq!(
        input["development_receipt_binding_status"],
        json!("digest-schema-and-config-bindings-match-not-issuer-authenticated")
    );
    let receipt_pin = sha256(&receipt_bytes);
    assert_eq!(input["development_receipt_sha256"], json!(receipt_pin));
    assert_eq!(
        input["development_stage_uuid"],
        json!(development_stage_uuid)
    );

    let registration: Value =
        serde_json::from_slice(&fs::read(&artifacts["initial_registration"]).unwrap()).unwrap();
    assert_eq!(input["operation_ids"], registration["operation_ids"]);
    assert_eq!(
        input["navigation_skip_reasons"],
        registration["navigation_skip_reasons"]
    );
    let cohorts: Value = serde_json::from_slice(&fs::read(&artifacts["cohorts"]).unwrap()).unwrap();
    let cohort_stage = cohorts["stages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|stage| stage["stage"] == "confirmation")
        .unwrap();
    let mut acquisition_calls = 0u64;
    for task in cohort_stage["research_cases"].as_array().unwrap() {
        for engine in task["pool_plan"]["engines"].as_array().unwrap() {
            acquisition_calls += if engine == "wikipedia" { 2 } else { 1 };
        }
    }
    acquisition_calls += cohort_stage["navigation_targets"].as_array().unwrap().len() as u64;
    assert_eq!(input["acquisition_calls"], json!(acquisition_calls));
    let capture: Value =
        serde_json::from_slice(&fs::read(&artifacts["capture_plan"]).unwrap()).unwrap();
    let scraper_calls: u64 = capture["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|task| task["scraper_calls"].as_u64().unwrap())
        .sum();
    assert_eq!(input["scraper_calls"], json!(scraper_calls));
    assert_eq!(input["health_calls"], capture["health_calls"]);

    let mut mismatched_receipt = receipt;
    mismatched_receipt["protocol_sha256"] = json!("f".repeat(64));
    let mismatched_receipt_bytes = serde_json::to_vec(&mismatched_receipt).unwrap();
    fs::write(&receipt_path, &mismatched_receipt_bytes).unwrap();
    set_private_file_mode(&receipt_path);
    config["development_receipt_sha256"] = json!(sha256(&mismatched_receipt_bytes));
    let mismatched_config_bytes = serde_json::to_vec(&config).unwrap();
    fs::write(&config_path, &mismatched_config_bytes).unwrap();
    set_private_file_mode(&config_path);
    let refused =
        inspect_guarded_driver(&config_path, &sha256(&mismatched_config_bytes), &checkout);
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr)
            .contains("operator-config-development-receipt-binding-mismatch")
    );
    assert!(refused.stdout.is_empty());
}

#[cfg(unix)]
#[test]
fn verify_operator_inputs_inspects_both_registered_frozen_v4_triples_for_both_stage_kinds() {
    for material_set in [
        "research-task-use-method-materials",
        "input-corrected-method-materials",
    ] {
        for stage_kind in ["development", "confirmation"] {
            let scratch = Scratch::new();
            let (config, _, artifacts) = registered_frozen_v4_config_from_material_sets(
                &scratch,
                stage_kind,
                material_set,
                material_set,
                material_set,
            );
            let (source_checkout, pin) = synthetic_frozen_checkout(&config, &artifacts, &scratch);
            let output = invoke_with_checkout(&config, &pin, Some(&source_checkout));
            assert!(
                output.status.success(),
                "{stage_kind}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(output.stderr.is_empty());
            let summary: Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(summary["status"], "operator-inputs-inspected");
            assert_eq!(
                summary["registered_plan"]["pool_input_mode"],
                "frozen-pool/1"
            );
            assert_eq!(
                summary["registered_plan"]["task_ids"]
                    .as_array()
                    .unwrap()
                    .len(),
                13
            );
            assert_eq!(
                summary["registered_plan"]["operation_ids"]
                    .as_array()
                    .unwrap()
                    .len(),
                39
            );
            let checkout_report = &summary["checkout_verification"];
            assert_eq!(checkout_report["status"], "checkout-inputs-inspected");
            assert_eq!(
                checkout_report["source_sha256"].as_object().unwrap().len(),
                19
            );
            for (name, relative) in qualified_source_files() {
                assert_eq!(
                    checkout_report["source_sha256"][name.as_str()],
                    sha256(&fs::read(source_checkout.join(relative)).unwrap())
                );
            }
            assert_eq!(
                checkout_report["source_sha256"]["production_rerank_source"],
                sha256(&fs::read(source_checkout.join(FROZEN_RERANK_PATH)).unwrap())
            );
            assert!(!scratch.0.join("stage_inventory").exists());
            assert!(!scratch.0.join("lease_root").exists());
            assert!(!scratch.0.join("operator_handoff").exists());

            // Python preflight accepts this optional config shape only for the
            // frozen-pool mode. The named artifact is deliberately non-executable;
            // this command validates config and pins without launching it.
            let native_artifact = scratch.0.join("unexecuted-native-collector");
            let native_bytes = b"static verifier fixture; never execute";
            fs::write(&native_artifact, native_bytes).unwrap();
            let mut config_value: Value =
                serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
            config_value["native_frozen_collection"] = json!({
                "executable": native_artifact.to_string_lossy(),
                "executable_sha256": sha256(native_bytes),
            });
            let config_bytes = serde_json::to_vec(&config_value).unwrap();
            fs::write(&config, &config_bytes).unwrap();
            set_private_file_mode(&config);
            let output =
                invoke_with_checkout(&config, &sha256(&config_bytes), Some(&source_checkout));
            assert!(
                output.status.success(),
                "{stage_kind} with frozen collector config: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(
                serde_json::from_slice::<Value>(&output.stdout).unwrap()["status"],
                "operator-inputs-inspected"
            );
            assert_eq!(fs::read(&native_artifact).unwrap(), native_bytes);
        }
    }
}

#[cfg(unix)]
#[test]
fn verify_operator_inputs_rejects_cross_mixed_registered_frozen_v4_triples() {
    let combinations = [
        (
            "research-task-use-method-materials",
            "input-corrected-method-materials",
            "research-task-use-method-materials",
        ),
        (
            "research-task-use-method-materials",
            "research-task-use-method-materials",
            "input-corrected-method-materials",
        ),
        (
            "research-task-use-method-materials",
            "input-corrected-method-materials",
            "input-corrected-method-materials",
        ),
        (
            "input-corrected-method-materials",
            "research-task-use-method-materials",
            "research-task-use-method-materials",
        ),
        (
            "input-corrected-method-materials",
            "research-task-use-method-materials",
            "input-corrected-method-materials",
        ),
        (
            "input-corrected-method-materials",
            "input-corrected-method-materials",
            "research-task-use-method-materials",
        ),
    ];
    for (protocol_set, cohorts_set, companion_set) in combinations {
        let scratch = Scratch::new();
        let (config, pin, _) = registered_frozen_v4_config_from_material_sets(
            &scratch,
            "development",
            protocol_set,
            cohorts_set,
            companion_set,
        );
        let output = invoke(&config, &pin);
        assert!(
            !output.status.success(),
            "unexpectedly accepted {protocol_set} + {cohorts_set} + {companion_set}"
        );
        assert!(output.stdout.is_empty());
        let expected_error = if protocol_set != cohorts_set {
            "operator-protocol-cohort-pin-mismatch"
        } else {
            "operator-frozen-pool-companion-binding-mismatch"
        };
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(expected_error),
            "expected {expected_error} for {protocol_set} + {cohorts_set} + {companion_set}, got {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[cfg(unix)]
#[test]
fn offline_stage_process_rejects_pinned_invalid_fixture_before_output_creation() {
    let scratch = Scratch::new();
    let (config, config_pin, _) = registered_frozen_v4_config(&scratch, "development");
    let fixture_path = scratch.0.join("offline-fixture.json");
    let fixture = br#"{"schema":"not-a-stage-fixture"}"#;
    fs::write(&fixture_path, fixture).unwrap();
    let fixture_pin = sha256(fixture);
    let output = scratch.0.join("offline-output");
    let command = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"));
        command
            .args(["replay-registered-frozen-stage", "--config"])
            .arg(&config)
            .args(["--config-sha256", &config_pin, "--checkout"])
            .arg(repository_root())
            .args(["--fixture"])
            .arg(&fixture_path)
            .args(["--fixture-sha256", &fixture_pin, "--output-directory"])
            .arg(&output);
        command
    };
    let result = command().output().unwrap();
    assert!(!result.status.success());
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("offline stage fixture schema invalid")
    );
    assert!(!output.exists());

    let result = command().args(["--transport", "live"]).output().unwrap();
    assert!(!result.status.success());
    assert!(result.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("usage: replay-registered-frozen-stage")
    );
    assert!(!output.exists());
}

#[cfg(unix)]
fn fixture_request_url(base: &str, pairs: &[(&str, String)]) -> String {
    let mut url = url::Url::parse(base).unwrap();
    {
        let mut query = url.query_pairs_mut();
        for (name, value) in pairs {
            query.append_pair(name, value);
        }
    }
    url.to_string()
}

#[cfg(unix)]
fn synthetic_http_scenario(engine: &str, scenario_id: &str, url: String, body: &[u8]) -> Value {
    json!({
        "scenario_id": scenario_id,
        "engine": engine,
        "request": {"method": "GET", "url": url},
        "outcome": {
            "kind": "http",
            "status_code": 200,
            "headers": {"content-type": "application/json"},
            "body_base64": STANDARD.encode(body),
            "body_sha256": sha256(body),
        },
    })
}

#[cfg(unix)]
fn synthetic_acquisition_scenarios(operation: &Value, ordinal: usize) -> Vec<Value> {
    let operation_id = operation["operation_id"].as_str().unwrap();
    let query = operation["query"].as_str().unwrap();
    let navigation = operation["kind"] == "navigation";
    let count = if navigation {
        2
    } else if operation["engines"].as_array().unwrap().len() == 4 {
        11
    } else {
        20
    };
    let repo_for = |index: usize| {
        if navigation && index == 0 {
            url::Url::parse(operation["target_url"].as_str().unwrap())
                .unwrap()
                .path()
                .trim_start_matches('/')
                .to_owned()
        } else {
            format!("fixture/{}-{index}", operation_id.to_ascii_lowercase())
        }
    };
    let mut scenarios = Vec::new();
    for engine in operation["engines"].as_array().unwrap() {
        let engine = engine.as_str().unwrap();
        match engine {
            "github" => {
                let items = (0..count)
                    .map(|index| {
                        let repo = repo_for(index);
                        json!({
                            "full_name": repo,
                            "html_url": format!("https://github.com/{repo}"),
                            "description": format!("Deterministic synthetic source {index} for {operation_id}"),
                            "stargazers_count": 100 - index,
                        })
                    })
                    .collect::<Vec<_>>();
                let body =
                    serde_json::to_vec(&json!({"total_count": count, "items": items})).unwrap();
                let url = fixture_request_url(
                    "https://api.github.com/search/repositories",
                    &[
                        ("q", query.to_owned()),
                        ("per_page", "20".into()),
                        ("page", "1".into()),
                    ],
                );
                scenarios.push(synthetic_http_scenario(
                    "github",
                    &format!("{operation_id}-github"),
                    url,
                    &body,
                ));
            }
            "openalex" => {
                let results = (0..count)
                    .map(|index| {
                        let work_id = ordinal * 100 + index;
                        json!({
                            "id": format!("https://openalex.org/W{work_id}"),
                            "doi": null,
                            "title": format!("Synthetic scholarly work {work_id}"),
                            "relevance_score": 1.0,
                            "publication_date": "2025-01-01",
                            "abstract_inverted_index": {"Deterministic": [0], "fixture": [1], "evidence.": [2]},
                        })
                    })
                    .collect::<Vec<_>>();
                let body = serde_json::to_vec(&json!({"results": results})).unwrap();
                let url = fixture_request_url(
                    "https://api.openalex.org/works",
                    &[("search", query.to_owned()), ("per_page", "20".into())],
                );
                scenarios.push(synthetic_http_scenario(
                    "openalex",
                    &format!("{operation_id}-openalex"),
                    url,
                    &body,
                ));
            }
            "arxiv" => {
                let entries = (0..count)
                    .map(|index| {
                        let paper = ordinal * 100 + index;
                        format!(
                            "<entry><id>https://arxiv.org/abs/2301.{paper:05}</id><updated>2025-01-01T00:00:00Z</updated><published>2025-01-01T00:00:00Z</published><title>Synthetic arXiv paper {paper}</title><summary>Deterministic offline evidence for the registered research task.</summary><author><name>Fixture Author</name></author></entry>"
                        )
                    })
                    .collect::<String>();
                let body = format!(
                    "<feed xmlns=\"http://www.w3.org/2005/Atom\" xmlns:arxiv=\"http://arxiv.org/schemas/atom\">{entries}</feed>"
                );
                let parameters = ssx_infra::adapters::scholarly_wire::arxiv_query(query);
                let url = fixture_request_url(
                    "https://export.arxiv.org/api/query",
                    &[
                        ("search_query", parameters),
                        ("start", "0".into()),
                        ("max_results", "20".into()),
                        ("sortBy", "relevance".into()),
                        ("sortOrder", "descending".into()),
                    ],
                );
                scenarios.push(synthetic_http_scenario(
                    "arxiv",
                    &format!("{operation_id}-arxiv"),
                    url,
                    body.as_bytes(),
                ));
            }
            "wikipedia" => {
                let titles = (0..count)
                    .map(|index| format!("Synthetic_{}_{}", ordinal, index))
                    .collect::<Vec<_>>();
                let first_body = serde_json::to_vec(&json!([
                    query,
                    titles
                        .iter()
                        .map(|title| title.replace('_', " "))
                        .collect::<Vec<_>>(),
                    titles
                        .iter()
                        .map(|_| "Deterministic synthetic encyclopedia evidence")
                        .collect::<Vec<_>>(),
                    titles
                        .iter()
                        .map(|title| format!("https://en.wikipedia.org/wiki/{title}"))
                        .collect::<Vec<_>>(),
                ]))
                .unwrap();
                let first_url = fixture_request_url(
                    "https://en.wikipedia.org/w/api.php",
                    &[
                        ("action", "opensearch".into()),
                        ("search", query.to_owned()),
                        ("limit", "20".into()),
                        ("format", "json".into()),
                        ("origin", "*".into()),
                    ],
                );
                scenarios.push(synthetic_http_scenario(
                    "wikipedia",
                    &format!("{operation_id}-wikipedia-search"),
                    first_url,
                    &first_body,
                ));
                let title_list = titles
                    .iter()
                    .map(|title| title.replace('_', " "))
                    .collect::<Vec<_>>()
                    .join("|");
                let pages = titles
                    .iter()
                    .enumerate()
                    .map(|(index, title)| {
                        (index.to_string(), json!({
                            "title": title.replace('_', " "),
                            "extract": format!("Deterministic synthetic encyclopedia evidence for {operation_id} item {index}."),
                            "pageprops": {},
                        }))
                    })
                    .collect::<serde_json::Map<_, _>>();
                let detail_body = serde_json::to_vec(&json!({"query": {"pages": pages}})).unwrap();
                let detail_url = fixture_request_url(
                    "https://en.wikipedia.org/w/api.php",
                    &[
                        ("action", "query".into()),
                        ("titles", title_list),
                        ("prop", "extracts|pageimages|pageprops".into()),
                        ("exintro", "1".into()),
                        ("explaintext", "1".into()),
                        ("pithumbsize", "300".into()),
                        ("format", "json".into()),
                        ("origin", "*".into()),
                    ],
                );
                scenarios.push(synthetic_http_scenario(
                    "wikipedia",
                    &format!("{operation_id}-wikipedia-details"),
                    detail_url,
                    &detail_body,
                ));
            }
            _ => panic!("unexpected registered acquisition engine {engine}"),
        }
    }
    scenarios
}

#[cfg(unix)]
fn write_pinned_archive_response(
    archive_root: &Path,
    stage_uuid: &str,
    source_revision: &str,
    operation_id: &str,
    request_sha256: &str,
    response_body: &[u8],
) -> String {
    use std::os::unix::fs::PermissionsExt;

    let stage = archive_root.join(stage_uuid);
    let slot = stage.join(operation_id);
    fs::create_dir_all(&slot).unwrap();
    for directory in [archive_root, &stage, &slot] {
        fs::set_permissions(directory, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let receipt = json!({
        "schema": "intent-ranking-response-archive/1",
        "stage_uuid": stage_uuid,
        "operation_id": operation_id,
        "request_body_sha256": request_sha256,
        "source_revision": source_revision,
        "complete": true,
        "status": "complete",
        "http_status": 200,
        "response_body_sha256": sha256(response_body),
        "response_body_bytes": response_body.len(),
    });
    let mut receipt_bytes = serde_json::to_vec(&receipt).unwrap();
    receipt_bytes.push(b'\n');
    let receipt_pin = sha256(&receipt_bytes);
    let receipt_path = slot.join("receipt.json");
    let response_path = slot.join("response.bin");
    fs::write(&receipt_path, receipt_bytes).unwrap();
    fs::write(&response_path, response_body).unwrap();
    for file in [receipt_path, response_path] {
        fs::set_permissions(file, fs::Permissions::from_mode(0o600)).unwrap();
    }
    receipt_pin
}

#[cfg(unix)]
#[path = "fixtures/coverage_selector_success.rs"]
mod selection_fixture;
#[cfg(unix)]
use selection_fixture::selector_success_response;

#[cfg(unix)]
fn compile_registered_selector_request(
    snapshots: &Path,
    snapshot_pin: &str,
    selector_operation_id: &str,
    task_ids: &[Value],
) -> (Value, bool) {
    let binary = env!("CARGO_BIN_EXE_ssx-coverage-replay");
    let (task_id, variant, w0) = if selector_operation_id == "neutral-w0-first40" {
        ("neutral-w0-first40".to_owned(), "base".to_owned(), true)
    } else if selector_operation_id == "neutral-candidate-80" {
        ("neutral-candidate-80".to_owned(), "base".to_owned(), false)
    } else if selector_operation_id.starts_with("research-") {
        let fields = selector_operation_id.split('-').collect::<Vec<_>>();
        assert_eq!(fields.len(), 4);
        let ordinal: usize = fields[1].parse().unwrap();
        (
            task_ids[ordinal - 1].as_str().unwrap().to_owned(),
            fields[2].to_owned(),
            fields[3] == "w0",
        )
    } else {
        let fields = selector_operation_id.split('-').collect::<Vec<_>>();
        assert_eq!(fields.len(), 3);
        let ordinal: usize = fields[1].parse().unwrap();
        (
            task_ids[8 + ordinal - 1].as_str().unwrap().to_owned(),
            "base".into(),
            true,
        )
    };
    let mut command = std::process::Command::new(binary);
    command
        .arg(if w0 {
            "compile-w0-request"
        } else {
            "compile-coverage-request"
        })
        .arg(snapshots)
        .arg(snapshot_pin)
        .arg(task_id);
    if w0 || variant != "base" {
        command.arg(variant);
    }
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "compile selector request {selector_operation_id}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    (serde_json::from_slice(&output.stdout).unwrap(), w0)
}

#[cfg(unix)]
fn write_json_document(path: &Path, value: &Value) -> String {
    let mut raw = serde_json::to_vec(value).unwrap();
    raw.push(b'\n');
    fs::write(path, &raw).unwrap();
    sha256(&raw)
}

#[cfg(unix)]
fn accepted_process(command: &mut std::process::Command, label: &str) -> Value {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{label}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[cfg(unix)]
fn offline_success_fixture(
    scratch: &Scratch,
    config_path: &Path,
    artifacts: &BTreeMap<String, PathBuf>,
) -> (PathBuf, String, PathBuf) {
    use std::os::unix::fs::PermissionsExt;

    let (fixture_path, _, root) = offline_inconclusive_fixture(scratch, config_path, artifacts);
    let binary = env!("CARGO_BIN_EXE_ssx-coverage-replay");
    let config: Value = serde_json::from_slice(&fs::read(config_path).unwrap()).unwrap();
    let registration_bytes = fs::read(&artifacts["initial_registration"]).unwrap();
    let registration: Value = serde_json::from_slice(&registration_bytes).unwrap();
    let stage_uuid = config["stage_uuid"].as_str().unwrap();
    let source_revision = config["source_revision"].as_str().unwrap();
    let stage_kind = config["stage_kind"].as_str().unwrap();
    let cohorts_bytes = fs::read(&artifacts["cohorts"]).unwrap();
    let cohorts_sha256 = sha256(&cohorts_bytes);
    let cohorts: Value = serde_json::from_slice(&cohorts_bytes).unwrap();
    let cohort_stage = cohorts["stages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["stage"] == stage_kind)
        .unwrap();
    let manifest_path = root.join("acquisition-manifest.json");
    let manifest_sha256 = sha256(&fs::read(&manifest_path).unwrap());
    let plan_path = root.join("acquisition-plan.json");
    let schedule = accepted_process(
        std::process::Command::new(binary)
            .arg("prepare-acquisition")
            .arg(&manifest_path)
            .arg(&manifest_sha256)
            .arg(&plan_path),
        "prepare synthetic success acquisition schedule",
    );
    let acquisition_operations = schedule["operations"].as_array().unwrap();
    let mut index_operations = Vec::new();
    for (ordinal, operation) in acquisition_operations.iter().enumerate() {
        let scenarios = synthetic_acquisition_scenarios(operation, ordinal + 1);
        let bundle = json!({
            "schema": "slopsearx-coverage-engine-replay/1",
            "mode": "synthetic-scenario",
            "scenarios": scenarios,
        });
        let bundle_bytes = serde_json::to_vec(&bundle).unwrap();
        let bundle_sha256 = sha256(&bundle_bytes);
        fs::write(root.join(format!("{bundle_sha256}.json")), &bundle_bytes).unwrap();
        index_operations.push(json!({
            "operation_id": operation["operation_id"],
            "bundle_sha256": bundle_sha256,
        }));
    }
    let replay_index = json!({
        "schema": "slopsearx-coverage-acquisition-replay-index/1",
        "stage_uuid": stage_uuid,
        "manifest_sha256": manifest_sha256,
        "operations": index_operations,
    });
    let replay_index_path = root.join("acquisition-replay-index.json");
    let replay_index_sha256 = write_json_document(&replay_index_path, &replay_index);

    let preview_root = root.join("preview-snapshots");
    let _ = fs::remove_dir_all(&preview_root);
    let acquisition_receipt = accepted_process(
        std::process::Command::new(binary)
            .arg("replay-acquisition-stage")
            .arg(&manifest_path)
            .arg(&manifest_sha256)
            .arg(&plan_path)
            .arg(&replay_index_path)
            .arg(&replay_index_sha256)
            .args(["--snapshots"])
            .arg(&preview_root),
        "replay synthetic success acquisition",
    );
    assert_eq!(acquisition_receipt["status"], "complete");
    assert_eq!(acquisition_receipt["provider_requests"], 0);
    let snapshot_pin = acquisition_receipt["snapshot_index"]["sha256"]
        .as_str()
        .unwrap();
    let selector_inputs = accepted_process(
        std::process::Command::new(binary)
            .arg("prepare-selector-inputs")
            .arg(&preview_root)
            .arg(snapshot_pin),
        "prepare synthetic success selector inputs",
    );
    assert_eq!(selector_inputs["status"], "complete");

    let selector_archive = root.join("selector-archive");
    let _ = fs::remove_dir_all(&selector_archive);
    fs::create_dir(&selector_archive).unwrap();
    fs::set_permissions(&selector_archive, fs::Permissions::from_mode(0o700)).unwrap();
    let task_ids = registration["task_ids"].as_array().unwrap();
    let mut selector_slots = Vec::new();
    for selector_operation_id in registration["operation_ids"].as_array().unwrap() {
        let selector_operation_id = selector_operation_id.as_str().unwrap();
        let (request, w0) = compile_registered_selector_request(
            &preview_root,
            snapshot_pin,
            selector_operation_id,
            task_ids,
        );
        assert_eq!(request["snapshot_index_sha256"], snapshot_pin);
        let response = selector_success_response(&request, w0);
        let receipt_pin = write_pinned_archive_response(
            &selector_archive,
            stage_uuid,
            source_revision,
            selector_operation_id,
            request["request_sha256"].as_str().unwrap(),
            &response,
        );
        selector_slots.push(json!({
            "operation_id": selector_operation_id,
            "receipt_sha256": receipt_pin,
        }));
    }
    let selector_template = json!({
        "schema": "slopsearx-coverage-offline-selector-archive-template/1",
        "stage_uuid": stage_uuid,
        "source_revision": source_revision,
        "registration_sha256": sha256(&registration_bytes),
        "operations": selector_slots,
    });
    let template_path = root.join("selector-archive-template.json");
    let template_sha256 = write_json_document(&template_path, &selector_template);
    let selector_index = json!({
        "schema": "slopsearx-coverage-selector-archive-index/1",
        "stage_uuid": stage_uuid,
        "source_revision": source_revision,
        "registration_sha256": sha256(&registration_bytes),
        "snapshot_index_sha256": snapshot_pin,
        "operations": selector_slots,
    });
    let selector_index_path = root.join("selector-archive-index.json");
    let selector_index_sha256 = write_json_document(&selector_index_path, &selector_index);
    let selector_receipt = accepted_process(
        std::process::Command::new(binary)
            .arg("replay-selector-stage")
            .arg(&preview_root)
            .arg(snapshot_pin)
            .arg(&artifacts["initial_registration"])
            .arg(sha256(&registration_bytes))
            .arg(&selector_archive)
            .arg(&selector_index_path)
            .arg(&selector_index_sha256),
        "replay synthetic success selector archive",
    );
    assert_eq!(selector_receipt["status"], "complete");

    let mut source_rows = Vec::new();
    let selector_input_operations = selector_inputs["operations"].as_array().unwrap();
    for (operation_index, operation) in selector_input_operations.iter().enumerate() {
        if operation["kind"] != "research" {
            continue;
        }
        let snapshot_path = preview_root.join(format!("operation-{:02}.json", operation_index + 1));
        let snapshot: Value = serde_json::from_slice(&fs::read(snapshot_path).unwrap()).unwrap();
        let results = snapshot["operation"]["canonical_response"]["results"]
            .as_array()
            .unwrap();
        let task_id = operation["operation_id"].as_str().unwrap();
        for (index, result) in results.iter().enumerate() {
            let url = result["url"].as_str().unwrap();
            let source_id = format!(
                "s-{}",
                sha256(ssx_application::normalise_url(url).as_bytes())
            );
            source_rows.push(json!({
                "engine": result["engine"],
                "result_index": index + 1,
                "source_id": source_id,
                "task_id": task_id,
                "title": result["title"],
                "url": url,
            }));
        }
    }
    let identity_bytes = fs::read(&artifacts["candidate_identity"]).unwrap();
    let protocol_bytes = fs::read(&artifacts["protocol"]).unwrap();
    let protocol_sha256 = sha256(&protocol_bytes);
    let capture_manifest = json!({
        "candidate_endpoint_sha256": sha256(b"explicit synthetic local test fixture endpoint"),
        "candidate_identity_sha256": sha256(&identity_bytes),
        "cohorts_sha256": cohorts_sha256,
        "protocol_sha256": protocol_sha256,
        "schema": "coverage-source-capture-manifest/1",
        "source_revision": source_revision,
        "sources": source_rows,
        "stage": stage_kind,
        "stage_uuid": stage_uuid,
    });
    let capture_manifest_path = root.join("capture-manifest.json");
    let capture_manifest_sha256 = write_json_document(&capture_manifest_path, &capture_manifest);
    let capture_schedule = accepted_process(
        std::process::Command::new(binary)
            .arg("prepare-source-capture")
            .arg(&capture_manifest_path)
            .arg(&capture_manifest_sha256)
            .arg(&artifacts["protocol"])
            .arg(&protocol_sha256),
        "prepare synthetic capture fixture schedule",
    );
    let identity: Value = serde_json::from_slice(&identity_bytes).unwrap();
    let health_body = serde_json::to_string(&json!({
        "status": "ok",
        "runtime": identity["runtime"],
    }))
    .unwrap();
    let scrapes = capture_schedule["operations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|operation| !operation["request"].is_null())
        .map(|operation| json!({
            "operation_id": operation["operation_id"],
            "request_body_sha256": operation["request"]["body_sha256"],
            "result": {
                "kind": "response",
                "status": 200,
                "body": serde_json::to_string(&json!({
                    "success": true,
                    "data": {"markdown": format!("Synthetic deterministic context for {}. This fixture creates no authoritative evidence.", operation["operation_id"])},
                })).unwrap(),
            },
        }))
        .collect::<Vec<_>>();
    let capture_fixture = json!({
        "schema": "slopsearx-coverage-source-capture-fixture/1",
        "stage_uuid": stage_uuid,
        "manifest_sha256": capture_manifest_sha256,
        "health": {
            "operation_id": "health",
            "request_body_sha256": sha256(b""),
            "result": {"kind": "response", "status": 200, "body": health_body},
        },
        "scrapes": scrapes,
    });
    let capture_fixture_path = root.join("capture-fixture.json");
    let capture_fixture_sha256 = write_json_document(&capture_fixture_path, &capture_fixture);
    let capture_archive = root.join("capture-archive");
    let capture_replay = accepted_process(
        std::process::Command::new(binary)
            .arg("replay-source-capture")
            .arg(&capture_manifest_path)
            .arg(&capture_manifest_sha256)
            .arg(&artifacts["protocol"])
            .arg(&protocol_sha256)
            .arg(&artifacts["candidate_identity"])
            .arg(&capture_fixture_path)
            .arg(&capture_fixture_sha256)
            .args(["--archive"])
            .arg(&capture_archive),
        "replay synthetic source capture",
    );
    assert_eq!(capture_replay["status"], "complete");
    let mut inventory_sources = Vec::new();
    let mut context_artifacts = serde_json::Map::new();
    for (source, replay) in capture_manifest["sources"]
        .as_array()
        .unwrap()
        .iter()
        .zip(capture_replay["sources"].as_array().unwrap())
    {
        let mut row = source.as_object().unwrap().clone();
        for key in [
            "status",
            "context_artifact",
            "context_artifact_sha256",
            "context_sha256",
            "context_characters",
        ] {
            if let Some(value) = replay.get(key) {
                row.insert(key.to_owned(), value.clone());
            }
        }
        if let Some(name) = row.get("context_artifact").and_then(Value::as_str) {
            let bytes = fs::read(capture_archive.join(stage_uuid).join(name)).unwrap();
            assert_eq!(
                sha256(&bytes),
                row["context_artifact_sha256"].as_str().unwrap()
            );
            context_artifacts.insert(
                name.to_owned(),
                Value::String(String::from_utf8(bytes).unwrap()),
            );
        }
        inventory_sources.push(Value::Object(row));
    }
    let inventory = json!({
        "schema": "coverage-source-capture-inventory/1",
        "stage_uuid": stage_uuid,
        "status": "complete",
        "sources": inventory_sources,
    });
    let mut inventory_bytes = serde_json::to_vec(&inventory).unwrap();
    inventory_bytes.push(b'\n');
    let contexts_input = json!({
        "stage_uuid": stage_uuid,
        "inventory_json": String::from_utf8(inventory_bytes.clone()).unwrap(),
        "inventory_sha256": sha256(&inventory_bytes),
        "context_artifacts": context_artifacts,
    });
    let contexts_input_path = root.join("capture-contexts-input.json");
    let contexts_input_sha256 = write_json_document(&contexts_input_path, &contexts_input);
    let contexts = accepted_process(
        std::process::Command::new(binary)
            .arg("project-capture-contexts")
            .arg(&contexts_input_path)
            .arg(&contexts_input_sha256),
        "project synthetic capture contexts",
    );

    let research_cases = cohort_stage["research_cases"].as_array().unwrap();
    let mut pairs = Vec::new();
    for (index, case) in research_cases.iter().enumerate() {
        let task_id = case["task_id"].as_str().unwrap();
        let selector_input = selector_input_operations
            .iter()
            .find(|row| row["operation_id"] == task_id)
            .unwrap();
        let candidates = selector_input["selector_input"]["candidates"]
            .as_array()
            .unwrap();
        let mut source_id_by_card_id = serde_json::Map::new();
        let mut card_ids = Vec::new();
        for candidate in candidates {
            let card_id = candidate["id"].as_str().unwrap();
            let url = candidate["url"].as_str().unwrap();
            let source_id = format!(
                "s-{}",
                sha256(ssx_application::normalise_url(url).as_bytes())
            );
            source_id_by_card_id.insert(card_id.to_owned(), json!(source_id));
            card_ids.push(card_id.to_owned());
        }
        let mut critical_checks = Vec::new();
        for facet in case["critical_facets"].as_array().unwrap() {
            let facet_id = facet["facet_id"].as_str().unwrap();
            for (check_index, description) in facet["critical_checks"]
                .as_array()
                .unwrap()
                .iter()
                .enumerate()
            {
                critical_checks.push(json!({
                    "id": format!("{facet_id}-C{}", check_index + 1),
                    "description": description,
                }));
            }
        }
        pairs.push(json!({
            "task_index": index + 1,
            "task_id": task_id,
            "task_question": case["search_query"],
            "purpose": format!("{}\n{}", case["task_question"].as_str().unwrap(), case["purpose"].as_str().unwrap()),
            "critical_checks": critical_checks,
            "card_ids": card_ids,
            "source_id_by_card_id": source_id_by_card_id,
            "captures": contexts["tasks"][task_id],
            "expected_capture_inventory_sha256": sha256(
                &serde_json::to_vec(&contexts["tasks"][task_id]).unwrap()
            ),
            "orders": selector_receipt["research_orders"][task_id],
        }));
    }
    let pairs_input_path = root.join("answer-pairs-input.json");
    let pairs_input_bytes = serde_json::to_vec(&pairs).unwrap();
    fs::write(&pairs_input_path, &pairs_input_bytes).unwrap();
    let pairs_input_sha256 = sha256(&pairs_input_bytes);
    let pairs_output = accepted_process(
        std::process::Command::new(binary)
            .arg("prepare-answer-pairs")
            .arg(&pairs_input_path)
            .arg(&pairs_input_sha256),
        "prepare synthetic answer pairs",
    );

    let prompt = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/experiments/evidence/EXP-100/answerer-prompt.txt"),
    )
    .unwrap();
    assert_eq!(
        sha256(prompt.as_bytes()),
        "6b32ce442150ee69531ed5f440619b616ed08187d89dac7d756acadedbace425"
    );
    let request_tasks = pairs_output["pairs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|pair| {
            let answers = pair["answers"]
                .as_array()
                .unwrap()
                .iter()
                .map(|answer| {
                    let body_json = serde_json::to_string(&answer["body"]).unwrap();
                    json!({
                        "arm": answer["arm"],
                        "body_json": body_json,
                        "body_sha256": answer["body_sha256"],
                    })
                })
                .collect::<Vec<_>>();
            json!({
                "task": pair["answers"][0]["body"]["task"],
                "answers": answers,
            })
        })
        .collect::<Vec<_>>();
    let request_schedule = json!({"prompt": prompt, "tasks": request_tasks});
    let pairs_output_path = root.join("answer-pairs.json");
    let pairs_output_sha256 = write_json_document(&pairs_output_path, &request_schedule);
    let requests = accepted_process(
        std::process::Command::new(binary)
            .arg("prepare-answer-requests")
            .arg(&pairs_output_path)
            .arg(&pairs_output_sha256),
        "compile synthetic answer requests",
    );
    let answer_archive = root.join("answer-archive");
    let _ = fs::remove_dir_all(&answer_archive);
    fs::create_dir(&answer_archive).unwrap();
    fs::set_permissions(&answer_archive, fs::Permissions::from_mode(0o700)).unwrap();
    let mut answer_receipts = serde_json::Map::new();
    for operation in requests["operations"].as_array().unwrap() {
        let operation_id = operation["operation_id"].as_str().unwrap();
        let content =
            if operation_id.starts_with("readiness-") {
                json!({"ready": true})
            } else {
                let body = operation_id.strip_prefix("answer-").unwrap();
                let (task_id, _) = body.rsplit_once('-').unwrap();
                let checks = pairs
                .iter()
                .find(|pair| pair["task_id"] == task_id)
                .unwrap()["critical_checks"]
                .as_array()
                .unwrap()
                .iter()
                .map(|check| json!({
                    "facet_id": check["id"],
                    "conclusion": "The synthetic fixture does not establish external evidence.",
                    "claims": [],
                }))
                .collect::<Vec<_>>();
                json!({"facets": checks})
            };
        let response_body = serde_json::to_vec(&json!({
            "choices": [{"message": {"content": content.to_string()}}],
            "usage": {"prompt_tokens": 12, "completion_tokens": 3, "total_tokens": 15},
        }))
        .unwrap();
        let receipt_pin = write_pinned_archive_response(
            &answer_archive,
            stage_uuid,
            source_revision,
            operation_id,
            operation["request_sha256"].as_str().unwrap(),
            &response_body,
        );
        answer_receipts.insert(operation_id.to_owned(), json!(receipt_pin));
    }

    let mut fixture: Value = serde_json::from_slice(&fs::read(&fixture_path).unwrap()).unwrap();
    fixture["provenance"] = json!("synthetic-offline-test");
    fixture["acquisition"]["replay_index"] = json!({
        "path": "acquisition-replay-index.json",
        "sha256": replay_index_sha256,
    });
    fixture["acquisition"]["replay_index_sha256"] = json!(replay_index_sha256);
    fixture["selector"]["archive_template"] = json!({
        "path": "selector-archive-template.json",
        "sha256": template_sha256,
    });
    fixture["selector"]["archive_template_sha256"] = json!(template_sha256);
    fixture["capture"]["manifest"] = json!({
        "path": "capture-manifest.json",
        "sha256": capture_manifest_sha256,
    });
    fixture["capture"]["fixture"] = json!({
        "path": "capture-fixture.json",
        "sha256": capture_fixture_sha256,
    });
    fixture["capture"]["fixture_sha256"] = json!(capture_fixture_sha256);
    fixture["answers"]["pairs_input"] = json!({
        "path": "answer-pairs-input.json",
        "sha256": pairs_input_sha256,
    });
    fixture["answers"]["pairs_input_sha256"] = json!(pairs_input_sha256);
    fixture["answers"]["response_receipt_sha256"] = Value::Object(answer_receipts);
    let fixture_sha256 = write_json_document(&fixture_path, &fixture);
    (fixture_path, fixture_sha256, root)
}

#[cfg(unix)]
fn offline_inconclusive_fixture(
    scratch: &Scratch,
    config_path: &Path,
    artifacts: &BTreeMap<String, PathBuf>,
) -> (PathBuf, String, PathBuf) {
    let root = scratch.0.join("offline-stage-fixture");
    fs::create_dir(&root).unwrap();
    let config: Value = serde_json::from_slice(&fs::read(config_path).unwrap()).unwrap();
    let stage_uuid = config["stage_uuid"].as_str().unwrap();
    let source_revision = config["source_revision"].as_str().unwrap();
    let stage_kind = config["stage_kind"].as_str().unwrap();
    let protocol_bytes = fs::read(&artifacts["protocol"]).unwrap();
    let cohorts_bytes = fs::read(&artifacts["cohorts"]).unwrap();
    let closure_bytes = fs::read(&artifacts["qualified_source_closure"]).unwrap();
    let registration_bytes = fs::read(&artifacts["initial_registration"]).unwrap();
    let protocol_sha256 = sha256(&protocol_bytes);
    let cohorts_sha256 = sha256(&cohorts_bytes);
    let registration: Value = serde_json::from_slice(&registration_bytes).unwrap();
    let cohorts: Value = serde_json::from_slice(&cohorts_bytes).unwrap();
    let cohort_stage = cohorts["stages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["stage"] == stage_kind)
        .unwrap();
    let task_ids = registration["task_ids"].as_array().unwrap().clone();

    let mut plan_tasks = Vec::new();
    for row in cohort_stage["research_cases"].as_array().unwrap() {
        let engines = row["pool_plan"]["engines"].as_array().unwrap();
        let calls = ["github", "arxiv", "openalex", "wikipedia"]
            .into_iter()
            .map(|engine| {
                let count = if engines.iter().any(|value| value == engine) {
                    if engine == "wikipedia" { 2 } else { 1 }
                } else {
                    0
                };
                (engine.to_string(), json!(count))
            })
            .collect::<serde_json::Map<_, _>>();
        plan_tasks.push(json!({"task_id": row["task_id"], "engine_calls": calls}));
    }
    for row in cohort_stage["navigation_targets"].as_array().unwrap() {
        plan_tasks.push(json!({
            "task_id": row["target_id"],
            "engine_calls": {"github": 1, "arxiv": 0, "openalex": 0, "wikipedia": 0}
        }));
    }
    let acquisition_plan = json!({
        "schema": "coverage-study-acquisition-plan/1",
        "stage_uuid": stage_uuid,
        "tasks": plan_tasks,
    });
    let acquisition_plan_bytes = serde_json::to_vec(&acquisition_plan).unwrap();
    assert_eq!(
        sha256(&acquisition_plan_bytes),
        registration["pins"]["acquisition_plan"]
    );

    let preacquisition = json!({
        "schema": "coverage-preacquisition-input-manifest/1",
        "stage_uuid": stage_uuid,
        "protocol_sha256": protocol_sha256,
        "cohorts_sha256": cohorts_sha256,
        "task_ids": task_ids,
        "band_companion_sha256": sha256(&fs::read(&artifacts["band_companion"]).unwrap()),
        "initial_registration_sha256": sha256(&registration_bytes),
    });
    let preacquisition_bytes = serde_json::to_vec(&preacquisition).unwrap();
    let preview_path = repository_root()
        .join("docs/experiments/evidence/coverage-first-study/prospective-2026-10-13-band-companion-v3")
        .join(stage_kind)
        .join("acquisition-manifest-v2-preview.json");
    let mut acquisition_manifest: Value =
        serde_json::from_slice(&fs::read(preview_path).unwrap()).unwrap();
    acquisition_manifest["stage"] = json!(stage_kind);
    acquisition_manifest["stage_uuid"] = json!(stage_uuid);
    acquisition_manifest["source_revision"] = json!(source_revision);
    acquisition_manifest["source_closure_sha256"] = json!(sha256(&closure_bytes));
    acquisition_manifest["protocol_sha256"] = json!(protocol_sha256);
    acquisition_manifest["cohorts_sha256"] = json!(cohorts_sha256);
    acquisition_manifest["input_manifest_sha256"] = json!(sha256(&preacquisition_bytes));
    acquisition_manifest["acquisition_plan_sha256"] = json!(sha256(&acquisition_plan_bytes));
    acquisition_manifest["research_cases"] = cohort_stage["research_cases"].clone();
    acquisition_manifest["navigation_targets"] = cohort_stage["navigation_targets"].clone();
    let mut acquisition_manifest_bytes = serde_json::to_vec(&acquisition_manifest).unwrap();
    acquisition_manifest_bytes.push(b'\n');
    let manifest_sha256 = sha256(&acquisition_manifest_bytes);
    let manifest_path = root.join("acquisition-manifest.json");
    fs::write(&manifest_path, &acquisition_manifest_bytes).unwrap();
    let plan_path = root.join("acquisition-plan.json");
    fs::write(&plan_path, &acquisition_plan_bytes).unwrap();

    let bundle_bytes = serde_json::to_vec(&json!({
        "schema": "slopsearx-coverage-engine-replay/1",
        "mode": "synthetic-scenario",
        "scenarios": [],
    }))
    .unwrap();
    let bundle_sha256 = sha256(&bundle_bytes);
    fs::write(root.join(format!("{bundle_sha256}.json")), &bundle_bytes).unwrap();
    let acquisition_operations = task_ids
        .iter()
        .map(|id| json!({"operation_id": id, "bundle_sha256": bundle_sha256}))
        .collect::<Vec<_>>();
    let replay_index = json!({
        "schema": "slopsearx-coverage-acquisition-replay-index/1",
        "stage_uuid": stage_uuid,
        "manifest_sha256": manifest_sha256,
        "operations": acquisition_operations,
    });
    let replay_index_bytes = serde_json::to_vec(&replay_index).unwrap();
    let replay_index_sha256 = sha256(&replay_index_bytes);
    let replay_index_path = root.join("acquisition-replay-index.json");
    fs::write(&replay_index_path, &replay_index_bytes).unwrap();
    let preview_snapshots = root.join("preview-snapshots");
    let preview = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
        .args(["replay-acquisition-stage"])
        .arg(&manifest_path)
        .arg(&manifest_sha256)
        .arg(&plan_path)
        .arg(&replay_index_path)
        .arg(&replay_index_sha256)
        .args(["--snapshots"])
        .arg(&preview_snapshots)
        .output()
        .unwrap();
    assert!(
        !preview.status.success(),
        "the empty replay fixture should remain inconclusive"
    );
    let preview_receipt: Value = serde_json::from_slice(&preview.stdout).unwrap();
    assert_eq!(preview_receipt["provider_requests"], 0);
    let snapshot_index_sha256 = preview_receipt["snapshot_index"]["sha256"]
        .as_str()
        .unwrap();

    let selector_archive = root.join("selector-archive");
    fs::create_dir(&selector_archive).unwrap();
    let selector_template = json!({
        "schema": "slopsearx-coverage-offline-selector-archive-template/1",
        "stage_uuid": stage_uuid,
        "source_revision": source_revision,
        "registration_sha256": sha256(&registration_bytes),
        "operations": registration["operation_ids"].as_array().unwrap().iter().map(|id| json!({
            "operation_id": id,
            "receipt_sha256": null,
        })).collect::<Vec<_>>(),
    });
    let selector_template_bytes = serde_json::to_vec(&selector_template).unwrap();
    let selector_template_sha256 = sha256(&selector_template_bytes);
    let selector_template_path = root.join("selector-archive-template.json");
    fs::write(&selector_template_path, selector_template_bytes).unwrap();

    let identity_bytes = fs::read(&artifacts["candidate_identity"]).unwrap();
    let capture_manifest = json!({
        "candidate_endpoint_sha256": sha256(b"registered synthetic offline endpoint fixture"),
        "candidate_identity_sha256": sha256(&identity_bytes),
        "cohorts_sha256": cohorts_sha256,
        "protocol_sha256": protocol_sha256,
        "schema": "coverage-source-capture-manifest/1",
        "source_revision": source_revision,
        "sources": [],
        "stage": stage_kind,
        "stage_uuid": stage_uuid,
    });
    let mut capture_manifest_bytes = serde_json::to_vec(&capture_manifest).unwrap();
    capture_manifest_bytes.push(b'\n');
    let capture_manifest_sha256 = sha256(&capture_manifest_bytes);
    let capture_manifest_path = root.join("capture-manifest.json");
    fs::write(&capture_manifest_path, &capture_manifest_bytes).unwrap();
    let identity: Value = serde_json::from_slice(&identity_bytes).unwrap();
    let health_body = serde_json::to_string(&json!({
        "status": "ok",
        "runtime": identity["runtime"],
    }))
    .unwrap();
    let capture_fixture = json!({
        "schema": "slopsearx-coverage-source-capture-fixture/1",
        "stage_uuid": stage_uuid,
        "manifest_sha256": capture_manifest_sha256,
        "health": {
            "operation_id": "health",
            "request_body_sha256": sha256(b""),
            "result": {"kind": "response", "status": 200, "body": health_body},
        },
        "scrapes": [],
    });
    let capture_fixture_bytes = serde_json::to_vec(&capture_fixture).unwrap();
    let capture_fixture_sha256 = sha256(&capture_fixture_bytes);
    let capture_fixture_path = root.join("capture-fixture.json");
    fs::write(&capture_fixture_path, capture_fixture_bytes).unwrap();

    let pairs_input = cohort_stage["research_cases"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let mut critical_checks = Vec::new();
            for facet in row["critical_facets"].as_array().unwrap() {
                let facet_id = facet["facet_id"].as_str().unwrap();
                for (check_index, description) in facet["critical_checks"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .enumerate()
                {
                    critical_checks.push(json!({
                        "id": format!("{facet_id}-C{}", check_index + 1),
                        "description": description,
                    }));
                }
            }
            let task_question = row["task_question"].as_str().unwrap();
            json!({
                "task_index": index + 1,
                "task_id": row["task_id"],
                "task_question": row["search_query"],
                "purpose": format!("{}\n{}", task_question, row["purpose"].as_str().unwrap()),
                "critical_checks": critical_checks,
                "source_id_by_card_id": {},
            })
        })
        .collect::<Vec<_>>();
    let pairs_input_bytes = serde_json::to_vec(&pairs_input).unwrap();
    let pairs_input_sha256 = sha256(&pairs_input_bytes);
    let pairs_input_path = root.join("answer-pairs-input.json");
    fs::write(&pairs_input_path, pairs_input_bytes).unwrap();
    let answer_archive = root.join("answer-archive");
    fs::create_dir(&answer_archive).unwrap();

    let fixture = json!({
        "schema": "slopsearx-coverage-offline-stage-fixture/1",
        "provenance": "synthetic-offline-test",
        "stage_uuid": stage_uuid,
        "source_revision": source_revision,
        "acquisition": {
            "replay_index": {"path": "acquisition-replay-index.json", "sha256": replay_index_sha256},
            "replay_index_sha256": replay_index_sha256,
        },
        "selector": {
            "archive": "selector-archive",
            "archive_template": {"path": "selector-archive-template.json", "sha256": selector_template_sha256},
            "archive_template_sha256": selector_template_sha256,
        },
        "capture": {
            "manifest": {"path": "capture-manifest.json", "sha256": capture_manifest_sha256},
            "fixture": {"path": "capture-fixture.json", "sha256": capture_fixture_sha256},
            "fixture_sha256": capture_fixture_sha256,
        },
        "answers": {
            "pairs_input": {"path": "answer-pairs-input.json", "sha256": pairs_input_sha256},
            "pairs_input_sha256": pairs_input_sha256,
            "archive": "answer-archive",
            "response_receipt_sha256": {},
        },
    });
    let fixture_bytes = serde_json::to_vec(&fixture).unwrap();
    let fixture_sha256 = sha256(&fixture_bytes);
    let fixture_path = root.join("offline-stage-fixture.json");
    fs::write(&fixture_path, fixture_bytes).unwrap();
    let _ = snapshot_index_sha256;
    (fixture_path, fixture_sha256, root)
}

#[cfg(unix)]
fn reseal_answer_archive_for_capture_source_failure(
    fixture_path: &Path,
    fixture_root: &Path,
    stage_uuid: &str,
    source_revision: &str,
    task_id: &str,
    source_id: &str,
) -> String {
    use std::os::unix::fs::PermissionsExt;

    let fixture: Value = serde_json::from_slice(&fs::read(fixture_path).unwrap()).unwrap();
    let pairs_path = fixture_root.join(fixture["answers"]["pairs_input"]["path"].as_str().unwrap());
    let mut pairs: Value = serde_json::from_slice(&fs::read(&pairs_path).unwrap()).unwrap();
    let task = pairs
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|row| row["task_id"] == task_id)
        .unwrap();
    task["captures"][source_id] = json!({
        "state": "source_response_failure",
        "context": null,
        "context_sha256": null,
    });
    task["expected_capture_inventory_sha256"] =
        json!(sha256(&serde_json::to_vec(&task["captures"]).unwrap()));
    let pairs_bytes = serde_json::to_vec(&pairs).unwrap();
    fs::write(&pairs_path, &pairs_bytes).unwrap();
    let pairs_sha256 = sha256(&pairs_bytes);
    let binary = env!("CARGO_BIN_EXE_ssx-coverage-replay");
    let pairs_output = accepted_process(
        Command::new(binary)
            .arg("prepare-answer-pairs")
            .arg(&pairs_path)
            .arg(&pairs_sha256),
        "prepare answer pairs for source-failure fixture",
    );
    let prompt_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/experiments/evidence/EXP-100/answerer-prompt.txt");
    let prompt = fs::read_to_string(prompt_path).unwrap();
    let request_tasks = pairs_output["pairs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|pair| {
            let answers = pair["answers"]
                .as_array()
                .unwrap()
                .iter()
                .map(|answer| {
                    let body_json = serde_json::to_string(&answer["body"]).unwrap();
                    json!({
                        "arm": answer["arm"],
                        "body_json": body_json,
                        "body_sha256": answer["body_sha256"],
                    })
                })
                .collect::<Vec<_>>();
            json!({"task": pair["answers"][0]["body"]["task"], "answers": answers})
        })
        .collect::<Vec<_>>();
    let request_input_path = fixture_root.join("answer-request-fixture-input.json");
    let request_input_pin = write_json_document(
        &request_input_path,
        &json!({"prompt": prompt, "tasks": request_tasks}),
    );
    let requests = accepted_process(
        Command::new(binary)
            .arg("prepare-answer-requests")
            .arg(&request_input_path)
            .arg(&request_input_pin),
        "prepare answer requests for source-failure fixture",
    );
    let archive = fixture_root.join(fixture["answers"]["archive"].as_str().unwrap());
    let _ = fs::remove_dir_all(&archive);
    fs::create_dir(&archive).unwrap();
    fs::set_permissions(&archive, fs::Permissions::from_mode(0o700)).unwrap();
    let mut receipt_pins = serde_json::Map::new();
    for operation in requests["operations"].as_array().unwrap() {
        let operation_id = operation["operation_id"].as_str().unwrap();
        let content = if operation_id.starts_with("readiness-") {
            json!({"ready": true})
        } else {
            let task_id = operation_id
                .strip_prefix("answer-")
                .unwrap()
                .rsplit_once('-')
                .unwrap()
                .0;
            let checks = pairs
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["task_id"] == task_id)
                .unwrap()["critical_checks"]
                .as_array()
                .unwrap()
                .iter()
                .map(|check| {
                    json!({
                        "facet_id": check["id"],
                        "conclusion": "The synthetic fixture does not establish external evidence.",
                        "claims": [],
                    })
                })
                .collect::<Vec<_>>();
            json!({"facets": checks})
        };
        let response_body = serde_json::to_vec(&json!({
            "choices": [{"message": {"content": content.to_string()}}],
            "usage": {"prompt_tokens": 12, "completion_tokens": 3, "total_tokens": 15},
        }))
        .unwrap();
        let receipt_pin = write_pinned_archive_response(
            &archive,
            stage_uuid,
            source_revision,
            operation_id,
            operation["request_sha256"].as_str().unwrap(),
            &response_body,
        );
        receipt_pins.insert(operation_id.to_owned(), json!(receipt_pin));
    }
    let mut updated_fixture = fixture;
    updated_fixture["answers"]["pairs_input"]["sha256"] = json!(pairs_sha256);
    updated_fixture["answers"]["pairs_input_sha256"] = json!(pairs_sha256);
    updated_fixture["answers"]["response_receipt_sha256"] = Value::Object(receipt_pins);
    write_json_document(fixture_path, &updated_fixture)
}

#[cfg(unix)]
#[test]
fn offline_stage_process_stops_at_inconclusive_acquisition() {
    let scratch = Scratch::new();
    let (config, _, artifacts) = registered_frozen_v4_config(&scratch, "development");
    let (checkout, config_pin) = synthetic_frozen_checkout(&config, &artifacts, &scratch);
    let (fixture_path, fixture_pin, _) =
        offline_inconclusive_fixture(&scratch, &config, &artifacts);
    let output = scratch.0.join("offline-acquisition-output");
    let result = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
        .args(["replay-registered-frozen-stage", "--config"])
        .arg(&config)
        .args(["--config-sha256", &config_pin, "--checkout"])
        .arg(&checkout)
        .args(["--fixture"])
        .arg(&fixture_path)
        .args(["--fixture-sha256", &fixture_pin, "--output-directory"])
        .arg(&output)
        .output()
        .unwrap();
    assert!(!result.status.success());
    let receipt: Value = serde_json::from_slice(&result.stdout).unwrap_or_else(|error| {
        panic!(
            "acquisition-inconclusive replay emitted no JSON receipt: {error}; stderr: {}",
            String::from_utf8_lossy(&result.stderr)
        )
    });
    assert_eq!(receipt["status"], "offline-replay-inconclusive");
    assert_eq!(receipt["fixture_provenance"], "synthetic-offline-test");
    assert_eq!(
        receipt["fixture_provenance_basis"],
        "declared-only-not-independently-verified"
    );
    assert_eq!(receipt["acquisition"]["receipt"]["status"], "inconclusive");
    for key in [
        "selector_inputs",
        "selector_replay",
        "capture_schedule",
        "capture_replay",
        "capture_contexts",
        "answer_pairs",
        "answer_requests",
    ] {
        assert_eq!(
            receipt[key]["status"],
            "not-run-after-inconclusive-acquisition"
        );
    }
    assert_eq!(
        receipt["downstream"]["status"],
        "not-run-after-inconclusive-acquisition"
    );
    assert_eq!(receipt["provider_requests"], 0);
    assert_eq!(receipt["quality_credit"], false);
    assert_eq!(receipt["product_authorized"], false);
    assert!(output.join("artifact-inventory.json").is_file());
    assert!(output.join("offline-stage-replay.json").is_file());
    assert!(!output.join("selector-archive-index.json").exists());
    assert!(!output.join("capture-schedule.json").exists());
    assert!(!output.join("answer-pairs.json").exists());

    let fixture_root = fixture_path.parent().unwrap();
    let fixture: Value = serde_json::from_slice(&fs::read(&fixture_path).unwrap()).unwrap();
    let input = registered_stage_synthetic_input(&fixture, fixture_root);
    let path = fixture_root.join("registered-inconclusive-stage.json");
    let pin = write_json_document(&path, &input);
    let native_output = scratch.0.join("native-inconclusive-acquisition");
    let native =
        run_native_registered_stage(&config, &config_pin, &checkout, &path, &pin, &native_output);
    assert!(!native.status.success());
    let summary: Value = serde_json::from_slice(&native.stdout).unwrap();
    assert_eq!(summary["status"], "offline-replay-inconclusive");
    let phases = summary["phases"].as_array().unwrap();
    assert_eq!(phases[0]["state"], "evidence-retained");
    assert_eq!(phases[1]["state"], "not-run-after-inconclusive-acquisition");
    assert_eq!(phases[8]["state"], "not-run");
    assert!(!native_output.join("capture-manifest.json").exists());
    assert!(!native_output.join("answer-pairs-input.json").exists());
}

#[cfg(unix)]
#[test]
fn offline_stage_process_replays_complete_acquisition_to_inconclusive_selector() {
    let scratch = Scratch::new();
    let (config, _, artifacts) = registered_frozen_v4_config(&scratch, "development");
    let (checkout, config_pin) = synthetic_frozen_checkout(&config, &artifacts, &scratch);
    let (fixture_path, _, fixture_root) = offline_success_fixture(&scratch, &config, &artifacts);
    let template_path = fixture_root.join("selector-archive-template.json");
    let selector_archive = fixture_root.join("selector-archive");
    let stage_uuid =
        serde_json::from_slice::<Value>(&fs::read(&fixture_path).unwrap()).unwrap()["stage_uuid"]
            .as_str()
            .unwrap()
            .to_owned();
    let mut template: Value = serde_json::from_slice(&fs::read(&template_path).unwrap()).unwrap();
    for operation in template["operations"].as_array_mut().unwrap() {
        operation["receipt_sha256"] = Value::Null;
    }
    let template_pin = write_json_document(&template_path, &template);
    fs::remove_dir_all(selector_archive.join(stage_uuid)).unwrap();
    let mut fixture: Value = serde_json::from_slice(&fs::read(&fixture_path).unwrap()).unwrap();
    fixture["selector"]["archive_template"]["sha256"] = json!(template_pin);
    fixture["selector"]["archive_template_sha256"] = json!(template_pin);
    let fixture_pin = write_json_document(&fixture_path, &fixture);
    let output = scratch.0.join("offline-selector-output");
    let result = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
        .args(["replay-registered-frozen-stage", "--config"])
        .arg(&config)
        .args(["--config-sha256", &config_pin, "--checkout"])
        .arg(&checkout)
        .args(["--fixture"])
        .arg(&fixture_path)
        .args(["--fixture-sha256", &fixture_pin, "--output-directory"])
        .arg(&output)
        .output()
        .unwrap();
    assert!(!result.status.success());
    let receipt: Value = serde_json::from_slice(&result.stdout).unwrap_or_else(|error| {
        panic!(
            "selector-inconclusive replay emitted no JSON receipt: {error}; stderr: {}",
            String::from_utf8_lossy(&result.stderr)
        )
    });
    assert_eq!(receipt["status"], "offline-replay-inconclusive");
    assert_eq!(receipt["acquisition"]["receipt"]["status"], "complete");
    assert_eq!(
        receipt["selector_replay"]["receipt"]["status"],
        "inconclusive"
    );
    assert_eq!(
        receipt["capture_replay"]["status"],
        "not-run-after-inconclusive-selector"
    );
    assert_eq!(
        receipt["answer_pairs"]["status"],
        "not-run-after-inconclusive-selector"
    );
    assert_eq!(
        receipt["downstream"]["status"],
        "not-run-after-inconclusive-selector"
    );
    assert_eq!(receipt["provider_requests"], 0);
    assert_eq!(receipt["quality_credit"], false);
    assert_eq!(receipt["product_authorized"], false);
    assert!(output.join("artifact-inventory.json").is_file());
    assert!(output.join("offline-stage-replay.json").is_file());
    assert!(!output.join("capture-schedule.json").exists());
    assert!(!output.join("answer-pairs.json").exists());

    let manifest_path = fixture_root.join("capture-manifest.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    manifest["sources"] = json!([{"url": "https://example.invalid/extra"}]);
    let manifest_pin = write_json_document(&manifest_path, &manifest);
    let capture_fixture_path = fixture_root.join("capture-fixture.json");
    let mut capture_fixture: Value =
        serde_json::from_slice(&fs::read(&capture_fixture_path).unwrap()).unwrap();
    capture_fixture["manifest_sha256"] = json!(manifest_pin);
    let capture_fixture_pin = write_json_document(&capture_fixture_path, &capture_fixture);
    let mut outer: Value = serde_json::from_slice(&fs::read(&fixture_path).unwrap()).unwrap();
    outer["capture"]["manifest"]["sha256"] = json!(manifest_pin);
    outer["capture"]["fixture"]["sha256"] = json!(capture_fixture_pin);
    outer["capture"]["fixture_sha256"] = json!(capture_fixture_pin);
    let outer_pin = write_json_document(&fixture_path, &outer);
    let tampered_output = scratch.0.join("tampered-offline-output");
    let tampered = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
        .args(["replay-registered-frozen-stage", "--config"])
        .arg(&config)
        .args(["--config-sha256", &config_pin, "--checkout"])
        .arg(&checkout)
        .args(["--fixture"])
        .arg(&fixture_path)
        .args(["--fixture-sha256", &outer_pin, "--output-directory"])
        .arg(&tampered_output)
        .output()
        .unwrap();
    assert!(!tampered.status.success());
    assert!(
        String::from_utf8_lossy(&tampered.stderr)
            .contains("offline capture inventory differs from frozen result count")
    );
    assert!(!tampered_output.join("offline-stage-replay.json").exists());
}

#[cfg(unix)]
#[test]
fn offline_stage_process_stops_after_terminal_incomplete_capture() {
    let scratch = Scratch::new();
    let (config, _, artifacts) = registered_frozen_v4_config(&scratch, "development");
    let (checkout, config_pin) = synthetic_frozen_checkout(&config, &artifacts, &scratch);
    let (fixture_path, _, fixture_root) = offline_success_fixture(&scratch, &config, &artifacts);
    let capture_fixture_path = fixture_root.join("capture-fixture.json");
    let mut capture_fixture: Value =
        serde_json::from_slice(&fs::read(&capture_fixture_path).unwrap()).unwrap();
    assert!(!capture_fixture["scrapes"].as_array().unwrap().is_empty());
    capture_fixture["scrapes"][0]["result"]["body"] = json!("not-json");
    let capture_fixture_pin = write_json_document(&capture_fixture_path, &capture_fixture);
    let mut fixture: Value = serde_json::from_slice(&fs::read(&fixture_path).unwrap()).unwrap();
    fixture["capture"]["fixture"]["sha256"] = json!(capture_fixture_pin);
    fixture["capture"]["fixture_sha256"] = json!(capture_fixture_pin);
    let fixture_pin = write_json_document(&fixture_path, &fixture);
    let output = scratch.0.join("offline-terminal-capture-output");
    let result = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
        .args(["replay-registered-frozen-stage", "--config"])
        .arg(&config)
        .args(["--config-sha256", &config_pin, "--checkout"])
        .arg(&checkout)
        .args(["--fixture"])
        .arg(&fixture_path)
        .args(["--fixture-sha256", &fixture_pin, "--output-directory"])
        .arg(&output)
        .output()
        .unwrap();
    assert!(!result.status.success());
    let receipt: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(receipt["status"], "offline-replay-inconclusive");
    assert_eq!(receipt["acquisition"]["receipt"]["status"], "complete");
    assert_eq!(receipt["selector_replay"]["receipt"]["status"], "complete");
    assert_eq!(
        receipt["capture_replay"]["receipt"]["status"],
        "terminal-incomplete"
    );
    assert_eq!(
        receipt["capture_contexts"]["status"],
        "not-run-after-incomplete-capture"
    );
    assert_eq!(
        receipt["answer_pairs"]["status"],
        "not-run-after-incomplete-capture"
    );
    assert_eq!(
        receipt["downstream"]["status"],
        "not-run-after-incomplete-capture"
    );
    assert_eq!(receipt["provider_requests"], 0);
    assert_eq!(receipt["quality_credit"], false);
    assert_eq!(receipt["product_authorized"], false);
    assert!(output.join("capture-inventory.json").is_file());
    assert!(output.join("offline-stage-replay.json").is_file());
    assert!(output.join("artifact-inventory.json").is_file());
    assert!(!output.join("capture-contexts-input.json").exists());
    assert!(!output.join("answer-pairs.json").exists());
    assert!(!output.join("answer-request-input.json").exists());
}

#[cfg(unix)]
#[test]
fn offline_stage_process_continues_after_ordinary_capture_source_failure_without_gate_credit() {
    let scratch = Scratch::new();
    let (config, _, artifacts) = registered_frozen_v4_config(&scratch, "development");
    let (checkout, config_pin) = synthetic_frozen_checkout(&config, &artifacts, &scratch);
    let (fixture_path, _, fixture_root) = offline_success_fixture(&scratch, &config, &artifacts);
    let capture_fixture_path = fixture_root.join("capture-fixture.json");
    let mut capture_fixture: Value =
        serde_json::from_slice(&fs::read(&capture_fixture_path).unwrap()).unwrap();
    assert!(!capture_fixture["scrapes"].as_array().unwrap().is_empty());
    capture_fixture["scrapes"][0]["result"]["status"] = json!(500);
    let capture_fixture_pin = write_json_document(&capture_fixture_path, &capture_fixture);
    let mut fixture: Value = serde_json::from_slice(&fs::read(&fixture_path).unwrap()).unwrap();
    fixture["capture"]["fixture"]["sha256"] = json!(capture_fixture_pin);
    fixture["capture"]["fixture_sha256"] = json!(capture_fixture_pin);
    let _fixture_pin = write_json_document(&fixture_path, &fixture);
    let manifest: Value =
        serde_json::from_slice(&fs::read(fixture_root.join("capture-manifest.json")).unwrap())
            .unwrap();
    let failed_operation = capture_fixture["scrapes"][0]["operation_id"]
        .as_str()
        .unwrap()
        .strip_prefix("source-")
        .unwrap()
        .parse::<usize>()
        .unwrap();
    let failed_source = &manifest["sources"][failed_operation - 1];
    let fixture_pin = reseal_answer_archive_for_capture_source_failure(
        &fixture_path,
        &fixture_root,
        fixture["stage_uuid"].as_str().unwrap(),
        fixture["source_revision"].as_str().unwrap(),
        failed_source["task_id"].as_str().unwrap(),
        failed_source["source_id"].as_str().unwrap(),
    );
    let output = scratch.0.join("offline-source-failure-output");
    let result = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
        .args(["replay-registered-frozen-stage", "--config"])
        .arg(&config)
        .args(["--config-sha256", &config_pin, "--checkout"])
        .arg(&checkout)
        .args(["--fixture"])
        .arg(&fixture_path)
        .args(["--fixture-sha256", &fixture_pin, "--output-directory"])
        .arg(&output)
        .output()
        .unwrap();
    assert!(!result.status.success());
    let receipt: Value = serde_json::from_slice(&result.stdout).unwrap_or_else(|error| {
        panic!(
            "source-failure replay emitted no JSON receipt: {error}; stderr: {}",
            String::from_utf8_lossy(&result.stderr)
        )
    });
    assert_eq!(receipt["status"], "offline-replay-inconclusive");
    assert_eq!(
        receipt["capture_replay"]["receipt"]["status"],
        "complete-with-source-failures"
    );
    assert_eq!(
        receipt["capture_contexts"]["receipt"]["stage_uuid"],
        receipt["stage_uuid"]
    );
    assert_eq!(receipt["answer_replays"].as_array().unwrap().len(), 18);
    assert!(
        receipt["answer_replays"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["process_exit_success"] == true)
    );
    assert_eq!(receipt["provider_requests"], 0);
    assert_eq!(receipt["quality_credit"], false);
    assert_eq!(receipt["product_authorized"], false);
    assert_eq!(receipt["terminal_handoff"]["authority_created"], false);
    assert!(output.join("capture-contexts-input.json").is_file());
    assert!(output.join("answer-pairs.json").is_file());
}

#[cfg(unix)]
#[test]
fn offline_stage_process_completes_synthetic_registered_replay_and_rejects_resealed_task_tamper() {
    let scratch = Scratch::new();
    let (config, _config_pin, artifacts) = registered_frozen_v4_config(&scratch, "development");
    let (checkout, config_pin) = synthetic_frozen_checkout(&config, &artifacts, &scratch);
    let (fixture_path, fixture_pin, fixture_root) =
        offline_success_fixture(&scratch, &config, &artifacts);
    let output = scratch.0.join("offline-success-output");
    let result = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
        .args(["replay-registered-frozen-stage", "--config"])
        .arg(&config)
        .args(["--config-sha256", &config_pin, "--checkout"])
        .arg(&checkout)
        .args(["--fixture"])
        .arg(&fixture_path)
        .args(["--fixture-sha256", &fixture_pin, "--output-directory"])
        .arg(&output)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "offline coordinator success fixture: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let receipt: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(
        receipt["status"],
        "offline-replay-complete-awaiting-native-gate-calculation"
    );
    assert_eq!(receipt["fixture_provenance"], "synthetic-offline-test");
    assert_eq!(
        receipt["fixture_provenance_basis"],
        "declared-only-not-independently-verified"
    );
    assert_eq!(receipt["synthetic_fixture"], true);
    assert_eq!(receipt["provider_requests"], 0);
    assert_eq!(receipt["fresh_execution_authorized"], false);
    assert_eq!(receipt["quality_credit"], false);
    assert_eq!(receipt["product_authorized"], false);
    assert_eq!(receipt["acquisition"]["receipt"]["status"], "complete");
    assert_eq!(
        receipt["acquisition"]["fixture_provenance_basis"],
        receipt["fixture_provenance_basis"]
    );
    assert_eq!(receipt["selector_inputs"]["receipt"]["status"], "complete");
    assert_eq!(receipt["selector_replay"]["receipt"]["status"], "complete");
    assert_eq!(receipt["capture_replay"]["receipt"]["status"], "complete");
    assert_eq!(
        receipt["capture_contexts"]["receipt"]["schema"],
        "slopsearx-coverage-capture-contexts/1"
    );
    assert_eq!(
        receipt["capture_contexts"]["receipt"]["provider_requests"],
        0
    );
    assert_eq!(
        receipt["answer_pairs"]["receipt"]["schema"],
        "slopsearx-coverage-answer-pairs/1"
    );
    assert_eq!(
        receipt["answer_requests"]["receipt"]["schema"],
        "slopsearx-coverage-answer-request-schedule/1"
    );
    assert_eq!(receipt["answer_replays"].as_array().unwrap().len(), 18);
    assert!(
        receipt["answer_replays"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| {
                row["process_exit_success"] == true
                    && row["fixture_provenance_basis"] == "declared-only-not-independently-verified"
                    && matches!(
                        row["status"].as_str(),
                        Some("readiness-complete" | "answer-structurally-valid")
                    )
                    && row["receipt"]["provider_requests"] == 0
            })
    );
    assert_eq!(
        receipt["terminal_handoff"]["status"],
        "native-gate-calculation-not-present"
    );
    assert_eq!(receipt["terminal_handoff"]["authority_created"], false);
    let generated_snapshot_pin = receipt["acquisition"]["receipt"]["snapshot_index"]["sha256"]
        .as_str()
        .unwrap();
    assert_eq!(
        receipt["selector_inputs"]["receipt"]["snapshot_index_sha256"],
        generated_snapshot_pin
    );
    assert_eq!(
        receipt["selector_replay"]["receipt"]["snapshot_index_sha256"],
        generated_snapshot_pin
    );
    let inventory_bytes = fs::read(output.join("artifact-inventory.json")).unwrap();
    assert_eq!(
        sha256(&inventory_bytes),
        receipt["artifact_inventory"]["sha256"]
    );
    assert!(
        receipt["artifact_inventory"]["file_count"]
            .as_u64()
            .unwrap()
            > 0
    );

    let pair_input_path = fixture_root.join("answer-pairs-input.json");
    let original_pairs_raw = fs::read(&pair_input_path).unwrap();
    let original_pairs: Value = serde_json::from_slice(&original_pairs_raw).unwrap();
    let original_fixture: Value =
        serde_json::from_slice(&fs::read(&fixture_path).unwrap()).unwrap();
    for (case, field, replacement) in [
        (
            "query",
            "task_question",
            json!("a resealed question that differs from the registered cohort"),
        ),
        (
            "check",
            "critical_checks",
            json!([{"id": "D27-Q01-F1-C1", "description": "a resealed check outside the registered cohort"}]),
        ),
    ] {
        let mut pairs = original_pairs.clone();
        pairs[0][field] = replacement;
        let pairs_bytes = serde_json::to_vec(&pairs).unwrap();
        fs::write(&pair_input_path, &pairs_bytes).unwrap();
        let pairs_pin = sha256(&pairs_bytes);
        let mut fixture = original_fixture.clone();
        fixture["answers"]["pairs_input"]["sha256"] = json!(pairs_pin);
        fixture["answers"]["pairs_input_sha256"] = json!(pairs_pin);
        let fixture_pin = write_json_document(&fixture_path, &fixture);
        let tampered_output = scratch
            .0
            .join(format!("offline-resealed-{case}-tamper-output"));
        let tampered = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
            .args(["replay-registered-frozen-stage", "--config"])
            .arg(&config)
            .args(["--config-sha256", &config_pin, "--checkout"])
            .arg(&checkout)
            .args(["--fixture"])
            .arg(&fixture_path)
            .args(["--fixture-sha256", &fixture_pin, "--output-directory"])
            .arg(&tampered_output)
            .output()
            .unwrap();
        assert!(!tampered.status.success(), "accepted resealed {case}");
        assert!(
            String::from_utf8_lossy(&tampered.stderr)
                .contains("offline answer task text or checks differ from verified cohort"),
            "resealed {case} did not fail at cohort binding: {}",
            String::from_utf8_lossy(&tampered.stderr)
        );
        assert!(!tampered_output.exists());
    }

    // Re-seal both nested capture files and the top-level fixture so these
    // cases reach frozen-result binding instead of failing only at a digest.
    fs::write(&pair_input_path, &original_pairs_raw).unwrap();
    let capture_manifest_path = fixture_root.join("capture-manifest.json");
    let capture_fixture_path = fixture_root.join("capture-fixture.json");
    let original_capture_manifest: Value =
        serde_json::from_slice(&fs::read(&capture_manifest_path).unwrap()).unwrap();
    let original_capture_fixture: Value =
        serde_json::from_slice(&fs::read(&capture_fixture_path).unwrap()).unwrap();
    for (field, replacement) in [
        ("title", json!("a resealed title outside the frozen result")),
        (
            "engine",
            json!("a-resealed-engine-outside-the-frozen-result"),
        ),
    ] {
        let mut capture_manifest = original_capture_manifest.clone();
        capture_manifest["sources"][0][field] = replacement;
        let capture_manifest_sha256 =
            write_json_document(&capture_manifest_path, &capture_manifest);

        let mut capture_fixture = original_capture_fixture.clone();
        capture_fixture["manifest_sha256"] = json!(capture_manifest_sha256);
        let capture_fixture_sha256 = write_json_document(&capture_fixture_path, &capture_fixture);

        let mut fixture = original_fixture.clone();
        fixture["capture"]["manifest"]["sha256"] = json!(capture_manifest_sha256);
        fixture["capture"]["fixture"]["sha256"] = json!(capture_fixture_sha256);
        fixture["capture"]["fixture_sha256"] = json!(capture_fixture_sha256);
        let fixture_pin = write_json_document(&fixture_path, &fixture);
        let tampered_output = scratch
            .0
            .join(format!("offline-resealed-capture-{field}-tamper-output"));
        let tampered = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
            .args(["replay-registered-frozen-stage", "--config"])
            .arg(&config)
            .args(["--config-sha256", &config_pin, "--checkout"])
            .arg(&checkout)
            .args(["--fixture"])
            .arg(&fixture_path)
            .args(["--fixture-sha256", &fixture_pin, "--output-directory"])
            .arg(&tampered_output)
            .output()
            .unwrap();
        assert!(!tampered.status.success(), "accepted resealed {field}");
        assert!(
            String::from_utf8_lossy(&tampered.stderr)
                .contains("offline capture source does not bind to the registered frozen result"),
            "resealed {field} did not fail at frozen-result binding: {}",
            String::from_utf8_lossy(&tampered.stderr)
        );
        assert!(!tampered_output.join("offline-stage-replay.json").exists());
    }
}

#[cfg(unix)]
fn registered_stage_synthetic_input(fixture: &Value, root: &Path) -> Value {
    let capture_path = root.join(fixture["capture"]["manifest"]["path"].as_str().unwrap());
    let capture: Value = serde_json::from_slice(&fs::read(capture_path).unwrap()).unwrap();
    let mut input = fixture.clone();
    input["schema"] = json!("slopsearx-coverage-registered-stage-offline-input/1");
    input["capture"].as_object_mut().unwrap().remove("manifest");
    input["capture"]["synthetic_candidate_endpoint_sha256"] =
        capture["candidate_endpoint_sha256"].clone();
    let answers = input["answers"].as_object_mut().unwrap();
    answers.remove("pairs_input");
    answers.remove("pairs_input_sha256");
    input
}

#[cfg(unix)]
fn run_native_registered_stage(
    config: &Path,
    config_pin: &str,
    checkout: &Path,
    input: &Path,
    pin: &str,
    output: &Path,
) -> Output {
    // Checkout verification uses the trusted system Git executable internally.
    // Strip caller PATH and Python environment from the normal operator process.
    Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
        .env_clear()
        .env("PATH", "/no-python-no-user-tools")
        .args(["run-registered-stage", "--config"])
        .arg(config)
        .args(["--config-sha256", config_pin, "--checkout"])
        .arg(checkout)
        .arg("--offline-input")
        .arg(input)
        .args(["--offline-input-sha256", pin, "--output-directory"])
        .arg(output)
        .output()
        .unwrap()
}

#[cfg(unix)]
#[test]
fn native_registered_stage_derives_pairs_and_publishes_bound_handoff_without_python() {
    let scratch = Scratch::new();
    let (config, _, artifacts) = registered_frozen_v4_config(&scratch, "development");
    let (checkout, config_pin) = synthetic_frozen_checkout(&config, &artifacts, &scratch);
    let (fixture, _, root) = offline_success_fixture(&scratch, &config, &artifacts);
    let fixture: Value = serde_json::from_slice(&fs::read(&fixture).unwrap()).unwrap();
    let mut input = registered_stage_synthetic_input(&fixture, &root);
    let path = root.join("registered-stage-input.json");
    let pin = write_json_document(&path, &input);
    let dest = scratch.0.join("native-stage-evidence");

    let result = run_native_registered_stage(&config, &config_pin, &checkout, &path, &pin, &dest);
    assert!(
        result.status.success(),
        "native registered stage: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let summary: Value = serde_json::from_slice(&result.stdout).unwrap();
    let persisted: Value =
        serde_json::from_slice(&fs::read(dest.join("registered-stage-execution.json")).unwrap())
            .unwrap();
    assert_eq!(persisted, summary);
    assert_eq!(
        summary["schema"],
        "slopsearx-coverage-registered-stage-execution/1"
    );
    assert_eq!(
        summary["status"],
        "offline-replay-complete-awaiting-native-gate-calculation"
    );
    assert_eq!(summary["provider_requests"], 0);
    assert_eq!(summary["fixture_provenance"], "synthetic-offline-test");
    assert_eq!(summary["fixture_sha256"], pin);
    assert_eq!(summary["config_sha256"], config_pin);
    assert_eq!(
        summary["producer_executable_sha256"],
        sha256(&fs::read(env!("CARGO_BIN_EXE_ssx-coverage-replay")).unwrap())
    );
    assert_eq!(
        summary["terminal_handoff"]["terminal_gate"],
        "not-calculated"
    );
    assert_eq!(summary["terminal_handoff"]["authority_created"], false);
    assert_eq!(
        summary["terminal_handoff"]["answer_quality_grades"],
        "not-provided"
    );
    assert_eq!(summary["admission_created"], false);
    assert_eq!(
        fs::read(dest.join("capture-manifest.json")).unwrap(),
        fs::read(root.join("capture-manifest.json")).unwrap()
    );
    assert_eq!(
        fs::read(dest.join("answer-pairs-input.json")).unwrap(),
        fs::read(root.join("answer-pairs-input.json")).unwrap()
    );

    let inventory = fs::read(dest.join("artifact-inventory.json")).unwrap();
    assert_eq!(summary["artifact_inventory"]["sha256"], sha256(&inventory));
    let inventory: Value = serde_json::from_slice(&inventory).unwrap();
    let phases = summary["phases"].as_array().unwrap();
    assert_eq!(
        phases
            .iter()
            .map(|phase| phase["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "acquisition",
            "selector_inputs",
            "selector_replay",
            "capture_schedule",
            "capture_replay",
            "capture_contexts",
            "answer_pairs",
            "answer_requests",
            "answer_replays",
        ]
    );
    for phase in phases {
        assert_eq!(phase["state"], "evidence-retained");
        let file = phase["evidence"]["path"].as_str().unwrap();
        let bytes = fs::read(dest.join(file)).unwrap();
        assert_eq!(phase["evidence"]["sha256"], sha256(&bytes));
        assert_eq!(inventory["files"][file], phase["evidence"]["sha256"]);
    }
    let read_phase =
        |file| -> Value { serde_json::from_slice(&fs::read(dest.join(file)).unwrap()).unwrap() };
    assert_eq!(
        read_phase("phase-selector-inputs.json")["receipt"]["operations"]
            .as_array()
            .unwrap()
            .len(),
        13
    );
    assert_eq!(
        read_phase("phase-answer-replays.json")
            .as_array()
            .unwrap()
            .len(),
        18
    );

    let before = fs::read(dest.join("registered-stage-execution.json")).unwrap();
    let repeated = run_native_registered_stage(&config, &config_pin, &checkout, &path, &pin, &dest);
    assert!(!repeated.status.success());
    assert!(String::from_utf8_lossy(&repeated.stderr).contains("directory must be fresh"));
    assert_eq!(
        fs::read(dest.join("registered-stage-execution.json")).unwrap(),
        before
    );

    // Fully resealing the top-level input cannot replace observations bound
    // to the actual registered capture and paired request material.
    input["capture"]["synthetic_candidate_endpoint_sha256"] = json!("f".repeat(64));
    let changed = write_json_document(&path, &input);
    let tampered_dest = scratch.0.join("native-stage-resealed");
    let result = run_native_registered_stage(
        &config,
        &config_pin,
        &checkout,
        &path,
        &changed,
        &tampered_dest,
    );
    assert!(!result.status.success());
    assert!(
        !tampered_dest
            .join("registered-stage-execution.json")
            .exists()
    );
    assert!(!tampered_dest.join("answer-pairs-input.json").exists());

    // A synthetic replay archive is not a retained native collection.
    input["provenance"] = json!("retained-native-collection");
    input["acquisition"] = json!({
        "collection":"answer-archive", "admission_sha256":"a".repeat(64), "evidence_sha256":"b".repeat(64),
    });
    input["capture"] =
        json!({"retained_contexts":{"path":"capture-contexts-input.json","sha256":"c".repeat(64)}});
    let fake_pin = write_json_document(&path, &input);
    let fake_dest = scratch.0.join("native-stage-invalid-collection");
    let result = run_native_registered_stage(
        &config,
        &config_pin,
        &checkout,
        &path,
        &fake_pin,
        &fake_dest,
    );
    assert!(!result.status.success());
    assert!(result.stdout.is_empty());
    assert!(!fake_dest.join("registered-stage-execution.json").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn native_operator_reads_a_separate_custodians_bound_response_before_claiming() {
    use std::time::{Duration, Instant};
    use time::{OffsetDateTime, format_description::well_known::Rfc3339};

    let scratch = Scratch::new();
    fs::set_permissions(&scratch.0, fs::Permissions::from_mode(0o700)).unwrap();
    let (config_path, _, artifacts) = registered_frozen_v4_config(&scratch, "development");
    let (checkout, _) = synthetic_frozen_checkout(&config_path, &artifacts, &scratch);
    let mut config: Value = serde_json::from_slice(&fs::read(&config_path).unwrap()).unwrap();
    let executable = Path::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"));
    let executable_pin = sha256(&fs::read(executable).unwrap());
    config["native_frozen_collection"] =
        json!({"executable":executable,"executable_sha256":executable_pin});
    let config_bytes = serde_json::to_vec(&config).unwrap();
    fs::write(&config_path, &config_bytes).unwrap();
    set_private_file_mode(&config_path);
    let config_pin = sha256(&config_bytes);
    let make_private = |path: &Path| {
        fs::create_dir(path).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    };
    for root in config["directories"].as_object().unwrap().values() {
        make_private(Path::new(root.as_str().unwrap()));
    }

    let authority = scratch.0.join("separate-fixture-custodian");
    make_private(&authority);
    let write_private = |path: &Path, raw: &[u8]| {
        fs::write(path, raw).unwrap();
        set_private_file_mode(path);
        sha256(raw)
    };
    let canonical = |value: Value| {
        ssx_json::canonical_json_text(&value.to_string(), ssx_json::JsonProfile::Utf8Compact)
            .unwrap()
    };
    let mono = nix::time::clock_gettime(nix::time::ClockId::CLOCK_MONOTONIC).unwrap();
    let monotonic = mono.tv_sec() as f64 + mono.tv_nsec() as f64 / 1_000_000_000.0 - 2.0;
    let started = OffsetDateTime::now_utc() - time::Duration::seconds(2);
    let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap();
    let clock_pin = write_private(
        &authority.join("clock.json"),
        &canonical(json!({
            "schema":"coverage-frozen-collection-stage-clock/1",
            "stage_started_monotonic":monotonic,"stage_deadline_monotonic":monotonic+28_800.0,
            "stage_started_utc":started.format(&Rfc3339).unwrap(),
            "stage_deadline_utc":(started+time::Duration::seconds(28_800)).format(&Rfc3339).unwrap(),
            "clock_origin_sha256":sha256(boot.trim().as_bytes()),
        })),
    );
    let stage = config["stage_uuid"].as_str().unwrap();
    let mut control = canonical(json!({
        "schema":"coverage-native-operator-control/1","stage_uuid":stage,
        "source_revision":config["source_revision"],"config_sha256":config_pin,
        "executable_sha256":executable_pin,"clock_sha256":clock_pin,
    }));
    control.push(b'\n');
    let control_pin = write_private(&authority.join("operator.json"), &control);

    let output_root = scratch.0.join("native-output");
    let mut child = Command::new(executable)
        .env_clear()
        .env("PATH", "/no-python-no-user-tools")
        .args(["run-registered-stage", "--config"])
        .arg(&config_path)
        .args(["--config-sha256", &config_pin, "--checkout"])
        .arg(&checkout)
        .arg("--authority-directory")
        .arg(&authority)
        .args(["--authority-sha256", &control_pin, "--output-directory"])
        .arg(&output_root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stage_root =
        Path::new(config["directories"]["stage_inventory"].as_str().unwrap()).join(stage);
    let requests = stage_root.join("authority-requests");
    let request_path = requests.join("acquisition.request.json");
    let deadline = Instant::now() + Duration::from_secs(15);
    let raw = loop {
        if let Ok(raw) = fs::read(&request_path) {
            break raw;
        }
        if child.try_wait().unwrap().is_some() || Instant::now() >= deadline {
            let _ = child.kill();
            let result = child.wait_with_output().unwrap();
            panic!(
                "no acquisition authority request: {}",
                String::from_utf8_lossy(&result.stderr)
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    };

    // The fixture custodian supplies an accurately bound envelope around an
    // unusable descriptor. This cannot initialize or call a provider adapter.
    let acquisition = authority.join("acquisition");
    make_private(&acquisition);
    let descriptor_pin = write_private(&acquisition.join("descriptor.json"), b"{}\n");
    let mut response = canonical(json!({
        "schema":"coverage-native-operator-response/1","scope":"acquisition",
        "stage_uuid":stage,"request_sha256":sha256(&raw),
        "artifacts":{"descriptor.json":descriptor_pin},
    }));
    response.push(b'\n');
    let response_pin = write_private(&acquisition.join("response.json"), &response);
    write_private(
        &acquisition.join("response.ready"),
        format!("{response_pin}\n").as_bytes(),
    );
    fs::rename(
        acquisition.join("response.ready"),
        acquisition.join("response.sha256"),
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("operator did not consume the independent response");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let result = child.wait_with_output().unwrap();
    assert!(!result.status.success());
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("invalid native acquisition descriptor"),
        "{}",
        String::from_utf8_lossy(&result.stderr),
    );
    let request: Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(request["scope"], "acquisition");
    assert_eq!(request["stage_uuid"], stage);
    assert_eq!(request["config_sha256"], config_pin);
    let report: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(report["status"], "inconclusive");
    assert_eq!(report["phases"][0]["status"], "refused-or-incomplete");
    assert!(
        report["phases"].as_array().unwrap()[1..]
            .iter()
            .all(|phase| phase["status"] == "not-invoked")
    );
    assert!(!stage_root.join("collection").exists());
    assert!(!requests.join("late-registration.request.json").exists());
    let leases = Path::new(config["directories"]["lease_root"].as_str().unwrap());
    assert_eq!(fs::read_dir(leases).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn offline_stage_process_verifies_confirmation_receipt_and_rejects_resealed_mismatch() {
    for material_set in [
        "research-task-use-method-materials",
        "input-corrected-method-materials",
    ] {
        verify_confirmation_receipt_process_for_material_set(material_set);
    }
}

#[cfg(unix)]
fn verify_confirmation_receipt_process_for_material_set(material_set: &str) {
    use std::os::unix::fs::PermissionsExt;

    let scratch = Scratch::new();
    let (config_path, _, artifacts) = registered_frozen_v4_config_from_material_sets(
        &scratch,
        "confirmation",
        material_set,
        material_set,
        material_set,
    );
    let (checkout, _) = synthetic_frozen_checkout(&config_path, &artifacts, &scratch);
    let mut config: Value = serde_json::from_slice(&fs::read(&config_path).unwrap()).unwrap();
    let development_stage_uuid = fresh_synthetic_stage_uuid();
    assert_ne!(development_stage_uuid, config["stage_uuid"]);
    assert!(
        !config["forbidden_stage_uuids"]
            .as_array()
            .unwrap()
            .contains(&json!(development_stage_uuid))
    );
    let receipt_path = scratch.0.join("synthetic-development-pass-receipt.json");
    let receipt = json!({
        "schema": "coverage-study-development-gate-receipt/1",
        "stage_uuid": development_stage_uuid,
        "stage_kind": "development",
        "status": "passed",
        "protocol_sha256": sha256(&fs::read(&artifacts["protocol"]).unwrap()),
        "source_revision": config["source_revision"],
        "source_closure_sha256": sha256(&fs::read(&artifacts["qualified_source_closure"]).unwrap()),
        "result_sha256": sha256(b"synthetic confirmation test receipt"),
    });
    let receipt_bytes = serde_json::to_vec(&receipt).unwrap();
    fs::write(&receipt_path, &receipt_bytes).unwrap();
    fs::set_permissions(&receipt_path, fs::Permissions::from_mode(0o600)).unwrap();
    config["development_stage_uuid"] = json!(development_stage_uuid);
    config["development_receipt_sha256"] = json!(sha256(&receipt_bytes));
    config["private_paths"]["development_pass_receipt"] = json!(receipt_path.to_string_lossy());
    let config_bytes = serde_json::to_vec(&config).unwrap();
    fs::write(&config_path, &config_bytes).unwrap();
    set_private_file_mode(&config_path);
    let config_pin = sha256(&config_bytes);
    let (fixture_path, fixture_pin, _) =
        offline_success_fixture(&scratch, &config_path, &artifacts);

    let accepted_output = scratch
        .0
        .join("confirmation-offline-verified-receipt-output");
    let accepted = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
        .args(["replay-registered-frozen-stage", "--config"])
        .arg(&config_path)
        .args(["--config-sha256", &config_pin, "--checkout"])
        .arg(&checkout)
        .args(["--fixture"])
        .arg(&fixture_path)
        .args(["--fixture-sha256", &fixture_pin, "--output-directory"])
        .arg(&accepted_output)
        .output()
        .unwrap();
    assert!(!accepted.status.success());
    assert!(
        String::from_utf8_lossy(&accepted.stderr)
            .contains("offline verified cohort critical check count invalid"),
        "valid receipt did not pass receipt verification and stop at the registered cohort contract: {}",
        String::from_utf8_lossy(&accepted.stderr)
    );
    assert!(accepted.stdout.is_empty());
    assert!(!accepted_output.exists());

    let source: Value = serde_json::from_slice(&fs::read(&fixture_path).unwrap()).unwrap();
    let fixture_root = fixture_path.parent().unwrap();
    let input = registered_stage_synthetic_input(&source, fixture_root);
    let path = fixture_root.join("registered-confirmation-input.json");
    let pin = write_json_document(&path, &input);
    let native_output = scratch.0.join("confirmation-native-registered-stage");
    let native = run_native_registered_stage(
        &config_path,
        &config_pin,
        &checkout,
        &path,
        &pin,
        &native_output,
    );
    assert!(!native.status.success());
    assert!(
        String::from_utf8_lossy(&native.stderr)
            .contains("offline verified cohort critical check count invalid")
    );
    assert!(native.stdout.is_empty());
    assert!(!native_output.exists());

    #[cfg(target_os = "linux")]
    {
        let mut connected_config = config.clone();
        let executable = Path::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"));
        connected_config["native_frozen_collection"] = json!({
            "executable": executable, "executable_sha256": sha256(&fs::read(executable).unwrap()),
        });
        let connected_config_path = scratch.0.join("confirmation-native-operator-config.json");
        let connected_config_bytes = serde_json::to_vec(&connected_config).unwrap();
        fs::write(&connected_config_path, &connected_config_bytes).unwrap();
        set_private_file_mode(&connected_config_path);
        let connected_config_pin = sha256(&connected_config_bytes);
        let authority = scratch.0.join("unused-independent-authority");
        let output = scratch.0.join("confirmation-native-operator-output");
        let connected = Command::new(executable)
            .env_clear()
            .env("PATH", "/no-python-no-user-tools")
            .args(["run-registered-stage", "--config"])
            .arg(&connected_config_path)
            .args(["--config-sha256", &connected_config_pin, "--checkout"])
            .arg(&checkout)
            .arg("--authority-directory")
            .arg(&authority)
            .args(["--authority-sha256", &"0".repeat(64), "--output-directory"])
            .arg(&output)
            .output()
            .unwrap();
        assert!(!connected.status.success());
        assert!(
            String::from_utf8_lossy(&connected.stderr)
                .contains("offline verified cohort critical check count invalid"),
            "registered confirmation refusal diverged: {}",
            String::from_utf8_lossy(&connected.stderr),
        );
        assert!(connected.stdout.is_empty());
        assert!(!authority.exists());
        assert!(!output.exists());
        let stage = config["stage_uuid"].as_str().unwrap();
        for name in [
            "stage_inventory",
            "operator_handoff",
            "lease_root",
            "capture_receipts",
        ] {
            let root = Path::new(config["directories"][name].as_str().unwrap());
            assert!(!root.join(stage).exists(), "unexpected claim in {name}");
        }
    }

    let mut mismatched_receipt = receipt;
    mismatched_receipt["protocol_sha256"] = json!("f".repeat(64));
    let mismatched_bytes = serde_json::to_vec(&mismatched_receipt).unwrap();
    fs::write(&receipt_path, &mismatched_bytes).unwrap();
    fs::set_permissions(&receipt_path, fs::Permissions::from_mode(0o600)).unwrap();
    config["development_receipt_sha256"] = json!(sha256(&mismatched_bytes));
    let mismatched_config_bytes = serde_json::to_vec(&config).unwrap();
    fs::write(&config_path, &mismatched_config_bytes).unwrap();
    set_private_file_mode(&config_path);
    let mismatched_config_pin = sha256(&mismatched_config_bytes);
    let rejected_output = scratch.0.join("confirmation-offline-mismatch-output");
    let rejected = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
        .args(["replay-registered-frozen-stage", "--config"])
        .arg(&config_path)
        .args(["--config-sha256", &mismatched_config_pin, "--checkout"])
        .arg(&checkout)
        .args(["--fixture"])
        .arg(&fixture_path)
        .args(["--fixture-sha256", &fixture_pin, "--output-directory"])
        .arg(&rejected_output)
        .output()
        .unwrap();
    assert!(!rejected.status.success());
    assert!(
        String::from_utf8_lossy(&rejected.stderr)
            .contains("operator-config-development-receipt-binding-mismatch"),
        "wrongly rebound receipt did not fail closed: {}",
        String::from_utf8_lossy(&rejected.stderr)
    );
    assert!(rejected.stdout.is_empty());
    assert!(!rejected_output.exists());
}

#[cfg(unix)]
#[test]
fn verify_operator_inputs_frozen_v4_refuses_mode_companion_and_source_pin_drift() {
    for (mutation, expected) in [
        ("mixed", "operator-plan-input-mode-not-supported"),
        ("saved", "operator-plan-input-mode-not-supported"),
    ] {
        let scratch = Scratch::new();
        let (config, _, artifacts) = registered_frozen_v4_config(&scratch, "development");
        let mut protocol: Value =
            serde_json::from_slice(&fs::read(&artifacts["protocol"]).unwrap()).unwrap();
        if mutation == "mixed" {
            protocol["pool_input_mode_by_stage"]["confirmation"] = json!("live-acquisition/1");
        } else {
            protocol["pool_input_mode_by_stage"]["development"] = json!("saved-corpus/1");
        }
        let bytes = serde_json::to_vec(&protocol).unwrap();
        fs::write(&artifacts["protocol"], &bytes).unwrap();
        let registration = &artifacts["initial_registration"];
        update_registration_pin(registration, "protocol", &sha256(&bytes));
        let pin = repin_config_to_registration(&config, registration);
        let output = invoke(&config, &pin);
        assert!(
            !output.status.success(),
            "{mutation} mode unexpectedly passed"
        );
        assert!(String::from_utf8_lossy(&output.stderr).contains(expected));
        assert!(output.stdout.is_empty());
    }

    let scratch = Scratch::new();
    let (config, _, artifacts) = registered_frozen_v4_config(&scratch, "development");
    let mut config_value: Value = serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
    config_value["paths"]
        .as_object_mut()
        .unwrap()
        .remove("band_companion");
    let config_bytes = serde_json::to_vec(&config_value).unwrap();
    fs::write(&config, &config_bytes).unwrap();
    set_private_file_mode(&config);
    let output = invoke(&config, &sha256(&config_bytes));
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("operator-source-closure-companion-path-mismatch")
    );
    assert!(output.stdout.is_empty());
    assert!(artifacts["band_companion"].exists());

    let scratch = Scratch::new();
    let (config, _, artifacts) = registered_frozen_v4_config(&scratch, "development");
    let mut closure: Value =
        serde_json::from_slice(&fs::read(&artifacts["qualified_source_closure"]).unwrap()).unwrap();
    closure["source_pins"]
        .as_object_mut()
        .unwrap()
        .remove("coverage_band_companion");
    let closure_bytes = serde_json::to_vec(&closure).unwrap();
    fs::write(&artifacts["qualified_source_closure"], &closure_bytes).unwrap();
    let registration = &artifacts["initial_registration"];
    update_registration_pin(
        registration,
        "qualified_source_closure",
        &sha256(&closure_bytes),
    );
    let pin = repin_config_to_registration(&config, registration);
    let output = invoke(&config, &pin);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("operator-source-closure-code-pin-shape")
    );
    assert!(output.stdout.is_empty());

    let scratch = Scratch::new();
    let (config, _, artifacts) = registered_frozen_v4_config(&scratch, "development");
    let mut companion = fs::read(&artifacts["band_companion"]).unwrap();
    companion[0] = if companion[0] == b'{' { b'[' } else { b'{' };
    let companion_sha = sha256(&companion);
    fs::write(&artifacts["band_companion"], &companion).unwrap();
    let closure_path = &artifacts["qualified_source_closure"];
    let mut closure: Value = serde_json::from_slice(&fs::read(closure_path).unwrap()).unwrap();
    closure["material_pins"]["band_companion"] = json!(companion_sha);
    let closure_bytes = serde_json::to_vec(&closure).unwrap();
    fs::write(closure_path, &closure_bytes).unwrap();
    let registration = &artifacts["initial_registration"];
    update_registration_pin(
        registration,
        "qualified_source_closure",
        &sha256(&closure_bytes),
    );
    let mut registration_value: Value =
        serde_json::from_slice(&fs::read(registration).unwrap()).unwrap();
    registration_value["band_companion_sha256"] = json!(companion_sha);
    fs::write(
        registration,
        serde_json::to_vec(&registration_value).unwrap(),
    )
    .unwrap();
    let pin = repin_config_to_registration(&config, registration);
    let output = invoke(&config, &pin);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("operator-frozen-pool-companion-binding-mismatch")
    );
    assert!(output.stdout.is_empty());

    let scratch = Scratch::new();
    let (config, _, artifacts) = registered_frozen_v4_config(&scratch, "development");
    let (checkout, _) = synthetic_frozen_checkout(&config, &artifacts, &scratch);
    let closure_path = &artifacts["qualified_source_closure"];
    let mut closure: Value = serde_json::from_slice(&fs::read(closure_path).unwrap()).unwrap();
    closure["source_pins"]["coverage_band_companion"] = json!("0".repeat(64));
    let closure_bytes = serde_json::to_vec(&closure).unwrap();
    fs::write(closure_path, &closure_bytes).unwrap();
    let registration = &artifacts["initial_registration"];
    update_registration_pin(
        registration,
        "qualified_source_closure",
        &sha256(&closure_bytes),
    );
    let pin = repin_config_to_registration(&config, registration);
    let output = invoke_with_checkout(&config, &pin, Some(&checkout));
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("operator-checkout-qualified-source-pin-mismatch")
    );
    assert!(output.stdout.is_empty());

    let scratch = Scratch::new();
    let (config, _, artifacts) = registered_frozen_v4_config(&scratch, "development");
    let (checkout, _) = synthetic_frozen_checkout(&config, &artifacts, &scratch);
    let mut config_value: Value = serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
    config_value["native_frozen_collection"] = json!({
        "executable": "/not-executed/native-collector",
        "executable_sha256": "0".repeat(64),
        "unexpected": true,
    });
    let config_bytes = serde_json::to_vec(&config_value).unwrap();
    fs::write(&config, &config_bytes).unwrap();
    set_private_file_mode(&config);
    let output = invoke_with_checkout(&config, &sha256(&config_bytes), Some(&checkout));
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("operator-config-native-option-invalid")
    );
    assert!(output.stdout.is_empty());
}

#[cfg(unix)]
#[test]
fn verify_operator_inputs_checkout_mode_rejects_unsafe_private_root_without_creation() {
    let scratch = Scratch::new();
    let (config, _, artifacts) = synthetic_registered_config(&scratch);
    let (checkout, _) = synthetic_checkout(&config, &artifacts, &scratch);
    let target = scratch.0.join("private-root-target");
    fs::create_dir(&target).unwrap();
    let link = scratch.0.join("answer_archive");
    std::os::unix::fs::symlink(&target, &link).unwrap();

    let mut config_value: Value = serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
    config_value["directories"]["answer_archive"] = json!(link.to_string_lossy());
    let bytes = serde_json::to_vec(&config_value).unwrap();
    fs::write(&config, &bytes).unwrap();
    set_private_file_mode(&config);
    let pin = sha256(&bytes);
    let output = invoke_with_checkout(&config, &pin, Some(&checkout));
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("operator-private-root-unsafe"));
    assert!(output.stdout.is_empty());
    assert!(target.is_dir());
    assert!(!link.join("new-root").exists());
}

#[cfg(unix)]
#[test]
fn verify_operator_inputs_checkout_mode_rejects_wrong_revision_dirty_and_untracked() {
    for mutation in ["wrong-revision", "dirty-tracked", "untracked"] {
        let scratch = Scratch::new();
        let (config, _, artifacts) = synthetic_registered_config(&scratch);
        let (checkout, pin) = synthetic_checkout(&config, &artifacts, &scratch);
        let (expected, path) = match mutation {
            "wrong-revision" => {
                git_fixture(
                    &checkout,
                    &["commit", "--quiet", "--allow-empty", "-m", "wrong revision"],
                );
                ("operator-checkout-revision-mismatch", None)
            }
            "dirty-tracked" => {
                fs::write(
                    checkout.join("filter-probe.py"),
                    b"modified tracked fixture\n",
                )
                .unwrap();
                ("operator-checkout-not-clean", None)
            }
            "untracked" => {
                let untracked = checkout.join("untracked.py");
                fs::write(&untracked, b"untracked fixture\n").unwrap();
                ("operator-checkout-not-clean", Some(untracked))
            }
            _ => unreachable!(),
        };
        let output = invoke_with_checkout(&config, &pin, Some(&checkout));
        assert!(
            !output.status.success(),
            "{mutation} checkout unexpectedly passed"
        );
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(expected),
            "{mutation}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stdout.is_empty());
        if let Some(path) = path {
            assert!(path.exists());
        }
    }
}

#[cfg(unix)]
#[test]
fn verify_operator_inputs_checkout_mode_rejects_include_before_helper_execution() {
    let scratch = Scratch::new();
    let (config, _, artifacts) = synthetic_registered_config(&scratch);
    let (checkout, pin) = synthetic_checkout(&config, &artifacts, &scratch);
    let marker = scratch.0.join("filter-helper-invoked");
    let helper = scratch.0.join("configured-filter");
    fs::write(
        &helper,
        format!("#!/bin/sh\nprintf called > '{}'\ncat\n", marker.display()),
    )
    .unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(
        checkout.join(".git/info/attributes"),
        b"filter-probe.py filter=operator-test\n",
    )
    .unwrap();
    fs::write(
        checkout.join(".git/filter-config"),
        format!(
            "[filter \"operator-test\"]\nclean = {}\nsmudge = cat\n",
            helper.display()
        ),
    )
    .unwrap();
    git_fixture(
        &checkout,
        &["config", "--local", "include.path", "filter-config"],
    );
    fs::write(
        checkout.join("filter-probe.py"),
        b"changed tracked fixture\n",
    )
    .unwrap();

    let output = invoke_with_checkout(&config, &pin, Some(&checkout));
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("operator-checkout-git-config-include-unsupported")
    );
    assert!(output.stdout.is_empty());
    assert!(
        !marker.exists(),
        "configured Git filter helper was executed"
    );
}

#[cfg(unix)]
#[test]
fn verify_operator_inputs_refuses_tampered_registered_plan_components() {
    for (mutation, expected_error) in [
        ("candidate", "operator-candidate-identity-invalid"),
        ("candidate-duplicate", "operator-candidate-identity-invalid"),
        ("protocol", "operator-protocol-invalid"),
        (
            "cohort-task",
            "operator-registration-task-inventory-mismatch",
        ),
        ("cohort-duplicate", "operator-cohort-json-invalid"),
        (
            "operation-order",
            "operator-registration-operation-inventory-mismatch",
        ),
        (
            "capture-order",
            "operator-capture-plan-task-inventory-mismatch",
        ),
        ("capture-duplicate", "operator-capture-plan-json-invalid"),
    ] {
        let scratch = Scratch::new();
        let (config, _pin, artifacts) = synthetic_registered_config(&scratch);
        let registration_path = &artifacts["initial_registration"];
        match mutation {
            "candidate" => {
                let mut identity: Value =
                    serde_json::from_slice(&fs::read(&artifacts["candidate_identity"]).unwrap())
                        .unwrap();
                identity["runtime"]["model"] = json!("unregistered-model");
                let mut bytes = serde_json::to_vec(&identity).unwrap();
                bytes.push(b'\n');
                fs::write(&artifacts["candidate_identity"], bytes).unwrap();
            }
            "candidate-duplicate" => {
                let bytes = add_nested_duplicate(
                    &fs::read(&artifacts["candidate_identity"]).unwrap(),
                    "runtime",
                );
                fs::write(&artifacts["candidate_identity"], bytes).unwrap();
            }
            "protocol" => {
                let mut protocol: Value =
                    serde_json::from_slice(&fs::read(&artifacts["protocol"]).unwrap()).unwrap();
                protocol["capture"]["response_bytes"] = json!(17);
                let bytes = serde_json::to_vec(&protocol).unwrap();
                fs::write(&artifacts["protocol"], &bytes).unwrap();
                update_registration_pin(registration_path, "protocol", &sha256(&bytes));
            }
            "cohort-task" => {
                let mut cohorts: Value =
                    serde_json::from_slice(&fs::read(&artifacts["cohorts"]).unwrap()).unwrap();
                cohorts["stages"][0]["research_cases"][0]["task_id"] = json!("D-R99");
                let cohort_bytes = serde_json::to_vec(&cohorts).unwrap();
                fs::write(&artifacts["cohorts"], &cohort_bytes).unwrap();
                let mut protocol: Value =
                    serde_json::from_slice(&fs::read(&artifacts["protocol"]).unwrap()).unwrap();
                protocol["cohorts_sha256"] = json!(sha256(&cohort_bytes));
                let protocol_bytes = serde_json::to_vec(&protocol).unwrap();
                fs::write(&artifacts["protocol"], &protocol_bytes).unwrap();
                update_registration_pin(registration_path, "protocol", &sha256(&protocol_bytes));
            }
            "cohort-duplicate" => {
                let bytes = add_nested_duplicate(
                    &fs::read(&artifacts["cohorts"]).unwrap(),
                    "decision_context",
                );
                fs::write(&artifacts["cohorts"], &bytes).unwrap();
                let mut protocol: Value =
                    serde_json::from_slice(&fs::read(&artifacts["protocol"]).unwrap()).unwrap();
                protocol["cohorts_sha256"] = json!(sha256(&bytes));
                let protocol_bytes = serde_json::to_vec(&protocol).unwrap();
                fs::write(&artifacts["protocol"], &protocol_bytes).unwrap();
                update_registration_pin(registration_path, "protocol", &sha256(&protocol_bytes));
            }
            "operation-order" => {
                let mut registration: Value =
                    serde_json::from_slice(&fs::read(registration_path).unwrap()).unwrap();
                registration["operation_ids"][0] = json!("wrong-operation");
                fs::write(
                    registration_path,
                    serde_json::to_vec(&registration).unwrap(),
                )
                .unwrap();
            }
            "capture-order" => {
                let mut capture: Value =
                    serde_json::from_slice(&fs::read(&artifacts["capture_plan"]).unwrap()).unwrap();
                capture["tasks"].as_array_mut().unwrap().swap(0, 1);
                let bytes = serde_json::to_vec(&capture).unwrap();
                fs::write(&artifacts["capture_plan"], &bytes).unwrap();
                update_registration_pin(registration_path, "capture_plan", &sha256(&bytes));
            }
            "capture-duplicate" => {
                let bytes =
                    add_nested_duplicate(&fs::read(&artifacts["capture_plan"]).unwrap(), "tasks");
                fs::write(&artifacts["capture_plan"], &bytes).unwrap();
                update_registration_pin(registration_path, "capture_plan", &sha256(&bytes));
            }
            _ => unreachable!(),
        }
        let pin = repin_config_to_registration(&config, registration_path);
        let output = invoke(&config, &pin);
        assert!(!output.status.success(), "{mutation} unexpectedly passed");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(expected_error),
            "{mutation}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stdout.is_empty());
        assert!(!scratch.0.join("stage_inventory").exists());
        assert!(!scratch.0.join("lease_root").exists());
    }
}

#[cfg(unix)]
#[test]
fn verify_operator_inputs_refuses_historical_pretty_acquisition_plan_pin() {
    let scratch = Scratch::new();
    let (config, _pin, artifacts) = registered_config(&scratch);
    canonicalize_candidate_identity(&artifacts["candidate_identity"]);
    let pin = repin_config_to_registration(&config, &artifacts["initial_registration"]);
    let output = invoke(&config, &pin);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("operator-acquisition-plan-pin-mismatch")
    );
    assert!(output.stdout.is_empty());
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
fn coverage_replay_help_lists_operator_commands_once() {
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
    assert_eq!(
        help.matches(
            "ssx-coverage-replay verify-operator-inputs --config PATH --config-sha256 SHA256 [--checkout PATH]"
        )
        .count(),
        1
    );
    assert_eq!(
        help.matches(
            "ssx-coverage-replay replay-registered-frozen-stage --config PATH --config-sha256 SHA256 --checkout PATH --fixture PATH --fixture-sha256 SHA256 --output-directory PATH"
        )
        .count(),
        1
    );
    assert_eq!(
        help.matches(
            "ssx-coverage-replay inspect-answer-stage-handoff --config PATH --config-sha256 SHA256 --checkout PATH --answer-pair-input PATH --answer-pair-input-sha256 SHA256 [--native-request-sha256 SHA256 --native-executable-sha256 SHA256 [--active-registration-sha256 SHA256]] (Linux; read-only)"
        )
        .count(),
        1
    );
    assert_eq!(
        help.matches(
            "ssx-coverage-replay execute-registered-answer-stage --config PATH --config-sha256 SHA256 --checkout PATH --answer-pair-input PATH --answer-pair-input-sha256 SHA256 [--native-request-sha256 SHA256 --native-executable-sha256 SHA256 [--active-registration-sha256 SHA256]] (Linux)"
        )
        .count(),
        1
    );
    assert_eq!(
        help.matches(
            "ssx-coverage-replay prepare-registered-frozen-pairs --config PATH --config-sha256 SHA256 --checkout PATH --retained-input PATH --retained-input-sha256 SHA256 --output-directory PATH (Unix)"
        )
        .count(),
        1
    );
    assert_eq!(
        help.matches(
            "ssx-coverage-replay prepare-frozen-answer-pair-input PIPELINE SHA256 INPUT SHA256"
        )
        .count(),
        1
    );
    assert_eq!(
        help.matches("ssx-coverage-replay guarded-driver --status")
            .count(),
        1
    );
    assert_eq!(
        help.matches("ssx-coverage-replay inspect-saved-origin COLLECTION CAPTURE")
            .count(),
        1
    );
    assert_eq!(
        help.matches("ssx-coverage-replay guarded-driver inspect --config PATH --config-sha256 SHA256 --checkout PATH")
            .count(),
        1
    );
}

// Produce the handoff through the same native producer used for independently pinned inputs.
fn answer_stage_fixture_material(
    stage: &str,
    scratch: &Scratch,
) -> (Vec<u8>, Vec<u8>, Vec<String>, PathBuf, String) {
    let input_dir = scratch.0.join("independent-pair-input");
    fs::create_dir(&input_dir).unwrap();
    #[cfg(unix)]
    fs::set_permissions(&input_dir, fs::Permissions::from_mode(0o700)).unwrap();
    let context = "Public evidence é 🦀";
    let captures = json!({"s1":{"state":"success","context":context,"context_sha256":sha256(context.as_bytes())}});
    let tasks = (1..=8)
        .map(|i| {
            json!({
                "task_index":i,"task_id":format!("R{i}"),"task_question":"Synthetic query é",
                "purpose":"fixture","critical_checks":[{"id":"F01","description":"check"}],
                "card_ids":["c1"],"source_id_by_card_id":{"c1":"s1"},"captures":captures,
                "expected_capture_inventory_sha256":sha256(&serde_json::to_vec(&captures).unwrap()),
                "orders":{"w0":["c1"],"candidate":["c1"]}
            })
        })
        .collect::<Vec<_>>();
    let input = serde_json::to_vec(&json!(tasks)).unwrap();
    let input_path = input_dir.join("pairs.json");
    fs::write(&input_path, &input).unwrap();
    #[cfg(unix)]
    set_private_file_mode(&input_path);
    let input_pin = sha256(&input);
    let output = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
        .arg("prepare-answer-material")
        .arg(&input_path)
        .arg(&input_pin)
        .arg(stage)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let material = output.stdout.strip_suffix(b"\n").unwrap().to_vec();
    let doc: Value = serde_json::from_slice(&material).unwrap();
    let operations = fixture_answer_operations(&doc);
    let operation_ids = operations
        .iter()
        .map(|row| row["operation_id"].as_str().unwrap().to_owned())
        .collect();
    let manifest = serde_json::to_vec(
        &json!({"endpoint_security_mode":"https-required","operations":operations}),
    )
    .unwrap();
    (material, manifest, operation_ids, input_path, input_pin)
}

fn fixture_answer_operations(material: &Value) -> Vec<Value> {
    let prompt = include_str!("../../../docs/experiments/evidence/EXP-100/answerer-prompt.txt");
    let mut operations = Vec::new();
    let mut append = |id: String, task: &str, arm: Option<&str>, system: &str, user: String| {
        let request = serde_json::to_vec(&json!({
            "model":"free",
            "messages":[{"role":"system","content":system},{"role":"user","content":user}],
            "max_tokens":8192,"temperature":0,"response_format":{"type":"json_object"},
        }))
        .unwrap();
        operations.push(json!({
            "slot":operations.len()+1,"operation_id":id,"task_id":task,"arm":arm,
            "kind":if arm.is_some() {"answer"} else {"readiness"},
            "request_body_sha256":sha256(&request),"request_bytes":request.len(),
        }));
    };
    for slot in 1..=2 {
        append(
            format!("readiness-{slot}"),
            &format!("neutral-{slot}"),
            None,
            r#"Return exactly the JSON object {"ready":true}."#,
            "This is a synthetic endpoint readiness check, not study evidence.".into(),
        );
    }
    for task in material["tasks"].as_array().unwrap() {
        let id = task["task_id"].as_str().unwrap();
        let answers = task["answers"].as_array().unwrap();
        assert_eq!(answers.len(), 2);
        for (index, arm) in ["w0", "candidate"].into_iter().enumerate() {
            let body: Value = serde_json::from_slice(
                &STANDARD
                    .decode(answers[index]["body_base64"].as_str().unwrap())
                    .unwrap(),
            )
            .unwrap();
            let user = json!({
                "task_id":id,"kind":task["kind"],"query":task["query"],
                "purpose":task["purpose"],"critical_checks":task["critical_checks"],
                "cards":body["cards"],"outcomes":body["opening_outcomes"],
                "sources":body["delivered_sources"],"schema":body["output_schema"],
            });
            append(
                format!("answer-{id}-{arm}"),
                id,
                Some(arm),
                prompt,
                user.to_string(),
            );
        }
    }
    operations
}

#[test]
fn answer_stage_fixture_material_has_complete_wire_inventory() {
    let scratch = Scratch::new();
    let (material, manifest, ids, _, _) =
        answer_stage_fixture_material("11111111-2222-4333-8444-555555555555", &scratch);
    let material: Value = serde_json::from_slice(&material).unwrap();
    let manifest: Value = serde_json::from_slice(&manifest).unwrap();
    assert_eq!(material["tasks"].as_array().unwrap().len(), 8);
    let rows = manifest["operations"].as_array().unwrap();
    assert_eq!(rows.len(), ids.len());
    assert_eq!(rows.len(), 18);
    assert_eq!(
        rows[0]["request_body_sha256"],
        "5559b7fb68cae191abb0865e379441d939ee5b3436c184a88ada7c7620e506d3"
    );
    let tasks = material["tasks"].as_array().unwrap().iter().map(|task| {
        let answers = task["answers"].as_array().unwrap().iter().map(|answer| {
            let bytes = STANDARD.decode(answer["body_base64"].as_str().unwrap()).unwrap();
            json!({"arm":answer["arm"],"body_json":String::from_utf8(bytes).unwrap(),"body_sha256":answer["body_sha256"]})
        }).collect::<Vec<_>>();
        json!({"task":{"task_id":task["task_id"],"kind":task["kind"],"query":task["query"],
            "purpose":task["purpose"],"critical_checks":task["critical_checks"]},"answers":answers})
    }).collect::<Vec<_>>();
    let schedule = serde_json::to_vec(&json!({
        "prompt":include_str!("../../../docs/experiments/evidence/EXP-100/answerer-prompt.txt"),
        "tasks":tasks
    }))
    .unwrap();
    let path = scratch.0.join("request-schedule.json");
    fs::write(&path, &schedule).unwrap();
    let compiled = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
        .arg("prepare-answer-requests")
        .arg(&path)
        .arg(sha256(&schedule))
        .output()
        .unwrap();
    assert!(
        compiled.status.success(),
        "{}",
        String::from_utf8_lossy(&compiled.stderr)
    );
    let compiled: Value = serde_json::from_slice(&compiled.stdout).unwrap();
    assert_eq!(compiled["operations"].as_array().unwrap().len(), rows.len());
    for (row, operation) in rows.iter().zip(compiled["operations"].as_array().unwrap()) {
        assert_eq!(row["operation_id"], operation["operation_id"]);
        assert_eq!(row["request_body_sha256"], operation["request_sha256"]);
        assert_eq!(
            row["request_bytes"],
            operation["request_json"].as_str().unwrap().len()
        );
    }
    for (row, id) in rows.iter().zip(ids) {
        assert_eq!(row["operation_id"], id);
        assert_eq!(row["request_body_sha256"].as_str().unwrap().len(), 64);
        assert!(row["request_bytes"].as_u64().unwrap() > 0);
    }
}

#[cfg(unix)]
fn saved_development_diagnostic_config(scratch: &Scratch) -> (PathBuf, String, Value) {
    let (config_path, _, artifacts) = registered_frozen_v4_config(scratch, "development");
    let mut config: Value = serde_json::from_slice(&fs::read(&config_path).unwrap()).unwrap();
    let mut protocol: Value =
        serde_json::from_slice(&fs::read(&artifacts["protocol"]).unwrap()).unwrap();
    let independent_pin = "a".repeat(64);
    protocol["schema"] = json!("coverage-first-study-protocol/3");
    protocol["pool_input_mode_by_stage"]["development"] = json!("saved-corpus/1");
    protocol["inputs"]["source_artifact_reuse"] = json!("development-only");
    protocol["saved_development_origin"] = json!({
        "stage_uuid":"00968873-0cde-4173-902e-1e1d9f94ae52",
        "source_revision":"b".repeat(40), "package_sha256":independent_pin,
        "capture_producer_source_sha256":independent_pin,
        "historical_grades_reused":false,"original_quality_credit":false,
    });
    let protocol = serde_json::to_vec(&protocol).unwrap();
    fs::write(&artifacts["protocol"], &protocol).unwrap();
    let mut registration: Value =
        serde_json::from_slice(&fs::read(&artifacts["initial_registration"]).unwrap()).unwrap();
    registration["pins"]["protocol"] = json!(sha256(&protocol));
    let registration = serde_json::to_vec(&registration).unwrap();
    fs::write(&artifacts["initial_registration"], &registration).unwrap();
    config["initial_registration_sha256"] = json!(sha256(&registration));
    config["saved_origin"] = json!({"expected_package_sha256":independent_pin});
    config["private_paths"]
        .as_object_mut()
        .unwrap()
        .remove("candidate_operator_token");
    let bytes = serde_json::to_vec(&config).unwrap();
    fs::write(&config_path, &bytes).unwrap();
    (config_path, sha256(&bytes), config)
}

#[cfg(unix)]
#[test]
fn guarded_driver_inspection_refuses_saved_development_before_checkout() {
    let scratch = Scratch::new();
    let (config_path, config_pin, config) = saved_development_diagnostic_config(&scratch);
    let diagnostic = invoke(&config_path, &config_pin);
    assert!(
        diagnostic.status.success(),
        "{}",
        String::from_utf8_lossy(&diagnostic.stderr)
    );
    let diagnostic: Value = serde_json::from_slice(&diagnostic.stdout).unwrap();
    assert_eq!(
        diagnostic["registered_plan"]["pool_input_mode"],
        "saved-corpus/1"
    );

    let checkout = scratch.0.join("unopened-checkout");
    let refusal = inspect_guarded_driver(&config_path, &config_pin, &checkout);
    assert!(!refusal.status.success());
    assert!(refusal.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&refusal.stderr);
    assert!(
        stderr.contains("guarded driver inspection does not support saved development"),
        "{stderr}"
    );
    assert!(!checkout.exists());
    for directory in config["directories"].as_object().unwrap().values() {
        assert!(!Path::new(directory.as_str().unwrap()).exists());
    }
}

#[cfg(target_os = "linux")]
#[test]
fn saved_development_answer_commands_require_native_and_late_registration_pins() {
    let scratch = Scratch::new();
    let (config_path, config_pin, config) = saved_development_diagnostic_config(&scratch);
    let independent_pin = "a".repeat(64);
    let binary = env!("CARGO_BIN_EXE_ssx-coverage-replay");
    let registered = accepted_process(
        Command::new(binary)
            .args(["verify-operator-inputs", "--config"])
            .arg(&config_path)
            .args(["--config-sha256", &config_pin]),
        "saved mode registration preflight",
    );
    assert_eq!(
        registered["registered_plan"]["pool_input_mode"],
        "saved-corpus/1"
    );
    for command in [
        "inspect-answer-stage-handoff",
        "execute-registered-answer-stage",
    ] {
        for (options, expected) in [
            (
                vec![],
                "saved-development answer handoff requires native request and executable pins",
            ),
            (
                vec![
                    "--native-request-sha256",
                    independent_pin.as_str(),
                    "--native-executable-sha256",
                    independent_pin.as_str(),
                ],
                "saved-development answer handoff requires an independent late registration pin",
            ),
        ] {
            let result = Command::new(binary)
                .env_clear()
                .env("PATH", "/no-python-no-user-tools")
                .args([command, "--config"])
                .arg(&config_path)
                .args(["--config-sha256", &config_pin, "--checkout"])
                .arg(scratch.0.join("unopened-checkout"))
                .arg("--answer-pair-input")
                .arg(scratch.0.join("unopened-pair"))
                .args(["--answer-pair-input-sha256", &independent_pin])
                .args(options)
                .output()
                .unwrap();
            assert!(!result.status.success(), "{command}");
            assert!(result.stdout.is_empty(), "{command}");
            let stderr = String::from_utf8_lossy(&result.stderr);
            assert!(stderr.contains(expected), "{command}: {stderr}");
        }
    }
    for directory in config["directories"].as_object().unwrap().values() {
        assert!(!Path::new(directory.as_str().unwrap()).exists());
    }
}

#[cfg(target_os = "linux")]
#[test]
fn inspect_answer_stage_handoff_cli_refuses_missing_or_duplicate_arguments() {
    for args in [
        vec!["inspect-answer-stage-handoff"],
        vec![
            "inspect-answer-stage-handoff",
            "--config",
            "/unread-config",
            "--config",
            "/second-config",
            "--config-sha256",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "--checkout",
            "/unread-checkout",
        ],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
            .args(args)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
    }
}

#[cfg(target_os = "linux")]
#[test]
fn inspect_answer_stage_handoff_accepts_complete_private_issuer_handoff_and_refuses_tampered_pin() {
    check_registered_answer_handoff(false);
}

#[cfg(target_os = "linux")]
#[test]
fn native_answer_handoff_requires_independent_pins_for_inspection_and_execution() {
    check_registered_answer_handoff(true);
}

#[cfg(target_os = "linux")]
fn check_registered_answer_handoff(native: bool) {
    use time::{OffsetDateTime, format_description::well_known::Rfc3339};

    let scratch = Scratch::new();
    let (config_path, _, artifacts) = if native {
        registered_frozen_v4_config(&scratch, "development")
    } else {
        synthetic_registered_config(&scratch)
    };
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let mut config: Value = serde_json::from_slice(&fs::read(&config_path).unwrap()).unwrap();
    config["answer_endpoint"] = json!(format!("http://{address}"));
    config["allow_trusted_private_http"] = json!(true);
    fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    set_private_file_mode(&config_path);
    let key = PathBuf::from(config["private_paths"]["answer_api_key"].as_str().unwrap());
    fs::write(&key, b"synthetic-key").unwrap();
    set_private_file_mode(&key);
    let (checkout, _) = if native {
        synthetic_frozen_checkout(&config_path, &artifacts, &scratch)
    } else {
        synthetic_checkout(&config_path, &artifacts, &scratch)
    };
    let config: Value = serde_json::from_slice(&fs::read(&config_path).unwrap()).unwrap();
    let stage = config["stage_uuid"].as_str().unwrap().to_owned();
    let registration_bytes = fs::read(&artifacts["initial_registration"]).unwrap();

    let private_dirs = config["directories"]
        .as_object()
        .unwrap()
        .values()
        .map(|path| PathBuf::from(path.as_str().unwrap()))
        .collect::<Vec<_>>();
    for dir in &private_dirs {
        fs::create_dir_all(dir).unwrap();
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let answer_source_reference = native.then(|| {
        let capture_root =
            Path::new(config["directories"]["capture_receipts"].as_str().unwrap()).join(&stage);
        fs::create_dir(&capture_root).unwrap();
        fs::set_permissions(&capture_root, fs::Permissions::from_mode(0o700)).unwrap();
        let selector_root = Path::new(config["directories"]["selector_results"].as_str().unwrap());
        let capture = capture_root.join("inventory.json");
        let selector = selector_root.join(format!("{stage}.terminal-inventory.json"));
        let capture_bytes = br#"{"fixture":"synthetic capture inventory"}"#;
        let selector_bytes = br#"{"fixture":"synthetic selector inventory"}"#;
        for (file, bytes) in [
            (&capture, capture_bytes.as_slice()),
            (&selector, selector_bytes.as_slice()),
        ] {
            fs::write(file, bytes).unwrap();
            set_private_file_mode(file);
        }
        serde_json::to_vec(&json!({
            "schema":"coverage-answer-source-reference/1",
            "stage_uuid":stage,
            "capture_inventory_sha256":sha256(capture_bytes),
            "selector_terminal_inventory_sha256":sha256(selector_bytes),
        }))
        .unwrap()
    });

    let cohorts: Value = serde_json::from_slice(&fs::read(&artifacts["cohorts"]).unwrap()).unwrap();
    let stage_cohort = cohorts["stages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["stage"] == config["stage_kind"])
        .unwrap();
    let mut plan_tasks = Vec::new();
    for (row, navigation) in stage_cohort["research_cases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r, false))
        .chain(
            stage_cohort["navigation_targets"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| (r, true)),
        )
    {
        let id_key = if navigation { "target_id" } else { "task_id" };
        let id = row[id_key].clone();
        let selected = if navigation {
            vec!["github".to_owned()]
        } else {
            row["pool_plan"]["engines"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_owned())
                .collect()
        };
        let mut calls = serde_json::Map::new();
        for engine in ["arxiv", "github", "openalex", "wikipedia"] {
            let count = if selected.iter().any(|value| value == engine) {
                if engine == "wikipedia" { 2 } else { 1 }
            } else {
                0
            };
            calls.insert(engine.to_owned(), json!(count));
        }
        plan_tasks.push(json!({"task_id":id,"engine_calls":calls}));
    }
    let acquisition_plan = serde_json::to_vec(&json!({
        "schema":"coverage-study-acquisition-plan/1","stage_uuid":stage,"tasks":plan_tasks
    }))
    .unwrap();

    let (task_material, operation_manifest, operation_ids, pair_input, pair_pin) =
        answer_stage_fixture_material(&stage, &scratch);
    let mut manifest_value: Value = serde_json::from_slice(&operation_manifest).unwrap();
    manifest_value["endpoint_security_mode"] = json!("trusted-private-http");
    let operation_manifest = serde_json::to_vec(&manifest_value).unwrap();

    let mut phase = BTreeMap::<String, Vec<u8>>::new();
    for name in [
        "protocol",
        "cohorts",
        "qualified_source_closure",
        "initial_registration",
        "candidate_identity",
    ] {
        phase.insert(
            match name {
                "qualified_source_closure" => "source-closure",
                "initial_registration" => "initial-registration",
                "candidate_identity" => "candidate-identity",
                _ => name,
            }
            .to_owned(),
            fs::read(&artifacts[name]).unwrap(),
        );
    }
    let active_registration_pin = if native {
        let capture_manifest = br#"{"fixture":"native late capture"}"#;
        let task_manifest = br#"{"fixture":"native late tasks"}"#;
        let capture_path = Path::new(config["directories"]["capture_receipts"].as_str().unwrap())
            .join(&stage)
            .join("source-manifest.json");
        fs::write(&capture_path, capture_manifest).unwrap();
        set_private_file_mode(&capture_path);
        phase.insert("capture-manifest".into(), capture_manifest.to_vec());
        phase.insert("task-input-manifest".into(), task_manifest.to_vec());
        let mut active: Value = serde_json::from_slice(&registration_bytes).unwrap();
        active["pins"]["source_capture_manifest"] = json!(sha256(capture_manifest));
        active["pins"]["task_input_manifest"] = json!(sha256(task_manifest));
        let active = serde_json::to_vec(&active).unwrap();
        let pin = sha256(&active);
        assert_ne!(pin, sha256(&registration_bytes));
        let late_scope = Path::new(config["directories"]["operator_handoff"].as_str().unwrap())
            .join(&stage)
            .join("late-registration");
        let responses = late_scope.join("responses");
        fs::create_dir_all(&responses).unwrap();
        for path in [&late_scope, &responses] {
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let late = responses.join("registration-1.receipt");
        fs::write(&late, &active).unwrap();
        set_private_file_mode(&late);
        phase.insert("active-registration".into(), active);
        pin
    } else {
        phase.insert("active-registration".into(), registration_bytes.clone());
        sha256(&registration_bytes)
    };
    phase.insert("acquisition-plan".into(), acquisition_plan);
    phase.insert("answer-request-manifest".into(), operation_manifest.clone());
    phase.insert("answer-task-material".into(), task_material);
    if let Some(reference) = answer_source_reference {
        phase.insert("answer-source-reference".into(), reference);
    }
    for (name, path) in &artifacts {
        let phase_name = format!("static-{}", name.replace('_', "-"));
        if name != "initial_registration" {
            phase.insert(phase_name, fs::read(path).unwrap());
        }
    }
    let now = OffsetDateTime::now_utc();
    let mono = nix::time::clock_gettime(nix::time::ClockId::CLOCK_MONOTONIC).unwrap();
    let monotonic = mono.tv_sec() as f64 + mono.tv_nsec() as f64 / 1_000_000_000.0;
    let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap();
    let start = now - time::Duration::seconds(2);
    let end = start + time::Duration::seconds(28_800);
    let clock_json = serde_json::to_string(&json!({
        "schema":"coverage-frozen-collection-stage-clock/1","stage_started_monotonic":monotonic-2.0,
        "stage_deadline_monotonic":monotonic-2.0+28_800.0,
        "stage_started_utc":start.format(&Rfc3339).unwrap(),"stage_deadline_utc":end.format(&Rfc3339).unwrap(),
        "clock_origin_sha256":sha256(boot.trim().as_bytes())
    }))
    .unwrap();
    let clock =
        ssx_json::canonical_json_text(&clock_json, ssx_json::JsonProfile::Utf8Compact).unwrap();
    phase.insert("stage-clock".into(), clock);
    let resolved =
        sha256(&serde_json::to_vec(&json!({"address":"127.0.0.1","port":address.port()})).unwrap());
    let endpoint_sha = sha256(&serde_json::to_vec(&json!({"endpoint":config["answer_endpoint"],"security_mode":"trusted-private-http","resolved_destination_sha256":resolved})).unwrap());
    let protocol_bytes = phase["protocol"].clone();
    let cohorts_bytes = phase["cohorts"].clone();
    let mut bindings = json!({"source_closure_sha256":sha256(&phase["source-closure"]),
        "stage_uuid":stage,"source_revision":config["source_revision"],
        "protocol_sha256":sha256(&protocol_bytes),"cohorts_sha256":sha256(&cohorts_bytes),"operation_manifest_sha256":sha256(&operation_manifest),
        "endpoint_sha256":endpoint_sha,"resolved_destination_sha256":resolved,"endpoint_security_mode":"trusted-private-http","operation_ids":operation_ids});
    let binary = env!("CARGO_BIN_EXE_ssx-coverage-replay");
    let executable_pin = sha256(&fs::read(binary).unwrap());
    if native {
        bindings["native_runtime"] = json!({
            "schema":"coverage-native-answer-runtime/1",
            "executable_sha256":executable_pin,
            "source_revision":config["source_revision"],
            "source_closure_sha256":bindings["source_closure_sha256"],
        });
        bindings["answer_pair_input_sha256"] = json!(pair_pin);
    } else {
        bindings["active_python_environment"] =
            json!({"schema":"coverage-active-python-environment/1"});
        bindings["active_python_environment_sha256"] = json!(sha256(
            br#"{"schema":"coverage-active-python-environment/1"}"#
        ));
    }
    let mut files = Vec::new();
    let artifact_root = PathBuf::from(config["directories"]["operator_handoff"].as_str().unwrap())
        .join(&stage)
        .join("answer-execution/artifacts/permit");
    fs::create_dir_all(&artifact_root).unwrap();
    fs::set_permissions(&artifact_root, fs::Permissions::from_mode(0o700)).unwrap();
    for dir in [
        artifact_root.parent().unwrap(),
        artifact_root.parent().unwrap().parent().unwrap(),
        artifact_root
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .parent()
            .unwrap(),
    ] {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
    }
    for (name, bytes) in &phase {
        let file = artifact_root.join(format!("{name}.bin"));
        fs::write(&file, bytes).unwrap();
        set_private_file_mode(&file);
        files.push(json!({"name":name,"bytes":bytes.len(),"sha256":sha256(bytes)}));
    }
    let manifest = json!({"schema":"coverage-operator-phase-artifacts/1","stage_uuid":stage,"scope":"answer-execution","request_id":"permit","files":files});
    let schema = if native {
        "coverage-native-answer-phase-handoff/1"
    } else {
        "coverage-operator-phase-handoff/1"
    };
    let handoff = json!({"schema":schema,"stage_uuid":stage,"scope":"answer-execution","request_id":"permit",
        "request_sha256":sha256(&serde_json::to_vec(&bindings).unwrap()),"bindings":bindings,"phase_artifacts":manifest,
        "phase_artifacts_sha256":sha256(&serde_json::to_vec(&manifest).unwrap())});
    let scope = PathBuf::from(config["directories"]["operator_handoff"].as_str().unwrap())
        .join(&stage)
        .join("answer-execution");
    for dir in [
        scope.join("requests"),
        scope.join("responses"),
        scope.join("pins"),
    ] {
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    }
    for dir in [scope.clone(), scope.parent().unwrap().to_path_buf()] {
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let request_file = scope.join("requests/permit.json");
    let request_bytes = serde_json::to_vec(&handoff).unwrap();
    let request_pin = sha256(&request_bytes);
    fs::write(&request_file, &request_bytes).unwrap();
    set_private_file_mode(&request_file);
    let receipt = json!({"schema":"coverage-operator-authority-receipt/1","scope":"answer-execution","decision":"allow","bindings":{
        "stage_uuid":stage,"source_revision":config["source_revision"],"protocol_sha256":sha256(&protocol_bytes),"cohorts_sha256":sha256(&cohorts_bytes),
        "operation_manifest_sha256":sha256(&operation_manifest),"endpoint_sha256":endpoint_sha,"resolved_destination_sha256":resolved,"endpoint_security_mode":"trusted-private-http","operation_ids":handoff["bindings"]["operation_ids"]},
        "evidence":{"max_calls":18,"request_bytes_maximum":384000,"response_bytes_maximum":2000000}});
    let receipt_bytes = serde_json::to_vec(&receipt).unwrap();
    let receipt_pin = sha256(&receipt_bytes);
    let receipt_file = scope.join("responses/permit.receipt");
    fs::write(&receipt_file, &receipt_bytes).unwrap();
    set_private_file_mode(&receipt_file);
    let pin_file = scope.join("pins/permit.sha256");
    fs::write(&pin_file, format!("{receipt_pin}\n")).unwrap();
    set_private_file_mode(&pin_file);
    let config_bytes = serde_json::to_vec(&config).unwrap();
    fs::write(&config_path, &config_bytes).unwrap();
    set_private_file_mode(&config_path);
    let pin = sha256(&config_bytes);
    let invoke = |command: &str,
                  native_pins: Option<(&str, &str, Option<&str>)>,
                  independent_pair_pin: &str| {
        let mut child = Command::new(binary);
        child
            .env_clear()
            .env("PATH", "/no-python-no-user-tools")
            .args([command, "--config"])
            .arg(&config_path)
            .args(["--config-sha256", &pin, "--checkout"])
            .arg(&checkout)
            .arg("--answer-pair-input")
            .arg(&pair_input)
            .args(["--answer-pair-input-sha256", independent_pair_pin]);
        if let Some((request, executable, active)) = native_pins {
            child.args([
                "--native-request-sha256",
                request,
                "--native-executable-sha256",
                executable,
            ]);
            if let Some(active) = active {
                child.args(["--active-registration-sha256", active]);
            }
        }
        child.output().unwrap()
    };
    let inspector = "inspect-answer-stage-handoff";
    let executor = "execute-registered-answer-stage";
    let native_pins = native.then_some((
        request_pin.as_str(),
        executable_pin.as_str(),
        Some(active_registration_pin.as_str()),
    ));
    if native {
        let should_refuse = |out: Output, reason: &str| {
            assert!(!out.status.success());
            assert!(out.stdout.is_empty());
            assert!(
                String::from_utf8_lossy(&out.stderr).contains(reason),
                "{}",
                String::from_utf8_lossy(&out.stderr),
            );
        };
        let reseal = |mut changed: Value| {
            changed["request_sha256"] =
                json!(sha256(&serde_json::to_vec(&changed["bindings"]).unwrap()));
            let changed = serde_json::to_vec(&changed).unwrap();
            fs::write(&request_file, &changed).unwrap();
            sha256(&changed)
        };
        let wrong_digest = "0".repeat(64);
        for command in [inspector, executor] {
            should_refuse(invoke(command, None, &pair_pin), "request binding invalid");
            should_refuse(
                invoke(
                    command,
                    Some((&request_pin, &executable_pin, None)),
                    &pair_pin,
                ),
                "answer handoff active registration invalid",
            );
            should_refuse(
                invoke(
                    command,
                    Some((&request_pin, &executable_pin, Some(&wrong_digest))),
                    &pair_pin,
                ),
                "independent late registration pin mismatch",
            );
            should_refuse(
                invoke(command, native_pins, &wrong_digest),
                "runtime or pair input binding mismatch",
            );
            let mut changed = handoff.clone();
            changed["bindings"]["active_python_environment"] = json!({
                "schema":"coverage-active-python-environment/1",
            });
            let mixed_pin = reseal(changed);
            should_refuse(
                invoke(command, native_pins, &pair_pin),
                "input digest or size invalid",
            );
            should_refuse(
                invoke(
                    command,
                    Some((&mixed_pin, &executable_pin, Some(&active_registration_pin))),
                    &pair_pin,
                ),
                "binding field set invalid",
            );
            let mut changed = handoff.clone();
            changed["schema"] = json!("coverage-operator-phase-handoff/1");
            let legacy_pin = reseal(changed);
            should_refuse(
                invoke(
                    command,
                    Some((&legacy_pin, &executable_pin, Some(&active_registration_pin))),
                    &pair_pin,
                ),
                "request binding invalid",
            );
            let mut changed = handoff.clone();
            changed["bindings"]["native_runtime"]["executable_sha256"] = json!(wrong_digest);
            let executable_tamper_pin = reseal(changed);
            should_refuse(
                invoke(
                    command,
                    Some((
                        &executable_tamper_pin,
                        &wrong_digest,
                        Some(&active_registration_pin),
                    )),
                    &pair_pin,
                ),
                "running executable digest mismatch",
            );
            fs::write(&request_file, &request_bytes).unwrap();
            fs::write(&pin_file, format!("{wrong_digest}\n")).unwrap();
            should_refuse(
                invoke(command, native_pins, &pair_pin),
                "issuer receipt pin mismatch",
            );
            fs::write(&pin_file, format!("{receipt_pin}\n")).unwrap();
        }
        for name in ["lease_root", "answer_archive", "answer_results"] {
            let path = config["directories"][name].as_str().unwrap();
            assert!(fs::read_dir(path).unwrap().next().is_none(), "{name}");
        }
        listener.set_nonblocking(true).unwrap();
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        listener.set_nonblocking(false).unwrap();
    }

    let output = invoke(inspector, native_pins, &pair_pin);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["status"], "handoff-and-issuer-permit-verified");
    assert_eq!(report["operation_count"], 18);
    assert_eq!(report["dispatch"], "not-performed-by-inspection-command");
    assert_eq!(report["fresh_execution_authorized"], false);
    assert_eq!(report["permit_sha256"], receipt_pin);
    if native {
        assert_eq!(report["native_request_sha256"], request_pin);
    } else {
        assert!(report.get("native_request_sha256").is_none());
    }
    let expected: Vec<String> = manifest_value["operations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["request_body_sha256"].as_str().unwrap().to_owned())
        .collect();
    let server = std::thread::spawn(move || {
        use std::io::{Read, Write};
        for (index, pin) in expected.iter().enumerate() {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(15)))
                .unwrap();
            let mut header = Vec::new();
            while !header.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                header.push(byte[0]);
                assert!(header.len() < 8192);
            }
            let header = String::from_utf8(header).unwrap().to_lowercase();
            let length: usize = header
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "))
                .unwrap()
                .parse()
                .unwrap();
            let mut body = vec![0; length];
            stream.read_exact(&mut body).unwrap();
            assert_eq!(&sha256(&body), pin);
            let content = if index < 2 {
                json!({"ready":true})
            } else {
                json!({"facets":[{"facet_id":"F01","conclusion":"Supported","claims":[]}]})
            };
            let response = serde_json::to_vec(&json!({
                "choices":[{"message":{"content":content.to_string()}}],"usage":{"prompt_tokens":12}
            }))
            .unwrap();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                response.len()
            )
            .unwrap();
            stream.write_all(&response).unwrap();
        }
    });
    let execution = invoke(executor, native_pins, &pair_pin);
    assert!(
        execution.status.success(),
        "{}",
        String::from_utf8_lossy(&execution.stderr)
    );
    let executed: Value = serde_json::from_slice(&execution.stdout).unwrap();
    assert_eq!(
        executed["status"],
        "complete-structurally-valid-not-semantically-graded"
    );
    assert_eq!(executed["owned_http_calls"], 18);
    server.join().unwrap();
    let repeated = invoke(executor, native_pins, &pair_pin);
    assert!(!repeated.status.success());
    fs::write(&pin_file, format!("{}\n", "0".repeat(64))).unwrap();
    set_private_file_mode(&pin_file);
    let refused = invoke(inspector, native_pins, &pair_pin);
    assert!(!refused.status.success());
    assert!(refused.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("answer issuer receipt pin mismatch")
    );
}

#[test]
fn guarded_driver_status_cli_preserves_legacy_status_shape() {
    let output = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
        .args(["guarded-driver", "--status"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let status: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(status["status_scope"], "coverage-guarded-driver-only");
    assert_eq!(status["status"], "skeleton-no-call");
    assert_eq!(status["provider_dispatch"], false);
    assert_eq!(status["credential_access"], false);
    assert_eq!(status["admission_verifier"], "injected-interface-only");
    assert_eq!(
        status["qualified_external_admission_verifier"],
        "not-integrated-o08-dependency-required"
    );
    assert_eq!(status["source_reference_closure"], "not-implemented");
    assert_eq!(
        status["live_acquisition_transport"],
        "implemented-not-qualified"
    );
    assert_eq!(
        status["source_capture_transport"],
        "implemented-not-qualified"
    );
    assert_eq!(status["selector_transport"], "implemented-not-qualified");
    assert_eq!(
        status["paired_consumer_inputs"],
        "implemented-not-qualified"
    );
    assert_eq!(status["first40_and_41to80_scope_decisions"], "not-frozen");
    assert_eq!(
        status["candidate_native_prejev_fallback_binding"],
        "implemented-not-registered"
    );
    assert_eq!(
        status["configured_v1_control_order"],
        "separate-and-not-executed"
    );
    assert_eq!(status["answer_assessor_orchestration"], "not-integrated");
}
