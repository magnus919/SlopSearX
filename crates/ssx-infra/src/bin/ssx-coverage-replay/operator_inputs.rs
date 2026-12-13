//! Read-only verification of a coverage operator config and its public input files.
//!
//! This intentionally does not claim `OperatorStageRunner.preflight_from_file`:
//! it checks the registered stage's input and plan contract and optionally
//! verifies an explicitly supplied source checkout and private-root metadata,
//! but not the Python environment, confirmation receipts, admissions,
//! credentials, or live authority.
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
const CHECKOUT_SOURCE_PATHS: &[&str] = &[
    "coverage_source",
    "production_rerank_source",
    "dependency_lock",
];

struct CheckoutInputs {
    source_revision: String,
    paths: BTreeMap<String, PathBuf>,
    material_bytes: BTreeMap<String, Vec<u8>>,
    directories: BTreeMap<String, PathBuf>,
}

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
    if config.contains_key("native_frozen_collection") {
        return Err("operator-config-native-frozen-collection-mode-mismatch".into());
    }
    if config.contains_key("saved_origin") && !config["saved_origin"].is_object() {
        return Err("operator-config-option-invalid".into());
    }
    if config.contains_key("saved_origin") {
        return Err("operator-config-saved-origin-mode-mismatch".into());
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

const OPERATOR_TASK_ENGINES: [&str; 4] = ["wikipedia", "arxiv", "github", "openalex"];

fn task_id(value: &Value) -> Result<&str, String> {
    let value = string(value, "operator-cohort-task-inventory-invalid")?;
    let mut bytes = value.bytes();
    if value.len() > 95
        || !bytes
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        || !bytes.all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
    {
        return Err("operator-cohort-task-inventory-invalid".into());
    }
    Ok(value)
}

fn build_acquisition_plan(
    stage_uuid: &str,
    research_cases: &[Value],
    navigation_targets: &[Value],
) -> Result<Vec<u8>, String> {
    let mut tasks = Vec::with_capacity(research_cases.len() + navigation_targets.len());
    for (row, navigation) in research_cases
        .iter()
        .map(|row| (row, false))
        .chain(navigation_targets.iter().map(|row| (row, true)))
    {
        let id_key = if navigation { "target_id" } else { "task_id" };
        let id = task_id(&row[id_key])?;
        let mut selected = BTreeSet::new();
        if navigation {
            selected.insert("github");
        } else {
            let engines = row["pool_plan"]["engines"]
                .as_array()
                .ok_or("operator-cohort-pool-plan-invalid")?;
            for engine in engines {
                let engine = string(engine, "operator-cohort-pool-plan-invalid")?;
                if !OPERATOR_TASK_ENGINES.contains(&engine) || !selected.insert(engine) {
                    return Err("operator-cohort-pool-plan-invalid".into());
                }
            }
        }
        let mut calls = Map::new();
        for engine in OPERATOR_TASK_ENGINES {
            let count = if selected.contains(engine) {
                if engine == "wikipedia" { 2 } else { 1 }
            } else {
                0
            };
            calls.insert(engine.to_string(), json!(count));
        }
        tasks.push(json!({"task_id": id, "engine_calls": calls}));
    }
    serde_json::to_vec(&json!({
        "schema": "coverage-study-acquisition-plan/1",
        "stage_uuid": stage_uuid,
        "tasks": tasks,
    }))
    .map_err(|_| "operator-acquisition-plan-invalid".into())
}

fn stage_tasks_and_plans(
    config: &Map<String, Value>,
    registration: &Map<String, Value>,
    artifacts: &BTreeMap<String, Vec<u8>>,
) -> Result<(Vec<String>, Vec<String>, String, u64), String> {
    let cohort_bytes = artifacts
        .get("cohorts")
        .ok_or("operator-cohort-document-unavailable")?;
    super::capture_schedule::validate_unique_json_keys(cohort_bytes)
        .map_err(|_| "operator-cohort-json-invalid")?;
    let cohorts: Value =
        serde_json::from_slice(cohort_bytes).map_err(|_| "operator-cohort-json-invalid")?;
    let stages = cohorts["stages"]
        .as_array()
        .ok_or("operator-cohort-stage-inventory-invalid")?;
    let stage_kind = string(&config["stage_kind"], "operator-stage-identity-invalid")?;
    let matching = stages
        .iter()
        .filter(|row| row.get("stage").and_then(Value::as_str) == Some(stage_kind))
        .collect::<Vec<_>>();
    if matching.len() != 1 {
        return Err("operator-cohort-stage-inventory-invalid".into());
    }
    let stage = matching[0];
    let research_cases = stage["research_cases"]
        .as_array()
        .filter(|rows| rows.len() == 8)
        .ok_or("operator-cohort-task-inventory-invalid")?;
    let navigation_targets = stage["navigation_targets"]
        .as_array()
        .filter(|rows| rows.len() == 5)
        .ok_or("operator-cohort-task-inventory-invalid")?;
    let mut task_ids = Vec::with_capacity(13);
    let mut unique_ids = BTreeSet::new();
    for value in research_cases
        .iter()
        .map(|row| &row["task_id"])
        .chain(navigation_targets.iter().map(|row| &row["target_id"]))
    {
        let id = task_id(value)?.to_string();
        if !unique_ids.insert(id.clone()) {
            return Err("operator-cohort-task-inventory-invalid".into());
        }
        task_ids.push(id);
    }
    let registered_tasks = registration["task_ids"]
        .as_array()
        .ok_or("operator-registration-task-inventory-mismatch")?
        .iter()
        .map(|value| {
            value
                .as_str()
                .ok_or("operator-registration-task-inventory-mismatch")
        })
        .collect::<Result<Vec<_>, _>>()?;
    if registered_tasks != task_ids.iter().map(String::as_str).collect::<Vec<_>>() {
        return Err("operator-registration-task-inventory-mismatch".into());
    }

    let skips = registration["navigation_skip_reasons"]
        .as_array()
        .filter(|rows| rows.len() == navigation_targets.len())
        .ok_or("operator-registration-operation-inventory-mismatch")?
        .iter()
        .map(|value| match value {
            Value::Null => Ok(None),
            Value::String(value) => Ok(Some(value.clone())),
            _ => Err("operator-registration-operation-inventory-mismatch"),
        })
        .collect::<Result<Vec<_>, _>>()?;
    let operation_ids =
        super::selector_stage::expected_registered_operation_ids(research_cases.len(), &skips)
            .map_err(|_| "operator-registration-operation-inventory-mismatch")?;
    let registered_operations = registration["operation_ids"]
        .as_array()
        .ok_or("operator-registration-operation-inventory-mismatch")?
        .iter()
        .map(|value| {
            value
                .as_str()
                .ok_or("operator-registration-operation-inventory-mismatch")
        })
        .collect::<Result<Vec<_>, _>>()?;
    if registered_operations != operation_ids.iter().map(String::as_str).collect::<Vec<_>>() {
        return Err("operator-registration-operation-inventory-mismatch".into());
    }

    let protocol_bytes = artifacts
        .get("protocol")
        .ok_or("operator-protocol-document-unavailable")?;
    let pinned_cohorts = super::capture_schedule::protocol_cohorts(protocol_bytes)
        .map_err(|_| "operator-protocol-invalid")?;
    let cohorts_sha256 = sha256(cohort_bytes);
    if pinned_cohorts != cohorts_sha256 {
        return Err("operator-protocol-cohort-pin-mismatch".into());
    }
    super::capture_schedule::validate_unique_json_keys(protocol_bytes)
        .map_err(|_| "operator-protocol-invalid")?;
    let protocol: Value =
        serde_json::from_slice(protocol_bytes).map_err(|_| "operator-protocol-json-invalid")?;
    if protocol
        .get("pool_input_mode_by_stage")
        .is_some_and(|modes| !modes.is_null())
    {
        return Err("operator-plan-input-mode-not-supported".into());
    }
    let stage_mode = match protocol.get("pool_input_mode") {
        Some(mode) => mode
            .as_str()
            .ok_or("operator-protocol-input-mode-invalid")?,
        None => "live-acquisition/1",
    };
    if stage_mode != "live-acquisition/1" {
        return Err("operator-plan-input-mode-not-supported".into());
    }
    let candidate_identity = artifacts
        .get("candidate_identity")
        .ok_or("operator-candidate-identity-unavailable")?;
    super::capture_schedule::validate_candidate_identity(
        candidate_identity,
        &sha256(candidate_identity),
    )
    .map_err(|_| "operator-candidate-identity-invalid")?;
    let acquisition_plan = build_acquisition_plan(
        canonical_uuid(&config["stage_uuid"]).map_err(|_| "operator-stage-identity-invalid")?,
        research_cases,
        navigation_targets,
    )?;
    let acquisition_sha256 = sha256(&acquisition_plan);
    if registration["pins"]["acquisition_plan"].as_str() != Some(&acquisition_sha256) {
        return Err("operator-acquisition-plan-pin-mismatch".into());
    }

    let protocol_sha256 = sha256(protocol_bytes);
    let task_id_values = task_ids.iter().map(|id| json!(id)).collect::<Vec<_>>();
    let preacquisition_raw = serde_json::to_vec(&json!({
        "schema": "coverage-preacquisition-input-manifest/1",
        "stage_uuid": config["stage_uuid"],
        "protocol_sha256": protocol_sha256,
        "cohorts_sha256": cohorts_sha256,
        "task_ids": task_id_values,
    }))
    .map_err(|_| "operator-acquisition-input-manifest-invalid")?;
    let mut acquisition_manifest_raw = serde_json::to_vec(&json!({
        "schema": "coverage-live-acquisition-manifest/1",
        "stage": stage_kind,
        "stage_uuid": config["stage_uuid"],
        "source_revision": config["source_revision"],
        "source_closure_sha256": sha256(
            artifacts
                .get("qualified_source_closure")
                .ok_or("operator-source-closure-document-unavailable")?,
        ),
        "protocol_sha256": protocol_sha256,
        "cohorts_sha256": cohorts_sha256,
        "input_manifest_sha256": sha256(&preacquisition_raw),
        "acquisition_plan_sha256": acquisition_sha256,
        "research_cases": research_cases,
        "navigation_targets": navigation_targets,
    }))
    .map_err(|_| "operator-acquisition-manifest-invalid")?;
    acquisition_manifest_raw.push(b'\n');
    let acquisition_schedule = super::acquisition::prepare(
        &acquisition_manifest_raw,
        &sha256(&acquisition_manifest_raw),
        &acquisition_plan,
    )
    .map_err(|_| "operator-acquisition-schedule-invalid")?;
    let acquisition_operations = acquisition_schedule["operations"]
        .as_array()
        .ok_or("operator-acquisition-schedule-invalid")?;
    let acquisition_task_ids = acquisition_operations
        .iter()
        .map(|row| row["operation_id"].as_str())
        .collect::<Option<Vec<_>>>();
    if acquisition_task_ids.as_deref()
        != Some(
            task_ids
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .as_slice(),
        )
    {
        return Err("operator-acquisition-task-inventory-mismatch".into());
    }

    let capture_plan = artifacts
        .get("capture_plan")
        .ok_or("operator-capture-plan-unavailable")?;
    super::capture_schedule::validate_unique_json_keys(capture_plan)
        .map_err(|_| "operator-capture-plan-json-invalid")?;
    let capture: Value =
        serde_json::from_slice(capture_plan).map_err(|_| "operator-capture-plan-json-invalid")?;
    let capture_fields = object(&capture, "operator-capture-plan-schema-invalid")?;
    if capture_fields.len() != 4
        || ["schema", "stage_uuid", "tasks", "health_calls"]
            .iter()
            .any(|field| !capture_fields.contains_key(*field))
        || capture["schema"] != "coverage-study-capture-plan/1"
    {
        return Err("operator-capture-plan-schema-invalid".into());
    }
    if capture["stage_uuid"] != config["stage_uuid"] {
        return Err("operator-capture-plan-stage-mismatch".into());
    }
    if capture["health_calls"].as_u64() != Some(1) {
        return Err("operator-capture-plan-health-calls-invalid".into());
    }
    let capture_rows = capture["tasks"]
        .as_array()
        .filter(|rows| rows.len() == task_ids.len())
        .ok_or("operator-capture-plan-task-inventory-mismatch")?;
    let mut capture_ids = Vec::with_capacity(capture_rows.len());
    let mut capture_calls = 0u64;
    for row in capture_rows {
        let fields = object(row, "operator-capture-plan-task-schema-invalid")?;
        if fields.len() != 2
            || !fields.contains_key("task_id")
            || !fields.contains_key("scraper_calls")
        {
            return Err("operator-capture-plan-task-schema-invalid".into());
        }
        let id = task_id(&row["task_id"])
            .map_err(|_| "operator-capture-plan-task-inventory-mismatch")?;
        let calls = row["scraper_calls"]
            .as_u64()
            .ok_or("operator-capture-plan-call-count-invalid")?;
        capture_ids.push(id);
        capture_calls = capture_calls
            .checked_add(calls)
            .ok_or("operator-capture-plan-call-count-invalid")?;
    }
    if capture_ids != task_ids.iter().map(String::as_str).collect::<Vec<_>>() {
        return Err("operator-capture-plan-task-inventory-mismatch".into());
    }
    if capture_calls > 640 {
        return Err("operator-capture-plan-stage-limit-exceeded".into());
    }

    Ok((task_ids, operation_ids, acquisition_sha256, capture_calls))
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

fn verify(config_path: &Path, expected_sha256: &str) -> Result<(Value, CheckoutInputs), String> {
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
    let mut artifact_bytes = BTreeMap::new();
    for (name, path) in paths {
        let bytes = read_file(
            Path::new(string(path, "operator-config-path-invalid")?),
            MAX_ARTIFACT_BYTES,
            false,
        )?;
        artifacts.insert(name.clone(), sha256(&bytes));
        artifact_bytes.insert(name.clone(), bytes);
    }
    let registration_bytes = artifact_bytes
        .get("initial_registration")
        .ok_or("operator-registration-document-unavailable")?;
    if artifacts.get("initial_registration").map(String::as_str)
        != config["initial_registration_sha256"].as_str()
        || artifacts.get("initial_registration").map(String::as_str)
            != Some(sha256(registration_bytes).as_str())
    {
        return Err("operator-registration-pin-mismatch".into());
    }
    super::capture_schedule::validate_unique_json_keys(registration_bytes)
        .map_err(|_| "operator-registration-json-invalid")?;
    let registration: Value = serde_json::from_slice(registration_bytes)
        .map_err(|_| "operator-registration-json-invalid")?;
    let registration = object(&registration, "operator-registration-binding-invalid")?;
    let registration_required = [
        "schema",
        "stage_uuid",
        "stage_kind",
        "source_revision",
        "pins",
        "operation_ids",
        "navigation_skip_reasons",
        "task_ids",
    ];
    if registration_required
        .iter()
        .any(|key| !registration.contains_key(*key))
        || registration.keys().any(|key| {
            !registration_required.contains(&key.as_str()) && key != "band_companion_sha256"
        })
    {
        return Err("operator-registration-schema-invalid".into());
    }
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
    let required_pin_names = [
        "protocol",
        "qualified_source_closure",
        "coverage_source",
        "production_rerank_source",
        "dependency_lock",
        "task_input_manifest",
        "source_capture_manifest",
        "reference_manifest",
        "answer_assessment_plan",
        "acquisition_plan",
        "capture_plan",
    ];
    if pins.len() != required_pin_names.len()
        || pins
            .keys()
            .any(|key| !required_pin_names.contains(&key.as_str()))
        || pins
            .values()
            .any(|value| value.as_str().is_none_or(|pin| !digest(pin)))
    {
        return Err("operator-registration-pin-inventory-invalid".into());
    }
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
    let protocol_bytes = artifact_bytes
        .get("protocol")
        .ok_or("operator-protocol-document-unavailable")?;
    super::capture_schedule::validate_unique_json_keys(protocol_bytes)
        .map_err(|_| "operator-protocol-json-invalid")?;
    let protocol: Value =
        serde_json::from_slice(protocol_bytes).map_err(|_| "operator-protocol-json-invalid")?;
    if artifacts.get("protocol").map(String::as_str) != Some(sha256(protocol_bytes).as_str()) {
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

    let closure_bytes = artifact_bytes
        .get("qualified_source_closure")
        .ok_or("operator-source-closure-document-unavailable")?;
    super::capture_schedule::validate_unique_json_keys(closure_bytes)
        .map_err(|_| "operator-source-closure-json-invalid")?;
    let closure: Value = serde_json::from_slice(closure_bytes)
        .map_err(|_| "operator-source-closure-json-invalid")?;
    if artifacts
        .get("qualified_source_closure")
        .map(String::as_str)
        != Some(sha256(closure_bytes).as_str())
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
    let (task_ids, operation_ids, acquisition_plan_sha256, capture_scraper_calls) =
        stage_tasks_and_plans(config, registration, &artifact_bytes)?;
    verified_bindings.insert("registration.task_ids".to_string());
    verified_bindings.insert("registration.operation_ids".to_string());
    verified_bindings.insert("registration.pins.acquisition_plan".to_string());
    verified_bindings.insert("capture_plan.stage_task_inventory".to_string());
    verified_bindings.insert("candidate_identity.canonical_schema".to_string());
    verified_bindings.insert("protocol.capture_bounds".to_string());
    let mut checkout_paths = BTreeMap::new();
    let mut checkout_material_bytes = BTreeMap::new();
    for name in CHECKOUT_SOURCE_PATHS {
        let path = PathBuf::from(string(
            paths
                .get(*name)
                .ok_or("operator-config-path-inventory-invalid")?,
            "operator-config-path-invalid",
        )?);
        let bytes = artifact_bytes
            .get(*name)
            .ok_or("operator-input-file-unavailable")?;
        checkout_paths.insert((*name).to_string(), path);
        checkout_material_bytes.insert((*name).to_string(), bytes.clone());
    }
    let configured_directories = object(
        &config["directories"],
        "operator-config-directory-inventory-invalid",
    )?;
    let mut directories = BTreeMap::new();
    for name in DIRECTORY_PATHS {
        let path = absolute_path(
            configured_directories
                .get(*name)
                .ok_or("operator-config-directory-inventory-invalid")?,
            "operator-config-directory-path-invalid",
        )?;
        directories.insert((*name).to_string(), path);
    }
    let checkout_inputs = CheckoutInputs {
        source_revision: string(
            &config["source_revision"],
            "operator-config-source-revision-invalid",
        )?
        .to_string(),
        paths: checkout_paths,
        material_bytes: checkout_material_bytes,
        directories,
    };
    Ok((
        json!({
            "measured_artifact_sha256": artifacts,
            "measured_unbound_artifacts": ["candidate_identity"],
            "registered_plan": {
                "acquisition_plan_sha256": acquisition_plan_sha256,
                "task_ids": task_ids,
                "operation_ids": operation_ids,
                "capture_scraper_calls": capture_scraper_calls,
                "capture_health_calls": 1,
            },
            "config_sha256": config_sha256,
            "initial_registration_sha256": config["initial_registration_sha256"],
            "scope": "config-registered-input-and-plan-checks-only",
            "status": "operator-inputs-inspected",
            "verified_pin_bindings": verified_bindings,
        }),
        checkout_inputs,
    ))
}

pub(super) fn cli(args: &[OsString]) -> Result<(), String> {
    let mut config_path = None;
    let mut config_pin = None;
    let mut checkout_path = None;
    let mut iter = args.iter();
    while let Some(flag) = iter.next() {
        let value = iter
            .next()
            .ok_or("usage: verify-operator-inputs --config PATH --config-sha256 SHA256")?;
        if flag == OsStr::new("--config") && config_path.is_none() {
            config_path = Some(PathBuf::from(value));
        } else if flag == OsStr::new("--config-sha256") && config_pin.is_none() {
            config_pin = Some(value.to_str().ok_or("operator-config-pin-invalid")?);
        } else if flag == OsStr::new("--checkout") && checkout_path.is_none() {
            checkout_path = Some(PathBuf::from(value));
        } else {
            return Err(
                "usage: verify-operator-inputs --config PATH --config-sha256 SHA256 [--checkout PATH]".into(),
            );
        }
    }
    let config_path = config_path.ok_or(
        "usage: verify-operator-inputs --config PATH --config-sha256 SHA256 [--checkout PATH]",
    )?;
    let config_pin = config_pin.ok_or(
        "usage: verify-operator-inputs --config PATH --config-sha256 SHA256 [--checkout PATH]",
    )?;
    let (mut result, checkout_inputs) = verify(&config_path, config_pin)?;
    if let Some(checkout_path) = checkout_path {
        let checkout_report = super::operator_checkout::verify_checkout_sources(
            &checkout_path,
            &checkout_inputs.source_revision,
            &checkout_inputs.paths,
            &checkout_inputs.material_bytes,
            false,
        )
        .map_err(str::to_string)?;
        let private_roots =
            super::operator_checkout::inspect_private_directories(&checkout_inputs.directories)
                .map_err(str::to_string)?;
        let private_roots = private_roots
            .roots
            .into_iter()
            .map(|(name, state)| {
                let state = match state {
                    super::operator_checkout::PrivateRootState::Missing => "missing",
                    super::operator_checkout::PrivateRootState::Verified => "verified",
                };
                (name, state)
            })
            .collect::<BTreeMap<_, _>>();
        result
            .as_object_mut()
            .ok_or("operator-inputs-output-failed")?
            .insert(
                "checkout_verification".to_string(),
                json!({
                    "scope": "registered-source-checkout-and-private-root-metadata-only",
                    "source_revision": checkout_report.source_revision,
                    "source_sha256": checkout_report.source_sha256,
                    "private_roots": private_roots,
                    "status": "checkout-inputs-inspected",
                }),
            );
    }
    let mut stdout = std::io::stdout().lock();
    serde_json::to_writer(&mut stdout, &result).map_err(|_| "operator-inputs-output-failed")?;
    use std::io::Write;
    stdout
        .write_all(b"\n")
        .map_err(|_| "operator-inputs-output-failed".into())
}
