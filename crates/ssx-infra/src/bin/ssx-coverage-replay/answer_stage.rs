//! Verify the registered answer handoff and issuer permit before inspection or execution.

pub(super) use super::private_artifacts::read_private_file;
use super::{
    ANSWER_EXECUTION_USAGE, ANSWER_STAGE_USAGE,
    answer_authority::VerifiedAnswerPermit,
    answer_wire::{self, Bindings, MAX_RECEIPT_BYTES},
    capture_schedule::STAGE_WALL_SECONDS,
    private_artifacts::{private_directory, read_pinned_file},
    transport::{digest as sha256, is_digest},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
#[cfg(test)]
use std::fs::OpenOptions;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

const MAX_ARTIFACT_BYTES: usize = 4_000_000;
const MAX_ARTIFACT_TOTAL_BYTES: usize = 8_000_000;
const MAX_CATALOG_BYTES: usize = 4_000_000;
const MAX_HANDOFF_REQUEST_BYTES: usize = 128_000;
const LEGACY_REQUEST_SCHEMA: &str = "coverage-operator-phase-handoff/1";
const NATIVE_REQUEST_SCHEMA: &str = "coverage-native-answer-phase-handoff/1";

struct NativeRequestPins {
    request_sha256: String,
    executable_sha256: String,
}

struct StageLocator {
    config_path: PathBuf,
    config_sha256: String,
    checkout_path: PathBuf,
    answer_pair_input: PathBuf,
    answer_pair_input_sha256: String,
    native: Option<NativeRequestPins>,
    active_registration_sha256: Option<String>,
}

#[derive(Debug)]
pub(super) struct VerifiedAnswerHandoff {
    pub(super) operations: Vec<Value>,
    pub(super) material: Vec<u8>,
    pub(super) manifest: Vec<u8>,
    pub(super) permit: Vec<u8>,
    pub(super) clock: Value,
    pub(super) endpoint: String,
    pub(super) directories: BTreeMap<String, PathBuf>,
    pub(super) key_path: PathBuf,
    pub(super) bindings: Bindings,
    config_sha256: String,
    request_sha256: String,
    artifact_manifest_sha256: String,
    native_request_sha256: Option<String>,
    pub(super) permit_sha256: String,
    stage_deadline_utc: String,
}

impl VerifiedAnswerHandoff {
    fn report(&self) -> Value {
        let mut report = json!({
            "schema":"coverage-native-answer-stage-handoff/1",
            "status":"handoff-and-issuer-permit-verified",
            "dispatch":"not-performed-by-inspection-command",
            "stage_uuid":self.bindings.stage_uuid,
            "source_revision":self.bindings.source_revision,
            "config_sha256":self.config_sha256,
            "request_sha256":self.request_sha256,
            "artifact_manifest_sha256":self.artifact_manifest_sha256,
            "permit_sha256":self.permit_sha256,
            "operation_count":self.bindings.operation_ids.len(),
            "stage_deadline_utc":self.stage_deadline_utc,
            "semantic_grade":false,
            "fresh_execution_authorized":false,
        });
        if let Some(pin) = &self.native_request_sha256 {
            report["native_request_sha256"] = json!(pin);
        }
        report
    }
}

fn canonical_value(value: &Value) -> Result<Vec<u8>, String> {
    super::intent_replay::canonical(value)
}

// Validate the original number tokens before parsing into serde_json::Value.
fn validate_clock_encoding(raw: &[u8]) -> Result<(), String> {
    let text = std::str::from_utf8(raw).map_err(|_| "answer stage clock invalid")?;
    let canonical = ssx_json::canonical_json_text(text, ssx_json::JsonProfile::Utf8Compact)
        .map_err(|_| "answer stage clock invalid")?;
    if canonical != raw {
        return Err("answer stage clock schema invalid".into());
    }
    Ok(())
}

fn parse_handoff_request(raw: &[u8], stage: &str, schema: &str) -> Result<Value, String> {
    super::capture_schedule::validate_unique_json_keys(raw)
        .map_err(|_| "answer handoff request duplicate key")?;
    let request: Value =
        serde_json::from_slice(raw).map_err(|_| "answer handoff request invalid")?;
    if canonical_value(&request)? != raw
        || request.as_object().is_none_or(|object| {
            object.len() != 8
                || [
                    "schema",
                    "stage_uuid",
                    "scope",
                    "request_id",
                    "request_sha256",
                    "bindings",
                    "phase_artifacts",
                    "phase_artifacts_sha256",
                ]
                .iter()
                .any(|key| !object.contains_key(*key))
        })
        || request["schema"] != schema
        || request["stage_uuid"] != stage
        || request["scope"] != "answer-execution"
        || request["request_id"] != "permit"
    {
        return Err("answer handoff request binding invalid".into());
    }
    let bindings = request["bindings"]
        .as_object()
        .ok_or("answer handoff bindings missing")?;
    if request["request_sha256"] != sha256(&canonical_value(&Value::Object(bindings.clone()))?) {
        return Err("answer handoff request digest mismatch".into());
    }
    let manifest = &request["phase_artifacts"];
    if manifest.as_object().is_none_or(|object| {
        object.len() != 5
            || ["schema", "stage_uuid", "scope", "request_id", "files"]
                .iter()
                .any(|key| !object.contains_key(*key))
    }) || manifest["schema"] != "coverage-operator-phase-artifacts/1"
        || manifest["stage_uuid"] != stage
        || manifest["scope"] != "answer-execution"
        || manifest["request_id"] != "permit"
    {
        return Err("answer handoff artifact manifest binding invalid".into());
    }
    if request["phase_artifacts_sha256"] != sha256(&canonical_value(manifest)?) {
        return Err("answer handoff artifact manifest digest mismatch".into());
    }
    Ok(request)
}

fn valid_operation_id(value: &str) -> bool {
    value.len() <= 64 && super::answer_pairs::identifier(value)
}

fn validate_answer_task_material(raw: &[u8], stage: &str) -> Result<Vec<String>, String> {
    super::capture_schedule::validate_unique_json_keys(raw)
        .map_err(|_| "answer task material duplicate key")?;
    let material: Value =
        serde_json::from_slice(raw).map_err(|_| "answer task material invalid")?;
    if canonical_value(&material)? != raw
        || material.as_object().is_none_or(|object| {
            object.len() != 3
                || ["schema", "stage_uuid", "tasks"]
                    .iter()
                    .any(|key| !object.contains_key(*key))
        })
        || material["schema"] != "coverage-answer-task-material/1"
        || material["stage_uuid"] != stage
    {
        return Err("answer task material binding invalid".into());
    }
    let tasks = material["tasks"]
        .as_array()
        .filter(|rows| rows.len() == 8)
        .ok_or("answer task material inventory invalid")?;
    let mut task_ids = BTreeSet::new();
    let mut operation_ids = vec!["readiness-1".to_owned(), "readiness-2".to_owned()];
    for task in tasks {
        if task.as_object().is_none_or(|object| {
            object.len() != 8
                || [
                    "task_id",
                    "kind",
                    "query",
                    "purpose",
                    "critical_checks",
                    "answers",
                    "catalog_base64",
                    "catalog_sha256",
                ]
                .iter()
                .any(|key| !object.contains_key(*key))
        }) {
            return Err("answer task material row shape invalid".into());
        }
        let task_id = task["task_id"]
            .as_str()
            .filter(|id| valid_operation_id(id))
            .ok_or("answer task material identity invalid")?;
        if !task_ids.insert(task_id.to_owned())
            || task["kind"] != "research"
            || task["query"].as_str().is_none_or(str::is_empty)
            || task["purpose"].as_str().is_none_or(str::is_empty)
            || task["critical_checks"].as_array().is_none_or(Vec::is_empty)
        {
            return Err("answer task material identity or fields invalid".into());
        }
        let catalog_pin = task["catalog_sha256"]
            .as_str()
            .filter(|pin| is_digest(pin))
            .ok_or("answer task catalog pin invalid")?;
        let catalog_encoded = task["catalog_base64"]
            .as_str()
            .filter(|text| text.len() <= 5_333_336)
            .ok_or("answer task catalog encoding invalid")?;
        let catalog = STANDARD
            .decode(catalog_encoded)
            .map_err(|_| "answer task catalog encoding invalid")?;
        if catalog.len() > MAX_CATALOG_BYTES || sha256(&catalog) != catalog_pin {
            return Err("answer task catalog digest mismatch".into());
        }
        let answers = task["answers"]
            .as_array()
            .filter(|rows| rows.len() == 2)
            .ok_or("answer task arm inventory invalid")?;
        for (answer, arm) in answers.iter().zip(["w0", "candidate"]) {
            if answer.as_object().is_none_or(|object| {
                object.len() != 5
                    || [
                        "arm",
                        "body_base64",
                        "body_sha256",
                        "delivered_source_ids",
                        "delivered_evidence_ids",
                    ]
                    .iter()
                    .any(|key| !object.contains_key(*key))
            }) || answer["arm"] != arm
                || answer["delivered_source_ids"].as_array().is_none()
                || answer["delivered_evidence_ids"].as_array().is_none()
            {
                return Err("answer task arm binding invalid".into());
            }
            let body_pin = answer["body_sha256"]
                .as_str()
                .filter(|pin| is_digest(pin))
                .ok_or("answer task body pin invalid")?;
            let body_encoded = answer["body_base64"]
                .as_str()
                .filter(|text| text.len() <= 512_000)
                .ok_or("answer task body encoding invalid")?;
            let body = STANDARD
                .decode(body_encoded)
                .map_err(|_| "answer task body encoding invalid")?;
            if body.is_empty() || body.len() > answer_wire::MAX_REQUEST || sha256(&body) != body_pin
            {
                return Err("answer task body digest or size invalid".into());
            }
            for key in ["delivered_source_ids", "delivered_evidence_ids"] {
                if answer[key]
                    .as_array()
                    .is_none_or(|rows| rows.iter().any(|row| row.as_str().is_none()))
                {
                    return Err("answer task delivered inventory invalid".into());
                }
            }
            let operation_id = format!("answer-{task_id}-{arm}");
            if !valid_operation_id(&operation_id) {
                return Err("answer task operation identity invalid".into());
            }
            operation_ids.push(operation_id);
        }
    }
    Ok(operation_ids)
}

fn validate_answer_request_manifest(
    raw: &[u8],
    expected_operation_ids: &[String],
    expected_mode: &str,
) -> Result<(Value, Vec<String>), String> {
    super::capture_schedule::validate_unique_json_keys(raw)
        .map_err(|_| "answer request manifest duplicate key")?;
    let manifest: Value =
        serde_json::from_slice(raw).map_err(|_| "answer request manifest invalid")?;
    if canonical_value(&manifest)? != raw
        || manifest.as_object().is_none_or(|object| {
            object.len() != 2
                || !object.contains_key("endpoint_security_mode")
                || !object.contains_key("operations")
        })
        || manifest["endpoint_security_mode"] != expected_mode
    {
        return Err("answer request manifest binding invalid".into());
    }
    let operations = manifest["operations"]
        .as_array()
        .filter(|rows| rows.len() == answer_wire::MAX_CALLS)
        .ok_or("answer operation inventory invalid")?;
    if expected_operation_ids.len() != answer_wire::MAX_CALLS {
        return Err("answer task operation inventory invalid".into());
    }
    let mut operation_ids = Vec::with_capacity(operations.len());
    for (index, row) in operations.iter().enumerate() {
        let required = [
            "slot",
            "operation_id",
            "kind",
            "task_id",
            "arm",
            "request_body_sha256",
            "request_bytes",
        ];
        let operation_id = row["operation_id"]
            .as_str()
            .ok_or("answer operation identity invalid")?;
        let expected_id = &expected_operation_ids[index];
        if row.as_object().is_none_or(|object| {
            object.len() != required.len() || required.iter().any(|key| !object.contains_key(*key))
        }) || row["slot"] != (index + 1) as u64
            || operation_id != expected_id.as_str()
            || !row["request_body_sha256"].as_str().is_some_and(is_digest)
            || row["request_bytes"]
                .as_u64()
                .is_none_or(|size| size == 0 || size > answer_wire::MAX_REQUEST as u64)
            || (index < 2
                && (row["kind"] != "readiness"
                    || row["task_id"] != format!("neutral-{}", index + 1)
                    || !row["arm"].is_null()))
            || (index >= 2 && {
                let expected_task = expected_id
                    .strip_prefix("answer-")
                    .and_then(|tail| tail.rsplit_once('-'));
                row["kind"] != "answer"
                    || expected_task
                        .is_none_or(|(task_id, arm)| row["task_id"] != task_id || row["arm"] != arm)
            })
        {
            return Err("answer operation manifest row invalid".into());
        }
        operation_ids.push(operation_id.to_owned());
    }
    if operation_ids.iter().collect::<BTreeSet<_>>().len() != answer_wire::MAX_CALLS {
        return Err("answer operation identity duplicated".into());
    }
    Ok((manifest, operation_ids))
}

fn validate_bound_answer_request_manifest(
    raw: &[u8],
    material: &[u8],
    stage: &str,
    mode: &str,
) -> Result<(Value, Vec<String>, Vec<Value>), String> {
    let ids = validate_answer_task_material(material, stage)?;
    let (manifest, operation_ids) = validate_answer_request_manifest(raw, &ids, mode)?;
    let compiled = super::answer_pairs::compile_registered_material(material)?;
    let rows = manifest["operations"]
        .as_array()
        .ok_or("missing answer operations")?;
    if compiled.len() != rows.len() {
        return Err("compiled answer operation count mismatch".into());
    }
    for (row, operation) in rows.iter().zip(&compiled) {
        let body = operation["request_json"]
            .as_str()
            .ok_or("compiled answer body missing")?;
        let body_sha256 = sha256(body.as_bytes());
        if row["operation_id"] != operation["operation_id"]
            || row["request_body_sha256"] != body_sha256
            || row["request_bytes"] != body.len() as u64
            || operation["request_sha256"] != body_sha256
        {
            return Err("compiled answer operation manifest mismatch".into());
        }
    }
    Ok((manifest, operation_ids, compiled))
}

fn verify_rebuilt_material(material: &[u8], pair_input: &[u8], stage: &str) -> Result<(), String> {
    let rebuilt = super::answer_pairs::prepare_material(pair_input, stage)?;
    if rebuilt != material {
        return Err("answer task material differs from independently rebuilt source".into());
    }
    Ok(())
}

// Registered files retain their exact source bytes, including formatting and newlines.
fn validate_registered_json(raw: &[u8], expected: &[u8]) -> Result<Value, String> {
    if raw != expected {
        return Err("answer handoff registered input bytes mismatch".into());
    }
    super::capture_schedule::validate_unique_json_keys(raw)
        .map_err(|_| "answer handoff registered input duplicate key")?;
    serde_json::from_slice(raw).map_err(|_| "answer handoff registered input invalid".into())
}

fn pinned_artifact(root: &Path, name: &str, pin: &str, limit: usize) -> Result<Vec<u8>, String> {
    if name.is_empty()
        || name.len() > 64
        || !name.as_bytes()[0].is_ascii_lowercase()
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"_-".contains(&byte))
    {
        return Err("answer handoff artifact name invalid".into());
    }
    read_pinned_file(&root.join(format!("{name}.bin")), pin, limit, true)
}

/// Validate the same wall and monotonic deadlines at inspection and during execution.
pub(super) fn stage_remaining(clock: &Value) -> Result<std::time::Duration, String> {
    let start_text = clock["stage_started_utc"]
        .as_str()
        .filter(|value| value.ends_with('Z'))
        .ok_or("answer stage clock invalid")?;
    let end_text = clock["stage_deadline_utc"]
        .as_str()
        .filter(|value| value.ends_with('Z'))
        .ok_or("answer stage clock invalid")?;
    let start =
        OffsetDateTime::parse(start_text, &Rfc3339).map_err(|_| "answer stage clock invalid")?;
    let end =
        OffsetDateTime::parse(end_text, &Rfc3339).map_err(|_| "answer stage clock invalid")?;
    let now = OffsetDateTime::now_utc();
    let monotonic_start = clock["stage_started_monotonic"]
        .as_f64()
        .ok_or("answer stage clock monotonic values invalid")?;
    let monotonic_deadline = clock["stage_deadline_monotonic"]
        .as_f64()
        .ok_or("answer stage clock monotonic values invalid")?;
    if end - start != time::Duration::seconds(STAGE_WALL_SECONDS as i64)
        || !monotonic_start.is_finite()
        || !monotonic_deadline.is_finite()
        || monotonic_start < 0.0
        || (monotonic_deadline - monotonic_start - STAGE_WALL_SECONDS as f64).abs() > 0.000_001
        || ((end - start).as_seconds_f64() - (monotonic_deadline - monotonic_start)).abs() > 2.0
    {
        return Err("answer stage clock bound invalid".into());
    }
    let monotonic = nix::time::clock_gettime(nix::time::ClockId::CLOCK_MONOTONIC)
        .map_err(|_| "answer stage monotonic clock unavailable")?;
    let monotonic_now = monotonic.tv_sec() as f64 + monotonic.tv_nsec() as f64 / 1_000_000_000.0;
    if monotonic_now < monotonic_start
        || monotonic_now >= monotonic_deadline
        || now < start
        || now >= end
        || ((now - start).as_seconds_f64() - (monotonic_now - monotonic_start)).abs() > 2.0
    {
        return Err("answer stage clock is not active".into());
    }
    std::time::Duration::try_from_secs_f64(
        (monotonic_deadline - monotonic_now).min((end - now).as_seconds_f64()),
    )
    .map_err(|_| "answer stage deadline invalid".into())
}

fn native_capture_mode(
    verified: &super::operator_inputs::VerifiedOperatorInputs,
    root: &Path,
    raw: &[u8],
    manifest: Option<&[u8]>,
) -> Result<(), String> {
    use super::operator_inputs::PoolInputMode;
    if verified.pool_mode == PoolInputMode::FrozenPool {
        return Ok(());
    }
    super::capture_schedule::validate_unique_json_keys(raw)?;
    let inventory: Value =
        serde_json::from_slice(raw).map_err(|_| "native answer capture inventory invalid")?;
    let stage = verified.config["stage_uuid"]
        .as_str()
        .ok_or("registered answer stage missing")?;
    let manifest = manifest.ok_or("answer capture manifest missing")?;
    if inventory["source_manifest_sha256"] != sha256(manifest)
        || inventory["stage_uuid"] != stage
        || inventory["source_revision"] != verified.checkout.source_revision
        || inventory["protocol_sha256"] != verified.artifact_sha256["protocol"]
        || inventory["cohorts_sha256"] != verified.artifact_sha256["cohorts"]
    {
        return Err("answer capture evidence does not bind the current registered stage".into());
    }
    match verified.pool_mode {
        PoolInputMode::LiveAcquisition
            if inventory["schema"] == "coverage-source-capture-inventory/1" =>
        {
            Ok(())
        }
        PoolInputMode::SavedDevelopment => {
            let manifest_pin = inventory["source_manifest_sha256"]
                .as_str()
                .ok_or("answer saved capture manifest pin missing")?;
            let import_pin = inventory["import_receipt_sha256"]
                .as_str()
                .ok_or("answer saved import receipt pin missing")?;
            let reference = read_private_file(&root.join("import-reference.json"), 16_384, true)?;
            super::capture_schedule::validate_unique_json_keys(&reference)?;
            let reference: Value = serde_json::from_slice(&reference)
                .map_err(|_| "answer saved import reference invalid")?;
            if reference["schema"] != "coverage-saved-corpus-import-reference/1"
                || reference["stage_uuid"] != stage
                || reference["origin_package_sha256"]
                    != verified.config["saved_origin"]["expected_package_sha256"]
                || reference["origin_stage_uuid"] != inventory["origin_stage_uuid"]
                || reference["capture_inventory_sha256"] != sha256(raw)
                || reference["capture_manifest_sha256"] != manifest_pin
                || reference["import_receipt_sha256"] != import_pin
                || reference["current_capture_calls"] != 0
                || reference["current_search_calls"] != 0
            {
                return Err(
                    "answer saved corpus import and capture inventory bindings conflict".into(),
                );
            }
            super::saved_import::verify_registered_capture(
                root,
                &inventory,
                stage,
                manifest_pin,
                import_pin,
                &verified.config["saved_origin"]["expected_package_sha256"],
            )
        }
        _ => Err("answer capture evidence does not match registered pool mode".into()),
    }
}

fn validate_request_context(
    request: &Value,
    verified: &super::operator_inputs::VerifiedOperatorInputs,
    locator: &StageLocator,
) -> Result<(), String> {
    let bindings = request["bindings"]
        .as_object()
        .ok_or("answer handoff bindings missing")?;
    let mut expected_keys = vec![
        "source_closure_sha256",
        "stage_uuid",
        "source_revision",
        "protocol_sha256",
        "cohorts_sha256",
        "operation_manifest_sha256",
        "endpoint_sha256",
        "resolved_destination_sha256",
        "endpoint_security_mode",
        "operation_ids",
    ];
    if locator.native.is_some() {
        expected_keys.extend(["native_runtime", "answer_pair_input_sha256"]);
    } else {
        expected_keys.extend([
            "active_python_environment",
            "active_python_environment_sha256",
        ]);
    }
    if verified.config["stage_kind"] == "confirmation" {
        expected_keys.extend(["development_receipt_sha256", "development_stage_uuid"]);
    }
    if bindings.len() != expected_keys.len()
        || expected_keys.iter().any(|key| !bindings.contains_key(*key))
    {
        return Err("answer handoff binding field set invalid".into());
    }

    if let Some(pins) = &locator.native {
        if verified.pool_mode != super::operator_inputs::PoolInputMode::FrozenPool
            && locator.active_registration_sha256.is_none()
        {
            return Err("native answer handoff requires independently pinned late registration for this pool mode".into());
        }
        let runtime = json!({
            "schema": "coverage-native-answer-runtime/1",
            "executable_sha256": pins.executable_sha256,
            "source_revision": verified.checkout.source_revision,
            "source_closure_sha256": verified.artifact_sha256["qualified_source_closure"],
        });
        if bindings["native_runtime"] != runtime
            || bindings["answer_pair_input_sha256"] != locator.answer_pair_input_sha256
        {
            return Err("native answer handoff runtime or pair input binding mismatch".into());
        }
        if super::registered_stage::executable_sha256()? != pins.executable_sha256 {
            return Err("native answer running executable digest mismatch".into());
        }
    } else {
        let active_environment = &bindings["active_python_environment"];
        let active_environment_sha = bindings["active_python_environment_sha256"]
            .as_str()
            .filter(|pin| is_digest(pin))
            .ok_or("answer handoff active environment pin missing")?;
        if active_environment["schema"] != "coverage-active-python-environment/1"
            || sha256(&canonical_value(active_environment)?) != active_environment_sha
        {
            return Err("answer handoff active environment pin mismatch".into());
        }
    }
    Ok(())
}

fn inspect_handoff(locator: &StageLocator) -> Result<VerifiedAnswerHandoff, String> {
    if !is_digest(&locator.config_sha256) {
        return Err("answer stage locator invalid".into());
    }
    let verified = super::operator_inputs::verify(&locator.config_path, &locator.config_sha256)?;
    if verified.pool_mode == super::operator_inputs::PoolInputMode::SavedDevelopment {
        if locator.native.is_none() {
            return Err(
                "saved-development answer handoff requires native request and executable pins"
                    .into(),
            );
        }
        if locator.active_registration_sha256.is_none() {
            return Err(
                "saved-development answer handoff requires an independent late registration pin"
                    .into(),
            );
        }
    }
    let checkout = super::operator_checkout::verify_checkout_sources_with_pins(
        &locator.checkout_path,
        &verified.checkout.source_revision,
        &verified.checkout.paths,
        &verified.checkout.material_bytes,
        verified.pool_mode.permits_retained_rerank(),
        verified.checkout.source_pins.as_ref(),
    )
    .map_err(str::to_string)?;
    let _roots =
        super::operator_checkout::inspect_private_directories(&verified.checkout.directories)
            .map_err(str::to_string)?;
    let development = super::operator_inputs::verify_development_receipt(&verified)?;
    let config = &verified.config;
    let stage = config["stage_uuid"]
        .as_str()
        .ok_or("answer stage registered identity invalid")?;
    let handoff_root = verified
        .checkout
        .directories
        .get("operator_handoff")
        .ok_or("answer stage registered handoff root missing")?;
    private_directory(handoff_root)?;
    let stage_root = handoff_root.join(stage);
    private_directory(&stage_root)?;
    let scope_root = stage_root.join("answer-execution");
    private_directory(&scope_root)?;
    let requests_root = scope_root.join("requests");
    private_directory(&requests_root)?;
    let request_path = requests_root.join("permit.json");
    let (request_raw, schema) = match &locator.native {
        Some(pins) => (
            read_pinned_file(
                &request_path,
                &pins.request_sha256,
                MAX_HANDOFF_REQUEST_BYTES,
                true,
            )?,
            NATIVE_REQUEST_SCHEMA,
        ),
        None => (
            read_private_file(&request_path, MAX_HANDOFF_REQUEST_BYTES, true)?,
            LEGACY_REQUEST_SCHEMA,
        ),
    };
    let request = parse_handoff_request(&request_raw, stage, schema)?;
    validate_request_context(&request, &verified, locator)?;
    let bindings = request["bindings"]
        .as_object()
        .ok_or("answer handoff bindings missing")?;
    let manifest = &request["phase_artifacts"];
    let artifact_rows = manifest["files"]
        .as_array()
        .filter(|rows| !rows.is_empty() && rows.len() <= 128)
        .ok_or("answer handoff artifact inventory invalid")?;
    let artifact_parent = scope_root.join("artifacts");
    private_directory(&artifact_parent)?;
    let artifact_root = artifact_parent.join("permit");
    private_directory(&artifact_root)?;
    let mut artifacts = BTreeMap::new();
    let mut previous = String::new();
    let mut total = 0usize;
    for row in artifact_rows {
        let name = row["name"]
            .as_str()
            .ok_or("answer handoff artifact row invalid")?;
        let pin = row["sha256"]
            .as_str()
            .filter(|pin| is_digest(pin))
            .ok_or("answer handoff artifact row invalid")?;
        let size = row["bytes"]
            .as_u64()
            .filter(|size| *size > 0 && *size <= MAX_ARTIFACT_BYTES as u64)
            .ok_or("answer handoff artifact row invalid")? as usize;
        if row.as_object().is_none_or(|map| map.len() != 3) || name <= previous.as_str() {
            return Err("answer handoff artifact ordering invalid".into());
        }
        previous = name.to_owned();
        let bytes = pinned_artifact(&artifact_root, name, pin, MAX_ARTIFACT_BYTES)?;
        if bytes.len() != size {
            return Err("answer handoff artifact size mismatch".into());
        }
        total = total
            .checked_add(size)
            .ok_or("answer handoff artifact total overflow")?;
        if total > MAX_ARTIFACT_TOTAL_BYTES {
            return Err("answer handoff artifacts exceed aggregate limit".into());
        }
        artifacts.insert(name.to_owned(), bytes);
    }
    if config["stage_kind"] == "confirmation" {
        let development_sha = config["development_receipt_sha256"]
            .as_str()
            .ok_or("answer confirmation receipt pin missing")?;
        let development_uuid = config["development_stage_uuid"]
            .as_str()
            .ok_or("answer confirmation stage identity missing")?;
        let development_raw = read_private_file(
            Path::new(
                config["private_paths"]["development_pass_receipt"]
                    .as_str()
                    .ok_or("answer confirmation receipt path missing")?,
            ),
            MAX_RECEIPT_BYTES,
            true,
        )?;
        if development["status"] != "verified"
            || sha256(&development_raw) != development_sha
            || artifacts.get("development-pass-receipt") != Some(&development_raw)
            || bindings.get("development_receipt_sha256") != Some(&json!(development_sha))
            || bindings.get("development_stage_uuid") != Some(&json!(development_uuid))
        {
            return Err("answer confirmation receipt handoff mismatch".into());
        }
    } else if artifacts.contains_key("development-pass-receipt")
        || bindings.contains_key("development_receipt_sha256")
        || bindings.contains_key("development_stage_uuid")
    {
        return Err("answer development receipt unexpected".into());
    }
    for required in [
        "source-closure",
        "initial-registration",
        "protocol",
        "cohorts",
        "active-registration",
        "answer-request-manifest",
        "answer-task-material",
        "stage-clock",
    ] {
        if !artifacts.contains_key(required) {
            return Err("answer handoff required artifact missing".into());
        }
    }
    let mut registered = BTreeMap::new();
    for (artifact_name, input_name) in [
        ("protocol", "protocol"),
        ("cohorts", "cohorts"),
        ("source-closure", "qualified_source_closure"),
        ("initial-registration", "initial_registration"),
        ("candidate-identity", "candidate_identity"),
        ("acquisition-plan", "acquisition_plan"),
    ] {
        let expected = if input_name == "acquisition_plan" {
            verified.acquisition_plan.as_slice()
        } else {
            verified
                .artifacts
                .get(input_name)
                .map(Vec::as_slice)
                .ok_or("answer handoff registered input missing")?
        };
        let raw = artifacts
            .get(artifact_name)
            .ok_or("answer handoff registered input missing")?;
        let value = validate_registered_json(raw, expected)?;
        if matches!(artifact_name, "protocol" | "source-closure") {
            registered.insert(artifact_name, value);
        }
    }
    for (input_name, input_bytes) in &verified.artifacts {
        if input_name == "initial_registration" {
            continue;
        }
        let phase_name = format!("static-{}", input_name.replace('_', "-"));
        if artifacts.get(&phase_name) != Some(input_bytes) {
            return Err("answer handoff static material mismatch".into());
        }
    }
    let protocol = registered
        .get("protocol")
        .ok_or("answer handoff protocol missing")?;
    let retained_capture_manifest =
        if locator.native.is_some() || verified.pool_mode.permits_retained_rerank() {
            let reference_raw = artifacts
                .get("answer-source-reference")
                .ok_or("answer source reference missing")?;
            super::capture_schedule::validate_unique_json_keys(reference_raw)
                .map_err(|_| "answer source reference duplicate key")?;
            let reference: Value = serde_json::from_slice(reference_raw)
                .map_err(|_| "answer source reference invalid")?;
            let capture_root = verified.checkout.directories["capture_receipts"].join(stage);
            let selector_root = &verified.checkout.directories["selector_results"];
            private_directory(&capture_root)?;
            private_directory(selector_root)?;
            let capture_inventory =
                read_private_file(&capture_root.join("inventory.json"), 4_000_000, true)?;
            let selector_inventory = read_private_file(
                &selector_root.join(format!("{stage}.terminal-inventory.json")),
                4_000_000,
                true,
            )?;
            if canonical_value(&reference)? != *reference_raw
                || reference.as_object().is_none_or(|map| {
                    map.len() != 4
                        || [
                            "schema",
                            "stage_uuid",
                            "capture_inventory_sha256",
                            "selector_terminal_inventory_sha256",
                        ]
                        .iter()
                        .any(|key| !map.contains_key(*key))
                })
                || reference["schema"] != "coverage-answer-source-reference/1"
                || reference["stage_uuid"] != stage
                || reference["capture_inventory_sha256"] != sha256(&capture_inventory)
                || reference["selector_terminal_inventory_sha256"] != sha256(&selector_inventory)
            {
                return Err("answer source reference binding mismatch".into());
            }
            if locator.native.is_some() {
                native_capture_mode(
                    &verified,
                    &capture_root,
                    &capture_inventory,
                    artifacts.get("capture-manifest").map(Vec::as_slice),
                )?;
            }
            Some(capture_root.join("source-manifest.json"))
        } else {
            if artifacts.contains_key("answer-source-reference") {
                return Err("answer source reference unexpected for live mode".into());
            }
            None
        };
    let active_registration = &artifacts["active-registration"];
    let initial_registration = &artifacts["initial-registration"];
    let registration = if let Some(pin) = locator.active_registration_sha256.as_deref() {
        if locator.native.is_none() {
            return Err("independent late registration requires native answer handoff".into());
        }
        let late_scope = stage_root.join("late-registration");
        private_directory(&late_scope)?;
        let late_responses = late_scope.join("responses");
        private_directory(&late_responses)?;
        let late = read_pinned_file(
            &late_responses.join("registration-1.receipt"),
            pin,
            MAX_ARTIFACT_BYTES,
            true,
        )
        .map_err(|_| "independent late registration pin mismatch or receipt unavailable")?;
        if &late != active_registration {
            return Err(
                "answer late registration differs from independently pinned issuer receipt".into(),
            );
        }
        let capture_path = retained_capture_manifest.ok_or("answer capture manifest missing")?;
        let capture = read_private_file(&capture_path, 2_000_000, true)?;
        if artifacts.get("capture-manifest") != Some(&capture) {
            return Err("answer late registration capture manifest binding mismatch".into());
        }
        let tasks = artifacts
            .get("task-input-manifest")
            .ok_or("answer late registration task manifest missing")?;
        super::late_registration::verify(
            initial_registration,
            active_registration,
            pin,
            tasks,
            &capture,
        )?
    } else {
        super::capture_schedule::validate_unique_json_keys(active_registration)
            .map_err(|_| "answer handoff registered input duplicate key")?;
        let active_value: Value = serde_json::from_slice(active_registration)
            .map_err(|_| "answer handoff registered input invalid")?;
        if canonical_value(&active_value)? != *active_registration
            || ((config["stage_kind"] == "development" || locator.native.is_some())
                && active_registration != initial_registration)
        {
            return Err("answer handoff active registration invalid".into());
        }
        active_value
    };
    let source_closure = registered
        .get("source-closure")
        .ok_or("answer handoff source closure missing")?;
    let protocol_sha = sha256(&artifacts["protocol"]);
    let cohorts_sha = sha256(&artifacts["cohorts"]);
    let closure_sha = sha256(&artifacts["source-closure"]);
    if registration["stage_uuid"] != stage
        || registration["source_revision"] != config["source_revision"]
        || registration["pins"]["protocol"] != protocol_sha
        || registration["pins"]["qualified_source_closure"] != closure_sha
        || protocol["cohorts_sha256"] != cohorts_sha
        || source_closure["source_revision"] != config["source_revision"]
        || bindings.get("source_closure_sha256") != Some(&json!(closure_sha))
        || bindings.get("stage_uuid") != Some(&json!(stage))
        || bindings.get("source_revision") != config.get("source_revision")
        || bindings.get("protocol_sha256") != Some(&json!(protocol_sha))
        || bindings.get("cohorts_sha256") != Some(&json!(cohorts_sha))
        || sha256(&artifacts["initial-registration"])
            != verified.config["initial_registration_sha256"]
                .as_str()
                .unwrap_or_default()
    {
        return Err("answer handoff registered artifacts mismatch".into());
    }
    if !locator.answer_pair_input.is_absolute()
        || !is_digest(&locator.answer_pair_input_sha256)
        || locator.answer_pair_input.starts_with(handoff_root)
    {
        return Err("independent answer pair input locator invalid".into());
    }
    let parent = locator
        .answer_pair_input
        .parent()
        .ok_or("answer pair input parent missing")?;
    private_directory(parent)?;
    let resolved = fs::canonicalize(&locator.answer_pair_input)
        .map_err(|_| "answer pair input unavailable")?;
    if resolved != locator.answer_pair_input || resolved.starts_with(handoff_root) {
        return Err("independent answer pair input path invalid".into());
    }
    let pair_input = read_pinned_file(
        &locator.answer_pair_input,
        &locator.answer_pair_input_sha256,
        super::answer_pairs::MAX_INPUT_BYTES,
        true,
    )?;
    verify_rebuilt_material(&artifacts["answer-task-material"], &pair_input, stage)?;
    let operation_manifest = &artifacts["answer-request-manifest"];
    super::capture_schedule::validate_unique_json_keys(operation_manifest)
        .map_err(|_| "answer request manifest duplicate key")?;
    let operation_manifest_value: Value = serde_json::from_slice(operation_manifest)
        .map_err(|_| "answer request manifest invalid")?;
    if canonical_value(&operation_manifest_value)? != *operation_manifest
        || operation_manifest_value.as_object().is_none_or(|object| {
            object.len() != 2
                || !object.contains_key("endpoint_security_mode")
                || !object.contains_key("operations")
        })
        || bindings.get("operation_manifest_sha256") != Some(&json!(sha256(operation_manifest)))
    {
        return Err("answer request manifest pin mismatch".into());
    }
    let expected_mode = operation_manifest_value["endpoint_security_mode"]
        .as_str()
        .ok_or("answer request manifest mode missing")?;
    let (_, operation_ids, operations) = validate_bound_answer_request_manifest(
        operation_manifest,
        &artifacts["answer-task-material"],
        stage,
        expected_mode,
    )?;
    super::capture_schedule::validate_unique_json_keys(&artifacts["stage-clock"])
        .map_err(|_| "answer stage clock duplicate key")?;
    validate_clock_encoding(&artifacts["stage-clock"])?;
    let clock: Value = serde_json::from_slice(&artifacts["stage-clock"])
        .map_err(|_| "answer stage clock invalid")?;
    if clock.as_object().is_none_or(|object| {
        object.len() != 6
            || [
                "schema",
                "stage_started_monotonic",
                "stage_deadline_monotonic",
                "stage_started_utc",
                "stage_deadline_utc",
                "clock_origin_sha256",
            ]
            .iter()
            .any(|key| !object.contains_key(*key))
    }) || clock["schema"] != "coverage-frozen-collection-stage-clock/1"
        || !clock["clock_origin_sha256"].as_str().is_some_and(is_digest)
    {
        return Err("answer stage clock schema invalid".into());
    }
    let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .map_err(|_| "answer stage clock origin unavailable")?;
    let boot = boot.trim();
    if boot.len() != 36
        || !boot.is_ascii()
        || clock["clock_origin_sha256"].as_str() != Some(sha256(boot.as_bytes()).as_str())
    {
        return Err("answer stage clock origin mismatch".into());
    }
    stage_remaining(&clock)?;
    let response_root = scope_root.join("responses");
    let pin_root = scope_root.join("pins");
    private_directory(&response_root)?;
    private_directory(&pin_root)?;
    let receipt_path = response_root.join("permit.receipt");
    let receipt_raw_unpinned = read_private_file(&receipt_path, MAX_RECEIPT_BYTES, true)?;
    let pin_raw = read_private_file(&pin_root.join("permit.sha256"), 66, true)?;
    let receipt_pin = std::str::from_utf8(&pin_raw)
        .map_err(|_| "answer issuer pin invalid")?
        .strip_suffix('\n')
        .ok_or("answer issuer pin invalid")?;
    if !is_digest(receipt_pin) || sha256(&receipt_raw_unpinned) != receipt_pin {
        return Err("answer issuer receipt pin mismatch".into());
    }
    let mode = expected_mode;
    let endpoint = config["answer_endpoint"]
        .as_str()
        .ok_or("answer endpoint missing")?;
    if mode == "trusted-private-http"
        && config
            .get("allow_trusted_private_http")
            .and_then(Value::as_bool)
            != Some(true)
    {
        return Err("answer private HTTP is not enabled".into());
    }
    let resolved_sha = bindings
        .get("resolved_destination_sha256")
        .and_then(Value::as_str)
        .filter(|pin| is_digest(pin))
        .ok_or("answer destination pin missing")?;
    if mode == "https-required"
        && resolved_sha != sha256(&canonical_value(&json!({"mode":"https-required"}))?)
    {
        return Err("answer HTTPS destination pin invalid".into());
    }
    let endpoint_sha = sha256(&canonical_value(&json!({
        "endpoint": endpoint,
        "security_mode": mode,
        "resolved_destination_sha256": resolved_sha,
    }))?);
    if bindings.get("endpoint_sha256") != Some(&json!(endpoint_sha))
        || bindings.get("endpoint_security_mode") != Some(&json!(mode))
        || bindings.get("operation_ids") != Some(&json!(operation_ids))
    {
        return Err("answer handoff operation binding mismatch".into());
    }
    let permit_bindings = Bindings {
        stage_uuid: stage.to_owned(),
        source_revision: config["source_revision"]
            .as_str()
            .ok_or("answer source revision missing")?
            .to_owned(),
        protocol_sha256: protocol_sha,
        cohorts_sha256: cohorts_sha,
        operation_manifest_sha256: sha256(operation_manifest),
        endpoint_sha256: endpoint_sha,
        resolved_destination_sha256: resolved_sha.to_owned(),
        endpoint_security_mode: mode.to_owned(),
        operation_ids,
    };
    if checkout.source_revision != permit_bindings.source_revision {
        return Err("answer checkout revision mismatch".into());
    }
    VerifiedAnswerPermit::verify(&permit_bindings, &receipt_raw_unpinned, receipt_pin)
        .map_err(str::to_string)?;
    Ok(VerifiedAnswerHandoff {
        config_sha256: verified.config_sha256,
        request_sha256: request["request_sha256"]
            .as_str()
            .ok_or("answer request digest missing")?
            .to_owned(),
        artifact_manifest_sha256: request["phase_artifacts_sha256"]
            .as_str()
            .ok_or("answer artifact manifest digest missing")?
            .to_owned(),
        permit_sha256: receipt_pin.to_owned(),
        native_request_sha256: locator
            .native
            .as_ref()
            .map(|pins| pins.request_sha256.clone()),
        operations,
        material: artifacts["answer-task-material"].clone(),
        manifest: operation_manifest.clone(),
        permit: receipt_raw_unpinned,
        clock: clock.clone(),
        endpoint: endpoint.to_owned(),
        directories: verified.checkout.directories.clone(),
        key_path: PathBuf::from(
            config["private_paths"]["answer_api_key"]
                .as_str()
                .ok_or("answer key path missing")?,
        ),
        bindings: permit_bindings,
        stage_deadline_utc: clock["stage_deadline_utc"]
            .as_str()
            .ok_or("answer stage deadline missing")?
            .to_owned(),
    })
}

#[cfg(target_os = "linux")]
pub(super) struct OperatorAnswer<'a> {
    pub(super) config: &'a Path,
    pub(super) config_sha256: &'a str,
    pub(super) checkout: &'a Path,
    pub(super) pair_input: &'a Path,
    pub(super) pair_input_sha256: &'a str,
    pub(super) request_sha256: &'a str,
    pub(super) permit_sha256: &'a str,
    pub(super) executable_sha256: &'a str,
    pub(super) active_registration_sha256: &'a str,
    pub(super) clock: &'a Value,
}

#[cfg(target_os = "linux")]
pub(super) async fn execute_operator_answer(args: OperatorAnswer<'_>) -> Result<Value, String> {
    let verified = inspect_handoff(&StageLocator {
        config_path: args.config.to_path_buf(),
        config_sha256: args.config_sha256.into(),
        checkout_path: args.checkout.to_path_buf(),
        answer_pair_input: args.pair_input.to_path_buf(),
        answer_pair_input_sha256: args.pair_input_sha256.into(),
        native: Some(NativeRequestPins {
            request_sha256: args.request_sha256.into(),
            executable_sha256: args.executable_sha256.into(),
        }),
        active_registration_sha256: Some(args.active_registration_sha256.into()),
    })?;
    if sha256(&verified.permit) != args.permit_sha256 || &verified.clock != args.clock {
        return Err("answer approval does not bind operator permit or stage clock".into());
    }
    super::answer_coordinator::execute(verified).await
}

pub(super) async fn cli(args: &[std::ffi::OsString], execute: bool) -> Result<(), String> {
    let usage = if execute {
        ANSWER_EXECUTION_USAGE
    } else {
        ANSWER_STAGE_USAGE
    };
    let mut config_path = None;
    let mut config_sha256 = None;
    let mut checkout_path = None;
    let mut answer_pair_input = None;
    let mut answer_pair_input_sha256 = None;
    let mut native_request_sha256 = None;
    let mut native_executable_sha256 = None;
    let mut active_registration_sha256 = None;
    let mut iter = args.iter();
    while let Some(flag) = iter.next() {
        let value = iter.next().ok_or(usage)?;
        if flag == std::ffi::OsStr::new("--config") && config_path.is_none() {
            config_path = Some(PathBuf::from(value));
        } else if flag == std::ffi::OsStr::new("--config-sha256") && config_sha256.is_none() {
            config_sha256 = Some(value.to_str().ok_or(usage)?.to_owned());
        } else if flag == std::ffi::OsStr::new("--checkout") && checkout_path.is_none() {
            checkout_path = Some(PathBuf::from(value));
        } else if flag == std::ffi::OsStr::new("--answer-pair-input") && answer_pair_input.is_none()
        {
            answer_pair_input = Some(PathBuf::from(value));
        } else if flag == std::ffi::OsStr::new("--answer-pair-input-sha256")
            && answer_pair_input_sha256.is_none()
        {
            answer_pair_input_sha256 = Some(value.to_str().ok_or(usage)?.to_owned());
        } else if flag == std::ffi::OsStr::new("--native-request-sha256")
            && native_request_sha256.is_none()
        {
            native_request_sha256 = Some(
                value
                    .to_str()
                    .filter(|pin| is_digest(pin))
                    .ok_or(usage)?
                    .to_owned(),
            );
        } else if flag == std::ffi::OsStr::new("--native-executable-sha256")
            && native_executable_sha256.is_none()
        {
            native_executable_sha256 = Some(
                value
                    .to_str()
                    .filter(|pin| is_digest(pin))
                    .ok_or(usage)?
                    .to_owned(),
            );
        } else if flag == std::ffi::OsStr::new("--active-registration-sha256")
            && active_registration_sha256.is_none()
        {
            active_registration_sha256 = Some(
                value
                    .to_str()
                    .filter(|pin| is_digest(pin))
                    .ok_or(usage)?
                    .to_owned(),
            );
        } else {
            return Err(usage.into());
        }
    }
    let native = match (native_request_sha256, native_executable_sha256) {
        (None, None) => None,
        (Some(request_sha256), Some(executable_sha256)) => Some(NativeRequestPins {
            request_sha256,
            executable_sha256,
        }),
        _ => return Err(usage.into()),
    };
    let locator = StageLocator {
        config_path: config_path.ok_or(usage)?,
        config_sha256: config_sha256.ok_or(usage)?,
        checkout_path: checkout_path.ok_or(usage)?,
        answer_pair_input: answer_pair_input.ok_or(usage)?,
        answer_pair_input_sha256: answer_pair_input_sha256.ok_or(usage)?,
        native,
        active_registration_sha256,
    };
    let result = inspect_handoff(&locator)?;
    #[cfg(target_os = "linux")]
    if execute {
        let output = super::answer_coordinator::execute(result).await?;
        serde_json::to_writer(std::io::stdout().lock(), &output).map_err(|e| e.to_string())?;
        return std::io::stdout()
            .write_all(b"\n")
            .map_err(|e| e.to_string());
    }
    #[cfg(not(target_os = "linux"))]
    let _ = execute;
    serde_json::to_writer(std::io::stdout().lock(), &result.report())
        .map_err(|_| "answer stage output failed".to_string())?;
    std::io::stdout()
        .lock()
        .write_all(b"\n")
        .map_err(|_| "answer stage output failed".to_string())
}

#[cfg(test)]
mod tests {
    #[test]
    fn clock_encoding_preserves_original_decimal_tokens() {
        let canonical = br#"{"stage_deadline_monotonic":152256.78912345678,"stage_started_monotonic":123456.78912345678}"#;
        assert!(super::validate_clock_encoding(canonical).is_ok());
        assert!(
            super::validate_clock_encoding(br#"{ "stage_started_monotonic":123456.78912345678}"#)
                .is_err()
        );
        assert!(super::validate_clock_encoding(&[0xff]).is_err());
    }

    use super::*;

    fn issuer_shaped_request() -> Vec<u8> {
        let stage = "11111111-2222-4333-8444-555555555555";
        let bindings = json!({
            "source_closure_sha256": "a".repeat(64),
            "active_python_environment": {"schema":"coverage-active-python-environment/1"},
            "active_python_environment_sha256": "b".repeat(64),
            "stage_uuid": stage,
            "source_revision": "c".repeat(40),
            "protocol_sha256": "d".repeat(64),
            "cohorts_sha256": "e".repeat(64),
            "operation_manifest_sha256": "f".repeat(64),
            "endpoint_sha256": "1".repeat(64),
            "resolved_destination_sha256": "2".repeat(64),
            "endpoint_security_mode": "https-required",
            "operation_ids": []
        });
        let manifest = json!({
            "schema":"coverage-operator-phase-artifacts/1",
            "stage_uuid":stage,
            "scope":"answer-execution",
            "request_id":"permit",
            "files":[{"name":"protocol","sha256":"3".repeat(64),"bytes":10}]
        });
        let request = json!({
            "schema":"coverage-operator-phase-handoff/1",
            "stage_uuid":stage,
            "scope":"answer-execution",
            "request_id":"permit",
            "request_sha256":sha256(&canonical_value(&bindings).unwrap()),
            "bindings":bindings,
            "phase_artifacts":manifest,
            "phase_artifacts_sha256":sha256(&canonical_value(&manifest).unwrap())
        });
        canonical_value(&request).unwrap()
    }

    fn issuer_shaped_task_material(stage: &str) -> Vec<u8> {
        let catalog = b"{}";
        let tasks = (1..=8)
            .map(|index| {
                let task = json!({
                    "task_id":format!("R{index}"), "kind":"research",
                    "query":"synthetic query", "purpose":"fixture",
                    "critical_checks":[{"id":"F01","description":"check"}]
                });
                let body = canonical_value(&json!({
                    "task":task, "cards":[], "opening_outcomes":[],
                    "delivered_sources":[], "output_schema":{}
                })).unwrap();
                json!({
                    "task_id":format!("R{index}"),
                    "kind":"research",
                    "query":"synthetic query",
                    "purpose":"fixture",
                    "critical_checks":[{"id":"F01","description":"check"}],
                    "answers":[
                        {"arm":"w0","body_base64":STANDARD.encode(&body),"body_sha256":sha256(&body),"delivered_source_ids":[],"delivered_evidence_ids":[]},
                        {"arm":"candidate","body_base64":STANDARD.encode(&body),"body_sha256":sha256(&body),"delivered_source_ids":[],"delivered_evidence_ids":[]}
                    ],
                    "catalog_base64":STANDARD.encode(catalog),
                    "catalog_sha256":sha256(catalog)
                })
            })
            .collect::<Vec<_>>();
        canonical_value(&json!({
            "schema":"coverage-answer-task-material/1",
            "stage_uuid":stage,
            "tasks":tasks
        }))
        .unwrap()
    }

    #[test]
    fn native_answer_task_material_accepts_python_issuer_shape_and_binds_operation_order() {
        let stage = "11111111-2222-4333-8444-555555555555";
        let material = issuer_shaped_task_material(stage);
        let ids = validate_answer_task_material(&material, stage).unwrap();
        let ids = ids.iter().map(String::as_str).collect::<Vec<_>>();
        assert_eq!(ids.len(), answer_wire::MAX_CALLS);
        assert_eq!(&ids[..2], &["readiness-1", "readiness-2"]);
        assert_eq!(&ids[2..4], &["answer-R1-w0", "answer-R1-candidate"]);
        assert_eq!(&ids[16..], &["answer-R8-w0", "answer-R8-candidate"]);
    }

    #[test]
    fn native_answer_task_material_refuses_duplicate_tasks_arm_and_body_pin_drift() {
        let stage = "11111111-2222-4333-8444-555555555555";
        let material = issuer_shaped_task_material(stage);
        let mut duplicate_task: Value = serde_json::from_slice(&material).unwrap();
        duplicate_task["tasks"][1]["task_id"] = json!("R1");
        assert!(
            validate_answer_task_material(&canonical_value(&duplicate_task).unwrap(), stage)
                .is_err()
        );

        let mut swapped_arm: Value = serde_json::from_slice(&material).unwrap();
        swapped_arm["tasks"][0]["answers"]
            .as_array_mut()
            .unwrap()
            .swap(0, 1);
        assert!(
            validate_answer_task_material(&canonical_value(&swapped_arm).unwrap(), stage).is_err()
        );

        let mut stale_body_pin: Value = serde_json::from_slice(&material).unwrap();
        stale_body_pin["tasks"][0]["answers"][0]["body_sha256"] = json!("0".repeat(64));
        assert!(
            validate_answer_task_material(&canonical_value(&stale_body_pin).unwrap(), stage)
                .is_err()
        );
        assert!(
            validate_answer_task_material(&material, "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee")
                .is_err()
        );
        let material_text = std::str::from_utf8(&material).unwrap();
        let nested_duplicate = material_text.replace(
            "\"query\":\"synthetic query\"",
            "\"query\":\"synthetic query\",\"query\":\"shadowed\"",
        );
        assert_ne!(nested_duplicate, material_text);
        assert!(
            validate_answer_task_material(nested_duplicate.as_bytes(), stage)
                .unwrap_err()
                .contains("duplicate key")
        );
    }

    fn issuer_shaped_request_manifest(operation_ids: &[String]) -> Vec<u8> {
        let operations = operation_ids
            .iter()
            .enumerate()
            .map(|(index, operation_id)| {
                let (kind, task_id, arm) = if index < 2 {
                    ("readiness", format!("neutral-{}", index + 1), Value::Null)
                } else {
                    let (task_id, arm) = operation_id
                        .strip_prefix("answer-")
                        .unwrap()
                        .rsplit_once('-')
                        .unwrap();
                    ("answer", task_id.to_owned(), json!(arm))
                };
                json!({
                    "slot":index + 1,
                    "operation_id":operation_id,
                    "kind":kind,
                    "task_id":task_id,
                    "arm":arm,
                    "request_body_sha256":"a".repeat(64),
                    "request_bytes":128
                })
            })
            .collect::<Vec<_>>();
        canonical_value(&json!({
            "endpoint_security_mode":"https-required",
            "operations":operations
        }))
        .unwrap()
    }

    #[test]
    fn native_answer_registered_json_preserves_pinned_formatting() {
        let raw = b"{\n  \"a\": 1\n}\r\n";
        assert_eq!(validate_registered_json(raw, raw).unwrap()["a"], 1);
        assert!(validate_registered_json(b"{\"a\":1}", raw).is_err());
        let duplicate = b"{\"a\":1,\"a\":2}";
        assert!(validate_registered_json(duplicate, duplicate).is_err());
    }

    #[test]
    fn native_answer_material_refuses_resealed_catalog_and_delivery_metadata() {
        let stage = "11111111-2222-4333-8444-555555555555";
        let context = "Public evidence é 🦀";
        let captures = json!({"s1":{"state":"success","context":context,"context_sha256":sha256(context.as_bytes())}});
        let input = (1..=8).map(|i| json!({
            "task_index":i,"task_id":format!("R{i}"),"task_question":"Synthetic query é",
            "purpose":"fixture","critical_checks":[{"id":"F01","description":"check"}],
            "card_ids":["c1"],"source_id_by_card_id":{"c1":"s1"},"captures":captures,
            "expected_capture_inventory_sha256":sha256(&canonical_value(&captures).unwrap()),
            "orders":{"w0":["c1"],"candidate":["c1"]}
        })).collect::<Vec<_>>();
        let input = canonical_value(&json!(input)).unwrap();
        let material = super::super::answer_pairs::prepare_material(&input, stage).unwrap();
        assert!(verify_rebuilt_material(&material, &input, stage).is_ok());
        for field in ["catalog", "delivered_source_ids", "delivered_evidence_ids"] {
            let mut changed: Value = serde_json::from_slice(&material).unwrap();
            if field == "catalog" {
                let task = &mut changed["tasks"][0];
                let bytes = STANDARD
                    .decode(task["catalog_base64"].as_str().unwrap())
                    .unwrap();
                let mut catalog: Value = serde_json::from_slice(&bytes).unwrap();
                catalog["D1E0001"]["text"] = json!("changed");
                let bytes = canonical_value(&catalog).unwrap();
                task["catalog_base64"] = json!(STANDARD.encode(&bytes));
                task["catalog_sha256"] = json!(sha256(&bytes));
            } else {
                changed["tasks"][0]["answers"][0][field] = json!(["changed"]);
            }
            let changed = canonical_value(&changed).unwrap();
            assert!(validate_answer_task_material(&changed, stage).is_ok());
            assert_eq!(
                verify_rebuilt_material(&changed, &input, stage).unwrap_err(),
                "answer task material differs from independently rebuilt source"
            );
        }
    }

    #[test]
    fn native_answer_request_manifest_binds_recompiled_wire_bytes() {
        let stage = "11111111-2222-4333-8444-555555555555";
        let material = issuer_shaped_task_material(stage);
        let ids = validate_answer_task_material(&material, stage).unwrap();
        let mut manifest: Value =
            serde_json::from_slice(&issuer_shaped_request_manifest(&ids)).unwrap();
        let compiled = super::super::answer_pairs::compile_registered_material(&material).unwrap();
        assert_eq!(
            compiled.len(),
            manifest["operations"].as_array().unwrap().len()
        );
        for (row, operation) in manifest["operations"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .zip(compiled)
        {
            row["request_body_sha256"] = operation["request_sha256"].clone();
            row["request_bytes"] = json!(operation["request_json"].as_str().unwrap().len());
        }
        let raw = canonical_value(&manifest).unwrap();
        assert!(
            validate_bound_answer_request_manifest(&raw, &material, stage, "https-required")
                .is_ok()
        );
        let mut changed: Value = serde_json::from_slice(&material).unwrap();
        let answer = &mut changed["tasks"][7]["answers"][1];
        let decoded = STANDARD
            .decode(answer["body_base64"].as_str().unwrap())
            .unwrap();
        let mut body: Value = serde_json::from_slice(&decoded).unwrap();
        body["delivered_sources"] = json!([{"text":"changed"}]);
        let bytes = canonical_value(&body).unwrap();
        answer["body_base64"] = json!(STANDARD.encode(&bytes));
        answer["body_sha256"] = json!(sha256(&bytes));
        let changed = canonical_value(&changed).unwrap();
        assert!(validate_answer_task_material(&changed, stage).is_ok());
        assert!(super::super::answer_pairs::compile_registered_material(&changed).is_ok());
        assert_eq!(
            validate_bound_answer_request_manifest(&raw, &changed, stage, "https-required")
                .unwrap_err(),
            "compiled answer operation manifest mismatch"
        );
    }

    #[test]
    fn native_answer_request_manifest_accepts_exact_task_order_and_mode() {
        let stage = "11111111-2222-4333-8444-555555555555";
        let tasks = issuer_shaped_task_material(stage);
        let ids = validate_answer_task_material(&tasks, stage).unwrap();
        let manifest = issuer_shaped_request_manifest(&ids);
        let (_, operation_ids) =
            validate_answer_request_manifest(&manifest, &ids, "https-required").unwrap();
        assert_eq!(operation_ids, ids);
    }

    #[test]
    fn native_answer_request_manifest_refuses_wrong_mode_order_task_and_duplicate_ids() {
        let stage = "11111111-2222-4333-8444-555555555555";
        let tasks = issuer_shaped_task_material(stage);
        let ids = validate_answer_task_material(&tasks, stage).unwrap();
        let manifest = issuer_shaped_request_manifest(&ids);
        assert!(validate_answer_request_manifest(&manifest, &ids, "trusted-private-http").is_err());

        let mut wrong_task: Value = serde_json::from_slice(&manifest).unwrap();
        wrong_task["operations"][2]["task_id"] = json!("R2");
        assert!(
            validate_answer_request_manifest(
                &canonical_value(&wrong_task).unwrap(),
                &ids,
                "https-required"
            )
            .is_err()
        );

        let mut duplicate: Value = serde_json::from_slice(&manifest).unwrap();
        duplicate["operations"][3]["operation_id"] = json!("answer-R1-w0");
        assert!(
            validate_answer_request_manifest(
                &canonical_value(&duplicate).unwrap(),
                &ids,
                "https-required"
            )
            .is_err()
        );
    }

    #[test]
    fn native_answer_handoff_accepts_issuer_shaped_request_and_manifest() {
        let stage = "11111111-2222-4333-8444-555555555555";
        let raw = issuer_shaped_request();
        let request = parse_handoff_request(&raw, stage, LEGACY_REQUEST_SCHEMA).unwrap();
        assert_eq!(request["scope"], "answer-execution");
        assert_eq!(request["request_id"], "permit");
        assert_eq!(request["phase_artifacts"]["files"][0]["name"], "protocol");
    }

    #[test]
    fn native_answer_handoff_refuses_digest_scope_duplicate_and_shape_drift() {
        let stage = "11111111-2222-4333-8444-555555555555";
        let raw = issuer_shaped_request();
        let mut wrong_request_pin: Value = serde_json::from_slice(&raw).unwrap();
        wrong_request_pin["request_sha256"] = json!("0".repeat(64));
        assert!(
            parse_handoff_request(
                &canonical_value(&wrong_request_pin).unwrap(),
                stage,
                LEGACY_REQUEST_SCHEMA
            )
            .is_err()
        );

        let mut wrong_manifest_pin: Value = serde_json::from_slice(&raw).unwrap();
        wrong_manifest_pin["phase_artifacts_sha256"] = json!("0".repeat(64));
        assert!(
            parse_handoff_request(
                &canonical_value(&wrong_manifest_pin).unwrap(),
                stage,
                LEGACY_REQUEST_SCHEMA
            )
            .is_err()
        );

        let mut wrong_scope: Value = serde_json::from_slice(&raw).unwrap();
        wrong_scope["scope"] = json!("selector-operation-permits");
        assert!(
            parse_handoff_request(
                &canonical_value(&wrong_scope).unwrap(),
                stage,
                LEGACY_REQUEST_SCHEMA
            )
            .is_err()
        );

        let mut duplicate = raw.strip_suffix(b"}").unwrap().to_vec();
        duplicate.extend_from_slice(b",\"scope\":\"answer-execution\"}");
        assert!(parse_handoff_request(&duplicate, stage, LEGACY_REQUEST_SCHEMA).is_err());

        let request_text = std::str::from_utf8(&raw).unwrap();
        let nested_duplicate = request_text.replace(
            "\"active_python_environment\":{\"schema\":\"coverage-active-python-environment/1\"}",
            "\"active_python_environment\":{\"schema\":\"coverage-active-python-environment/1\",\"schema\":\"shadowed\"}",
        );
        assert_ne!(nested_duplicate, request_text);
        assert!(
            parse_handoff_request(nested_duplicate.as_bytes(), stage, LEGACY_REQUEST_SCHEMA)
                .unwrap_err()
                .contains("duplicate key")
        );

        let mut extra: Value = serde_json::from_slice(&raw).unwrap();
        extra["unreviewed"] = json!(true);
        assert!(
            parse_handoff_request(
                &canonical_value(&extra).unwrap(),
                stage,
                LEGACY_REQUEST_SCHEMA
            )
            .is_err()
        );
        assert!(
            parse_handoff_request(
                &raw,
                "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee",
                LEGACY_REQUEST_SCHEMA
            )
            .is_err()
        );
    }
}

#[cfg(all(test, unix))]
mod coordinator_tests {
    use super::*;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    fn private_file(path: &Path, bytes: &[u8]) {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .unwrap();
        file.write_all(bytes).unwrap();
    }

    #[tokio::test]
    async fn registered_coordinator_runs_only_bound_requests_and_refuses_reuse() {
        let base = std::env::temp_dir().join(format!("ssx940-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&base).unwrap();
        let mut directories = BTreeMap::new();
        for name in ["lease_root", "answer_archive", "answer_results"] {
            let path = base.join(name);
            fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
            directories.insert(name.to_owned(), path);
        }
        let key_path = base.join("key");
        private_file(&key_path, b"synthetic-key");
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for index in 0..18 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut bytes = Vec::new();
                let header_end = loop {
                    bytes.push(stream.read_u8().await.unwrap());
                    if bytes.ends_with(b"\r\n\r\n") {
                        break bytes.len();
                    }
                    assert!(bytes.len() < 8192);
                };
                let header = std::str::from_utf8(&bytes).unwrap().to_lowercase();
                let length: usize = header
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length: "))
                    .unwrap()
                    .parse()
                    .unwrap();
                bytes.resize(header_end + length, 0);
                stream.read_exact(&mut bytes[header_end..]).await.unwrap();
                let content = if index < 2 {
                    json!({"ready":true})
                } else {
                    json!({"facets":[{"facet_id":"F01","conclusion":"Supported","claims":[]}]})
                };
                let response = serde_json::to_vec(
                    &json!({"choices":[{"message":{"content":content.to_string()}}],"usage":{"prompt_tokens":12}}),
                )
                .unwrap();
                stream
                    .write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            response.len()
                        )
                        .as_bytes(),
                    )
                    .await
                    .unwrap();
                stream.write_all(&response).await.unwrap();
            }
        });
        let stage = "11111111-2222-4333-8444-555555555555";
        let context = "Public evidence é 🦀";
        let captures = json!({"s1":{"state":"success","context":context,"context_sha256":sha256(context.as_bytes())}});
        let pair_input = canonical_value(&json!((1..=8).map(|i| json!({
            "task_index":i,"task_id":format!("R{i}"),"task_question":"Synthetic query é",
            "purpose":"fixture","critical_checks":[{"id":"F01","description":"check"}],
            "card_ids":["c1"],"source_id_by_card_id":{"c1":"s1"},"captures":captures,
            "expected_capture_inventory_sha256":sha256(&canonical_value(&captures).unwrap()),
            "orders":{"w0":["c1"],"candidate":["c1"]}
        })).collect::<Vec<_>>()))
        .unwrap();
        let material = super::super::answer_pairs::prepare_material(&pair_input, stage).unwrap();
        assert!(verify_rebuilt_material(&material, &pair_input, stage).is_ok());
        let ops = super::super::answer_pairs::compile_registered_material(&material).unwrap();
        let rows: Vec<_> = ops.iter().enumerate().map(|(index, op)| {
            let body = op["request_json"].as_str().unwrap();
            let id = op["operation_id"].as_str().unwrap();
            let (task, arm) = if index < 2 { (format!("neutral-{}",index+1), None) }
                else { let (task, arm) = id.strip_prefix("answer-").unwrap().rsplit_once('-').unwrap();
                    (task.to_owned(), Some(arm)) };
            json!({"slot":index+1,"operation_id":id,"kind":if index<2 {"readiness"} else {"answer"},
                "task_id":task,"arm":arm,"request_body_sha256":sha256(body.as_bytes()),"request_bytes":body.len()})
        }).collect();
        let manifest = serde_json::to_vec(
            &json!({"endpoint_security_mode":"trusted-private-http","operations":rows}),
        )
        .unwrap();
        let (_, _, operations) = validate_bound_answer_request_manifest(
            &manifest,
            &material,
            stage,
            "trusted-private-http",
        )
        .unwrap();
        let ids: Vec<_> = ops.iter().map(|op| op["operation_id"].clone()).collect();
        let endpoint = format!("http://{address}");
        let destination_pin = sha256(
            &serde_json::to_vec(&json!({"address":"127.0.0.1","port":address.port()})).unwrap(),
        );
        let endpoint_pin = sha256(
            &serde_json::to_vec(
                &json!({"endpoint":endpoint,"security_mode":"trusted-private-http",
            "resolved_destination_sha256":destination_pin}),
            )
            .unwrap(),
        );
        let permit = serde_json::to_vec(&json!({"schema":"coverage-operator-authority-receipt/1","scope":"answer-execution",
            "decision":"allow","bindings":{"stage_uuid":stage,"source_revision":"a".repeat(40),
            "protocol_sha256":"b".repeat(64),"cohorts_sha256":"c".repeat(64),
            "operation_manifest_sha256":sha256(&manifest),"endpoint_sha256":endpoint_pin,
            "resolved_destination_sha256":destination_pin,"endpoint_security_mode":"trusted-private-http","operation_ids":ids},
            "evidence":{"max_calls":18,"request_bytes_maximum":384000,"response_bytes_maximum":2000000}})).unwrap();
        let now = OffsetDateTime::now_utc();
        let mono = nix::time::clock_gettime(nix::time::ClockId::CLOCK_MONOTONIC).unwrap();
        let sec = mono.tv_sec() as f64 + mono.tv_nsec() as f64 / 1e9;
        let clock = json!({"stage_started_monotonic":sec,"stage_deadline_monotonic":sec+28800.0,
            "stage_started_utc":now.format(&Rfc3339).unwrap(),
            "stage_deadline_utc":(now+time::Duration::seconds(28800)).format(&Rfc3339).unwrap()});
        let handoff = || VerifiedAnswerHandoff {
            bindings: serde_json::from_value(
                serde_json::from_slice::<Value>(&permit).unwrap()["bindings"].clone(),
            )
            .unwrap(),
            config_sha256: "d".repeat(64),
            request_sha256: "e".repeat(64),
            artifact_manifest_sha256: "f".repeat(64),
            native_request_sha256: None,
            permit_sha256: sha256(&permit),
            stage_deadline_utc: String::new(),
            operations: operations.clone(),
            material: material.clone(),
            manifest: manifest.clone(),
            permit: permit.clone(),
            clock: clock.clone(),
            endpoint: endpoint.clone(),
            directories: directories.clone(),
            key_path: key_path.clone(),
        };
        let mut tampered = manifest.clone();
        tampered[0] = b' ';
        assert!(
            validate_bound_answer_request_manifest(
                &tampered,
                &material,
                stage,
                "trusted-private-http"
            )
            .is_err()
        );
        let mut changed: Value = serde_json::from_slice(&material).unwrap();
        let task = &mut changed["tasks"][0];
        let catalog = STANDARD
            .decode(task["catalog_base64"].as_str().unwrap())
            .unwrap();
        let mut catalog: Value = serde_json::from_slice(&catalog).unwrap();
        catalog["D1E0001"]["text"] = json!("changed");
        let catalog = canonical_value(&catalog).unwrap();
        task["catalog_base64"] = json!(STANDARD.encode(&catalog));
        task["catalog_sha256"] = json!(sha256(&catalog));
        assert!(
            verify_rebuilt_material(&canonical_value(&changed).unwrap(), &pair_input, stage)
                .is_err()
        );
        let mut changed: Value = serde_json::from_slice(&material).unwrap();
        changed["tasks"][0]["answers"][0]["delivered_source_ids"] = json!(["changed"]);
        assert!(
            verify_rebuilt_material(&canonical_value(&changed).unwrap(), &pair_input, stage)
                .is_err()
        );
        let mut expired = handoff();
        expired.clock["stage_deadline_monotonic"] = json!(sec - 1.0);
        assert!(
            super::super::answer_coordinator::execute(expired)
                .await
                .is_err()
        );
        assert!(
            fs::read_dir(&directories["lease_root"])
                .unwrap()
                .next()
                .is_none()
        );

        let mut incomplete = handoff();
        incomplete.operations.pop();
        assert!(
            super::super::answer_coordinator::execute(incomplete)
                .await
                .is_err()
        );
        assert!(
            fs::read_dir(&directories["lease_root"])
                .unwrap()
                .next()
                .is_none()
        );

        // A pre-existing operation lease must produce terminal evidence without dispatch.
        let mut blocked = handoff();
        blocked.bindings.stage_uuid = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee".into();
        let lease_name = sha256(
            &serde_json::to_vec(&json!([
                "answer-execution",
                blocked.bindings.stage_uuid,
                "readiness-1"
            ]))
            .unwrap(),
        );
        private_file(
            &directories["lease_root"].join(format!("{lease_name}.lease.json")),
            b"occupied",
        );
        let stopped = super::super::answer_coordinator::execute(blocked)
            .await
            .unwrap();
        assert_eq!(stopped["status"], "terminal-incomplete");
        assert_eq!(stopped["owned_http_calls"], 0);
        let terminal: Value = serde_json::from_slice(
            &fs::read(
                directories["answer_results"]
                    .join("aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee.answer-terminal-inventory.json"),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(terminal["operations"][0]["status"], "lease-failed");
        assert_eq!(
            terminal["operations"][1]["status"],
            "not-invoked-after-terminal-stop"
        );

        let result = super::super::answer_coordinator::execute(handoff())
            .await
            .unwrap();
        assert_eq!(
            result["status"],
            "complete-structurally-valid-not-semantically-graded"
        );
        assert_eq!(result["owned_http_calls"], 18);
        let terminal_path =
            directories["answer_results"].join(format!("{stage}.answer-terminal-inventory.json"));
        let terminal: Value = serde_json::from_slice(&fs::read(terminal_path).unwrap()).unwrap();
        let controls = &terminal["execution_control_attestation"];
        let body: Value = serde_json::from_str(ops[2]["request_json"].as_str().unwrap()).unwrap();
        assert_eq!(controls["output_tokens_limit_applied"], body["max_tokens"]);
        assert_eq!(
            controls["request_bytes_limit_applied"],
            json!(super::super::answer_wire::MAX_REQUEST)
        );
        assert_eq!(
            controls["response_bytes_limit_applied"],
            json!(super::super::answer_wire::MAX_RESPONSE)
        );
        assert_eq!(
            controls["timeout_seconds_limit_configured"],
            json!(
                std::time::Duration::from_millis(super::super::answer_wire::MAX_MILLISECONDS)
                    .as_secs_f64()
            )
        );
        assert!(
            ops.iter()
                .all(|op| op["request_json"].as_str().unwrap().len()
                    <= super::super::answer_wire::MAX_REQUEST)
        );
        server.await.unwrap();
        // Optional cross-language qualification uses this actual coordinator output.
        // The probe independently hashes source files and the running test executable.
        if let Some(python) = std::env::var_os("SLOPSEARX_TEST_PYTHON_ANSWER_CONSUMER") {
            let terminal_path = directories["answer_results"]
                .join(format!("{stage}.answer-terminal-inventory.json"));
            let terminal: Value =
                serde_json::from_slice(&fs::read(&terminal_path).unwrap()).unwrap();
            let material_value: Value = serde_json::from_slice(&material).unwrap();
            let replay_bindings = handoff().bindings;
            let replays: Vec<_> = ops
                .iter()
                .zip(terminal["operations"].as_array().unwrap())
                .enumerate()
                .map(|(index, (op, row))| {
                    let id = op["operation_id"].as_str().unwrap();
                    let request_pin = sha256(op["request_json"].as_str().unwrap().as_bytes());
                    let archive_pin = row["archive_receipt_sha256"].as_str().unwrap();
                    let task = if index < 2 {
                        None
                    } else {
                        material_value["tasks"].get((index - 2) / 2)
                    };
                    let arm = task.and_then(|t| t["answers"].get((index - 2) % 2));
                    let observations = super::super::answer_replay::replay_registered(
                        &directories["answer_archive"],
                        archive_pin,
                        &replay_bindings,
                        id,
                        &request_pin,
                        task,
                        arm,
                    )
                    .unwrap();
                    json!({"operation_id":id,"request_sha256":request_pin,
                        "archive_sha256":archive_pin,"response_sha256":row["response_sha256"],
                        "response_bytes":row["response_bytes"],"observations":observations})
                })
                .collect();
            let fixture = json!({"material":material_value,"operations":ops,"replays":replays,
                "terminal_path":terminal_path,"archive_root":directories["answer_archive"],
                "executable":std::env::current_exe().unwrap()});
            let fixture_path = base.join("consumer-probe.json");
            private_file(&fixture_path, &serde_json::to_vec(&fixture).unwrap());
            let status = std::process::Command::new(python)
                .arg("-c")
                .arg("import sys; from tests.test_coverage_stage_runtime import native_answer_consumer_probe; native_answer_consumer_probe(sys.argv[1])")
                .arg(&fixture_path)
                .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
                .status()
                .unwrap();
            assert!(status.success(), "native answer consumer probe failed");
        }
        // A conflicting archive slot terminates the current operation and the suffix.
        let mut archive_conflict = handoff();
        archive_conflict.bindings.stage_uuid = "bbbbbbbb-cccc-4ddd-8eee-ffffffffffff".into();
        let mut permit_value: Value = serde_json::from_slice(&archive_conflict.permit).unwrap();
        permit_value["bindings"]["stage_uuid"] = json!(archive_conflict.bindings.stage_uuid);
        archive_conflict.permit = serde_json::to_vec(&permit_value).unwrap();
        archive_conflict.permit_sha256 = sha256(&archive_conflict.permit);
        let conflict = directories["answer_archive"].join(&archive_conflict.bindings.stage_uuid);
        fs::DirBuilder::new().mode(0o700).create(&conflict).unwrap();
        fs::DirBuilder::new()
            .mode(0o700)
            .create(conflict.join("readiness-1"))
            .unwrap();
        let stopped = super::super::answer_coordinator::execute(archive_conflict)
            .await
            .unwrap();
        assert_eq!(stopped["status"], "terminal-incomplete");
        let terminal: Value = serde_json::from_slice(
            &fs::read(
                directories["answer_results"]
                    .join("bbbbbbbb-cccc-4ddd-8eee-ffffffffffff.answer-terminal-inventory.json"),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(terminal["operations"][0]["status"], "archive-failed");
        assert_eq!(
            terminal["operations"][1]["status"],
            "not-invoked-after-terminal-stop"
        );
        assert!(
            super::super::answer_coordinator::execute(handoff())
                .await
                .is_err()
        );
        fs::remove_dir_all(base).unwrap();
    }
}
