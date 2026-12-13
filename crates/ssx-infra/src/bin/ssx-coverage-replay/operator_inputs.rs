//! Read-only verification of a coverage operator config and its public input files.
//!
//! This intentionally does not claim `OperatorStageRunner.preflight_from_file`:
//! it checks named registration/protocol/closure pins but not full source
//! checkout/closure semantics, the Python environment, registration schema,
//! admissions, credentials, or configured private roots.
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{OsStr, OsString},
    fs::{self, OpenOptions},
    io::Read,
    path::{Path, PathBuf},
};

const CONFIG_SCHEMA: &str = "coverage-operator-stage-config/1";
const MAX_CONFIG_BYTES: usize = 1_000_000;
const MAX_ARTIFACT_BYTES: usize = 64_000_000;
const REQUIRED_CONFIG: &[&str] = &[
    "schema",
    "stage_uuid",
    "packet_stage_uuid",
    "stage_kind",
    "source_revision",
    "candidate_base_url",
    "answer_endpoint",
    "initial_registration_sha256",
    "forbidden_stage_uuids",
    "paths",
    "private_paths",
    "directories",
];
const OPTIONAL_CONFIG: &[&str] = &[
    "allow_trusted_private_http",
    "saved_origin",
    "development_receipt_sha256",
    "development_stage_uuid",
    "native_capture",
    "native_frozen_publication",
    "native_frozen_collection",
];
const REQUIRED_PATHS: &[&str] = &[
    "cohorts",
    "protocol",
    "qualified_source_closure",
    "coverage_source",
    "production_rerank_source",
    "dependency_lock",
    "reference_manifest",
    "answer_assessment_plan",
    "capture_plan",
    "candidate_identity",
    "initial_registration",
];
const OPTIONAL_PATHS: &[&str] = &["band_companion"];
const REQUIRED_PRIVATE_PATHS: &[&str] = &[
    "candidate_operator_token",
    "selector_api_key",
    "answer_api_key",
];
const OPTIONAL_PRIVATE_PATHS: &[&str] = &["capture_ca_bundle", "development_pass_receipt"];
const DIRECTORY_PATHS: &[&str] = &[
    "operator_handoff",
    "stage_inventory",
    "lease_root",
    "capture_receipts",
    "selector_archive",
    "selector_results",
    "answer_archive",
    "answer_results",
    "grader_handoff",
];

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn revision(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn uuid(value: &str) -> bool {
    value.len() == 36
        && [8, 13, 18, 23]
            .iter()
            .all(|position| value.as_bytes()[*position] == b'-')
        && value.bytes().enumerate().all(|(position, byte)| {
            [8, 13, 18, 23].contains(&position)
                || byte.is_ascii_digit()
                || (b'a'..=b'f').contains(&byte)
        })
}

fn object<'a>(value: &'a Value, code: &'static str) -> Result<&'a Map<String, Value>, String> {
    value.as_object().ok_or_else(|| code.into())
}

fn key_inventory(
    map: &Map<String, Value>,
    required: &[&str],
    optional: &[&str],
    code: &'static str,
) -> Result<(), String> {
    if required.iter().any(|key| !map.contains_key(*key))
        || map
            .keys()
            .any(|key| !required.contains(&key.as_str()) && !optional.contains(&key.as_str()))
    {
        return Err(code.into());
    }
    Ok(())
}

fn string<'a>(value: &'a Value, code: &'static str) -> Result<&'a str, String> {
    value
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| code.into())
}

fn absolute_path(value: &Value, code: &'static str) -> Result<PathBuf, String> {
    let path = PathBuf::from(string(value, code)?);
    if !path.is_absolute() {
        return Err(code.into());
    }
    Ok(path)
}

fn canonical_uuid(value: &Value) -> Result<&str, String> {
    let value = string(value, "operator-config-stage-identity-invalid")?;
    if uuid(value) {
        Ok(value)
    } else {
        Err("operator-config-stage-identity-invalid".into())
    }
}

fn validate_config(config: &Value) -> Result<&Map<String, Value>, String> {
    let config = object(config, "operator-config-schema-invalid")?;
    key_inventory(
        config,
        REQUIRED_CONFIG,
        OPTIONAL_CONFIG,
        "operator-config-schema-invalid",
    )?;
    if config.get("schema").and_then(Value::as_str) != Some(CONFIG_SCHEMA) {
        return Err("operator-config-schema-invalid".into());
    }
    if !revision(string(
        &config["source_revision"],
        "operator-config-source-revision-invalid",
    )?) {
        return Err("operator-config-source-revision-invalid".into());
    }
    if !digest(string(
        &config["initial_registration_sha256"],
        "operator-config-registration-pin-invalid",
    )?) {
        return Err("operator-config-registration-pin-invalid".into());
    }
    if string(
        &config["candidate_base_url"],
        "operator-config-endpoint-invalid",
    )
    .is_err()
        || string(
            &config["answer_endpoint"],
            "operator-config-endpoint-invalid",
        )
        .is_err()
    {
        return Err("operator-config-endpoint-invalid".into());
    }
    let stage_uuid = canonical_uuid(&config["stage_uuid"])?;
    let packet_uuid = canonical_uuid(&config["packet_stage_uuid"])?;
    if stage_uuid == packet_uuid
        || !matches!(
            config["stage_kind"].as_str(),
            Some("development" | "confirmation")
        )
    {
        return Err("operator-config-stage-identity-invalid".into());
    }
    let forbidden = config["forbidden_stage_uuids"]
        .as_array()
        .filter(|values| !values.is_empty())
        .ok_or("operator-config-forbidden-stage-inventory-invalid")?;
    for value in forbidden {
        let forbidden_uuid = canonical_uuid(value)
            .map_err(|_| "operator-config-forbidden-stage-inventory-invalid")?;
        if forbidden_uuid == stage_uuid || forbidden_uuid == packet_uuid {
            return Err("operator-config-forbidden-stage-inventory-invalid".into());
        }
    }

    let paths = object(&config["paths"], "operator-config-path-inventory-invalid")?;
    key_inventory(
        paths,
        REQUIRED_PATHS,
        OPTIONAL_PATHS,
        "operator-config-path-inventory-invalid",
    )?;
    for value in paths.values() {
        absolute_path(value, "operator-config-path-invalid")?;
    }
    let private_paths = object(
        &config["private_paths"],
        "operator-config-path-inventory-invalid",
    )?;
    key_inventory(
        private_paths,
        REQUIRED_PRIVATE_PATHS,
        OPTIONAL_PRIVATE_PATHS,
        "operator-config-path-inventory-invalid",
    )?;
    for value in private_paths.values() {
        absolute_path(value, "operator-config-path-invalid")?;
    }
    let directories = object(
        &config["directories"],
        "operator-config-path-inventory-invalid",
    )?;
    let directory_keys = DIRECTORY_PATHS.iter().copied().collect::<BTreeSet<_>>();
    if directories
        .keys()
        .map(String::as_str)
        .collect::<BTreeSet<_>>()
        != directory_keys
    {
        return Err("operator-config-path-inventory-invalid".into());
    }
    for value in directories.values() {
        absolute_path(value, "operator-config-path-invalid")?;
    }

    if let Some(value) = config.get("allow_trusted_private_http")
        && !value.is_boolean()
    {
        return Err("operator-config-option-invalid".into());
    }
    for name in [
        "native_capture",
        "native_frozen_publication",
        "native_frozen_collection",
    ] {
        if let Some(native) = config.get(name) {
            let native = object(native, "operator-config-native-option-invalid")?;
            key_inventory(
                native,
                &["executable", "executable_sha256"],
                &[],
                "operator-config-native-option-invalid",
            )?;
            absolute_path(
                &native["executable"],
                "operator-config-native-option-invalid",
            )?;
            if !digest(string(
                &native["executable_sha256"],
                "operator-config-native-option-invalid",
            )?) {
                return Err("operator-config-native-option-invalid".into());
            }
            if name == "native_capture" && private_paths.contains_key("capture_ca_bundle") {
                return Err("operator-config-native-option-invalid".into());
            }
        }
    }
    if config.contains_key("native_frozen_collection")
        && config.contains_key("native_frozen_publication")
    {
        return Err("operator-config-native-option-conflict".into());
    }
    if config.contains_key("saved_origin") && !config["saved_origin"].is_object() {
        return Err("operator-config-option-invalid".into());
    }

    let receipt_binding = [
        private_paths.contains_key("development_pass_receipt"),
        config.contains_key("development_receipt_sha256"),
        config.contains_key("development_stage_uuid"),
    ];
    if receipt_binding.iter().any(|present| *present)
        && !receipt_binding.iter().all(|present| *present)
    {
        return Err("operator-config-development-receipt-binding-incomplete".into());
    }
    if let Some(pin) = config.get("development_receipt_sha256")
        && !digest(string(
            pin,
            "operator-config-development-receipt-pin-invalid",
        )?)
    {
        return Err("operator-config-development-receipt-pin-invalid".into());
    }
    if let Some(development_uuid) = config.get("development_stage_uuid") {
        canonical_uuid(development_uuid)
            .map_err(|_| "operator-config-development-stage-uuid-invalid")?;
    }
    if config["stage_kind"] == "development" && receipt_binding.iter().any(|present| *present) {
        return Err("operator-config-development-receipt-unexpected".into());
    }
    Ok(config)
}

fn read_file(path: &Path, limit: usize, private: bool) -> Result<Vec<u8>, String> {
    #[cfg(not(unix))]
    if private {
        return Err("operator-config-private-file-validation-unavailable".into());
    }
    let before = fs::symlink_metadata(path).map_err(|_| "operator-input-file-unavailable")?;
    if !before.is_file() || before.len() > limit as u64 {
        return Err("operator-input-file-invalid".into());
    }
    #[cfg(unix)]
    {
        if private && before.permissions().mode() & 0o077 != 0 {
            return Err("operator-config-file-not-private".into());
        }
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(nix::libc::O_NOFOLLOW);
    let file = options
        .open(path)
        .map_err(|_| "operator-input-file-unavailable")?;
    let opened = file
        .metadata()
        .map_err(|_| "operator-input-file-unavailable")?;
    if !opened.is_file() || opened.len() > limit as u64 {
        return Err("operator-input-file-invalid".into());
    }
    #[cfg(unix)]
    {
        if (opened.dev(), opened.ino()) != (before.dev(), before.ino()) {
            return Err("operator-input-file-changed".into());
        }
        if private
            && (opened.permissions().mode() & 0o077 != 0
                || opened.uid() != nix::unistd::geteuid().as_raw())
        {
            return Err("operator-config-file-not-private".into());
        }
    }
    let mut bytes = Vec::with_capacity(opened.len() as usize);
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "operator-input-file-unavailable")?;
    if bytes.len() > limit {
        return Err("operator-input-file-over-cap".into());
    }
    Ok(bytes)
}

fn verify(config_path: &Path, expected_sha256: &str) -> Result<Value, String> {
    if !digest(expected_sha256) {
        return Err("operator-config-pin-invalid".into());
    }
    let config_bytes = read_file(config_path, MAX_CONFIG_BYTES, true)?;
    let config_sha256 = sha256(&config_bytes);
    if config_sha256 != expected_sha256 {
        return Err("operator-config-pin-mismatch".into());
    }
    let value: Value =
        serde_json::from_slice(&config_bytes).map_err(|_| "operator-config-json-invalid")?;
    if serde_json::to_vec(&value).map_err(|_| "operator-config-json-invalid")? != config_bytes {
        return Err("operator-config-not-canonical".into());
    }
    let config = validate_config(&value)?;
    let paths = config["paths"]
        .as_object()
        .ok_or("operator-config-path-inventory-invalid")?;
    let mut artifacts = BTreeMap::new();
    for (name, path) in paths {
        let bytes = read_file(
            Path::new(string(path, "operator-config-path-invalid")?),
            MAX_ARTIFACT_BYTES,
            false,
        )?;
        artifacts.insert(name.clone(), sha256(&bytes));
    }
    let registration_bytes = read_file(
        Path::new(string(
            &paths["initial_registration"],
            "operator-config-path-invalid",
        )?),
        MAX_ARTIFACT_BYTES,
        false,
    )?;
    if artifacts.get("initial_registration").map(String::as_str)
        != config["initial_registration_sha256"].as_str()
        || artifacts.get("initial_registration").map(String::as_str)
            != Some(sha256(&registration_bytes).as_str())
    {
        return Err("operator-registration-pin-mismatch".into());
    }
    super::capture_schedule::validate_unique_json_keys(&registration_bytes)
        .map_err(|_| "operator-registration-json-invalid")?;
    let registration: Value = serde_json::from_slice(&registration_bytes)
        .map_err(|_| "operator-registration-json-invalid")?;
    let registration = object(&registration, "operator-registration-binding-invalid")?;
    if registration.get("schema").and_then(Value::as_str)
        != Some("coverage-study-stage-registration/1")
        || registration.get("stage_uuid") != config.get("stage_uuid")
        || registration.get("stage_kind") != config.get("stage_kind")
        || registration.get("source_revision") != config.get("source_revision")
    {
        return Err("operator-registration-binding-invalid".into());
    }
    let pins = object(
        registration
            .get("pins")
            .ok_or("operator-registration-binding-invalid")?,
        "operator-registration-binding-invalid",
    )?;
    let mut verified_bindings = BTreeSet::new();
    for name in [
        "protocol",
        "qualified_source_closure",
        "coverage_source",
        "production_rerank_source",
        "dependency_lock",
        "reference_manifest",
        "answer_assessment_plan",
        "capture_plan",
    ] {
        if pins.get(name).and_then(Value::as_str) != artifacts.get(name).map(String::as_str) {
            return Err("operator-registration-static-pin-mismatch".into());
        }
        verified_bindings.insert(format!("registration.pins.{name}"));
    }
    let protocol_bytes = read_file(
        Path::new(string(&paths["protocol"], "operator-config-path-invalid")?),
        MAX_ARTIFACT_BYTES,
        false,
    )?;
    super::capture_schedule::validate_unique_json_keys(&protocol_bytes)
        .map_err(|_| "operator-protocol-json-invalid")?;
    let protocol: Value =
        serde_json::from_slice(&protocol_bytes).map_err(|_| "operator-protocol-json-invalid")?;
    if artifacts.get("protocol").map(String::as_str) != Some(sha256(&protocol_bytes).as_str()) {
        return Err("operator-input-file-changed".into());
    }
    let protocol = object(&protocol, "operator-protocol-binding-invalid")?;
    let cohorts_digest = artifacts
        .get("cohorts")
        .ok_or("operator-protocol-binding-invalid")?;
    if protocol.get("cohorts_sha256").and_then(Value::as_str) != Some(cohorts_digest) {
        return Err("operator-protocol-cohort-pin-mismatch".into());
    }
    verified_bindings.insert("protocol.cohorts_sha256".to_string());

    let closure_bytes = read_file(
        Path::new(string(
            &paths["qualified_source_closure"],
            "operator-config-path-invalid",
        )?),
        MAX_ARTIFACT_BYTES,
        false,
    )?;
    super::capture_schedule::validate_unique_json_keys(&closure_bytes)
        .map_err(|_| "operator-source-closure-json-invalid")?;
    let closure: Value = serde_json::from_slice(&closure_bytes)
        .map_err(|_| "operator-source-closure-json-invalid")?;
    if artifacts
        .get("qualified_source_closure")
        .map(String::as_str)
        != Some(sha256(&closure_bytes).as_str())
    {
        return Err("operator-input-file-changed".into());
    }
    let closure = object(&closure, "operator-source-closure-binding-invalid")?;
    if closure.get("source_revision") != config.get("source_revision") {
        return Err("operator-source-closure-revision-mismatch".into());
    }
    let material_pins = object(
        closure
            .get("material_pins")
            .ok_or("operator-source-closure-binding-invalid")?,
        "operator-source-closure-binding-invalid",
    )?;
    for (closure_name, artifact_name) in [
        ("coverage_source", "coverage_source"),
        ("production_rerank_source", "production_rerank_source"),
        ("dependency_lock", "dependency_lock"),
    ] {
        if material_pins.get(closure_name).and_then(Value::as_str)
            != artifacts.get(artifact_name).map(String::as_str)
        {
            return Err("operator-source-closure-material-pin-mismatch".into());
        }
        verified_bindings.insert(format!("source_closure.material_pins.{closure_name}"));
    }
    if let Some(band_companion_digest) = artifacts.get("band_companion") {
        if material_pins.get("band_companion").and_then(Value::as_str)
            != Some(band_companion_digest.as_str())
            || registration
                .get("band_companion_sha256")
                .and_then(Value::as_str)
                != Some(band_companion_digest.as_str())
        {
            return Err("operator-band-companion-pin-mismatch".into());
        }
        verified_bindings.insert("source_closure.material_pins.band_companion".to_string());
        verified_bindings.insert("registration.band_companion_sha256".to_string());
    } else if registration
        .get("band_companion_sha256")
        .is_some_and(|value| !value.is_null())
    {
        return Err("operator-band-companion-pin-mismatch".into());
    }
    verified_bindings.insert("config.external_sha256".to_string());
    verified_bindings.insert("config.initial_registration_sha256".to_string());
    verified_bindings.insert("registration.stage_identity".to_string());
    verified_bindings.insert("source_closure.source_revision".to_string());
    Ok(json!({
        "measured_artifact_sha256": artifacts,
        "measured_unbound_artifacts": ["candidate_identity"],
        "config_sha256": config_sha256,
        "initial_registration_sha256": config["initial_registration_sha256"],
        "scope": "config-and-registered-input-pin-checks-only",
        "status": "operator-inputs-inspected",
        "verified_pin_bindings": verified_bindings,
    }))
}

pub(super) fn cli(args: &[OsString]) -> Result<(), String> {
    let mut config_path = None;
    let mut config_pin = None;
    let mut iter = args.iter();
    while let Some(flag) = iter.next() {
        let value = iter
            .next()
            .ok_or("usage: verify-operator-inputs --config PATH --config-sha256 SHA256")?;
        if flag == OsStr::new("--config") && config_path.is_none() {
            config_path = Some(PathBuf::from(value));
        } else if flag == OsStr::new("--config-sha256") && config_pin.is_none() {
            config_pin = Some(value.to_str().ok_or("operator-config-pin-invalid")?);
        } else {
            return Err(
                "usage: verify-operator-inputs --config PATH --config-sha256 SHA256".into(),
            );
        }
    }
    let config_path =
        config_path.ok_or("usage: verify-operator-inputs --config PATH --config-sha256 SHA256")?;
    let config_pin =
        config_pin.ok_or("usage: verify-operator-inputs --config PATH --config-sha256 SHA256")?;
    let result = verify(&config_path, config_pin)?;
    let mut stdout = std::io::stdout().lock();
    serde_json::to_writer(&mut stdout, &result).map_err(|_| "operator-inputs-output-failed")?;
    use std::io::Write;
    stdout
        .write_all(b"\n")
        .map_err(|_| "operator-inputs-output-failed".into())
}
