//! Read-only native producer for explicitly untrusted guarded-driver facts.

use super::coverage_guarded_driver::{UntrustedStageFacts, UntrustedStageFactsInput};
use super::{operator_checkout, operator_inputs};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    path::Path,
};

const INSPECTION_SCOPE: &str = "registered-config-checkout-stage-plans-and-receipt-binding-only";
const FACTS_SCHEMA: &str = "coverage-guarded-driver-untrusted-stage-facts/1";
pub(super) const MAX_ACQUISITION_CALLS: u64 = 53;
pub(super) const MAX_CAPTURE_CALLS: u64 = 640;

fn strings(value: &Value, error: &'static str) -> Result<Vec<String>, String> {
    value
        .as_array()
        .ok_or(error)?
        .iter()
        .map(|row| {
            row.as_str()
                .map(str::to_string)
                .ok_or_else(|| error.to_string())
        })
        .collect()
}

fn operation_ids(value: &Value) -> Result<Vec<String>, String> {
    strings(value, "operator-registration-operation-inventory-mismatch")
}

fn navigation_skips(value: &Value) -> Result<Vec<Option<String>>, String> {
    value
        .as_array()
        .filter(|rows| rows.len() == 5)
        .ok_or("operator-registration-operation-inventory-mismatch")?
        .iter()
        .map(|row| match row {
            Value::Null => Ok(None),
            Value::String(reason) => Ok(Some(reason.clone())),
            _ => Err("operator-registration-operation-inventory-mismatch".into()),
        })
        .collect()
}

fn registered_pins(registration: &Value) -> Result<BTreeMap<String, String>, String> {
    registration["pins"]
        .as_object()
        .ok_or_else(|| "operator-registration-binding-invalid".to_string())?
        .iter()
        .map(|(name, pin)| {
            pin.as_str()
                .map(|pin| (name.clone(), pin.to_string()))
                .ok_or_else(|| "operator-registration-binding-invalid".to_string())
        })
        .collect()
}

fn sum_acquisition_calls(
    raw: &[u8],
    expected_stage_uuid: &str,
    expected_task_ids: &[String],
) -> Result<u64, String> {
    let plan: Value =
        serde_json::from_slice(raw).map_err(|_| "operator-acquisition-plan-invalid")?;
    if plan["schema"] != "coverage-study-acquisition-plan/1"
        || plan["stage_uuid"].as_str() != Some(expected_stage_uuid)
    {
        return Err("operator-acquisition-plan-invalid".into());
    }
    let tasks = plan["tasks"]
        .as_array()
        .filter(|tasks| tasks.len() == expected_task_ids.len())
        .ok_or("operator-acquisition-plan-invalid")?;
    let mut total = 0u64;
    let mut ids = Vec::with_capacity(tasks.len());
    let mut unique_ids = BTreeSet::new();
    for task in tasks {
        let id = task["task_id"]
            .as_str()
            .ok_or("operator-acquisition-plan-invalid")?;
        if !unique_ids.insert(id) {
            return Err("operator-acquisition-plan-invalid".into());
        }
        ids.push(id);
        let calls = task["engine_calls"]
            .as_object()
            .ok_or("operator-acquisition-plan-invalid")?;
        for count in calls.values() {
            total = total
                .checked_add(count.as_u64().ok_or("operator-acquisition-plan-invalid")?)
                .ok_or("operator-acquisition-plan-invalid")?;
        }
    }
    if ids
        != expected_task_ids
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
        || total > MAX_ACQUISITION_CALLS
    {
        return Err("operator-acquisition-plan-stage-limit-exceeded".into());
    }
    Ok(total)
}

fn capture_plan(
    artifacts: &BTreeMap<String, Vec<u8>>,
    expected_stage_uuid: &str,
    expected_task_ids: &[String],
) -> Result<(u64, u64), String> {
    let raw = artifacts
        .get("capture_plan")
        .ok_or("operator-capture-plan-unavailable")?;
    let plan: Value =
        serde_json::from_slice(raw).map_err(|_| "operator-capture-plan-json-invalid")?;
    if plan["schema"] != "coverage-study-capture-plan/1"
        || plan["stage_uuid"].as_str() != Some(expected_stage_uuid)
    {
        return Err("operator-capture-plan-schema-invalid".into());
    }
    let health_calls = plan["health_calls"]
        .as_u64()
        .ok_or("operator-capture-plan-health-calls-invalid")?;
    let tasks = plan["tasks"]
        .as_array()
        .filter(|tasks| tasks.len() == expected_task_ids.len())
        .ok_or("operator-capture-plan-task-inventory-mismatch")?;
    let mut total = 0u64;
    let mut observed = Vec::with_capacity(tasks.len());
    for task in tasks {
        observed.push(
            task["task_id"]
                .as_str()
                .ok_or("operator-capture-plan-task-inventory-mismatch")?,
        );
        total = total
            .checked_add(
                task["scraper_calls"]
                    .as_u64()
                    .ok_or("operator-capture-plan-call-count-invalid")?,
            )
            .ok_or("operator-capture-plan-call-count-invalid")?;
    }
    if observed
        != expected_task_ids
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
        || health_calls != 1
        || total > MAX_CAPTURE_CALLS
    {
        return Err("operator-capture-plan-task-inventory-mismatch".into());
    }
    Ok((total, health_calls))
}

fn selector_input_map(protocol_bytes: &[u8]) -> Result<(bool, Option<String>), String> {
    super::capture_schedule::validate_unique_json_keys(protocol_bytes)
        .map_err(|_| "operator-protocol-json-invalid")?;
    let protocol: Value =
        serde_json::from_slice(protocol_bytes).map_err(|_| "operator-protocol-json-invalid")?;
    let Some(schema) = protocol.get("selector_input_map_schema") else {
        return Ok((false, None));
    };
    let schema = schema
        .as_str()
        .ok_or("selector-input-map-schema-unsupported")?;
    if !matches!(
        schema,
        "coverage-selector-input-map/2-draft" | "coverage-selector-input-map/2-registered"
    ) {
        return Err("selector-input-map-schema-unsupported".into());
    }
    if schema.ends_with("/2-registered")
        && protocol
            .get("selector_input_map_status")
            .and_then(Value::as_str)
            != Some("registered")
    {
        return Err("selector-input-map-registration-status-required".into());
    }
    Ok((true, Some(schema.to_string())))
}

/// Run the native input, checkout, and confirmation-receipt binding checks,
/// then derive a summary directly from the verified registration and plans.
/// The resulting value is intentionally labeled untrusted and carries no
/// authority; full Python static preflight and O08 receipt authenticity remain
/// outside this producer.
pub(super) fn inspect(
    config_path: &Path,
    config_sha256: &str,
    checkout_path: &Path,
) -> Result<UntrustedStageFacts, String> {
    let verified = operator_inputs::verify(config_path, config_sha256)?;
    // The guarded facts schema describes live/frozen plans with a health call.
    // Saved development reuses historical captures and makes no current health call.
    if verified.pool_mode == operator_inputs::PoolInputMode::SavedDevelopment {
        return Err("guarded driver inspection does not support saved development".into());
    }
    let checkout = operator_checkout::verify_checkout_sources_with_pins(
        checkout_path,
        &verified.checkout.source_revision,
        &verified.checkout.paths,
        &verified.checkout.material_bytes,
        verified.checkout.frozen_pool_mode,
        verified.checkout.source_pins.as_ref(),
    )
    .map_err(str::to_string)?;
    if checkout.source_revision != verified.checkout.source_revision {
        return Err("operator-checkout-revision-mismatch".into());
    }
    operator_checkout::inspect_private_directories(&verified.checkout.directories)
        .map_err(str::to_string)?;
    let receipt = operator_inputs::verify_development_receipt(&verified)?;

    let config = verified
        .config
        .as_object()
        .ok_or("operator-config-schema-invalid")?;
    let stage_uuid = config["stage_uuid"]
        .as_str()
        .ok_or("operator-config-stage-identity-invalid")?;
    let stage_kind = config["stage_kind"]
        .as_str()
        .ok_or("operator-stage-identity-invalid")?;
    let source_revision = config["source_revision"]
        .as_str()
        .ok_or("operator-config-source-revision-invalid")?;
    let registration_bytes = verified
        .artifacts
        .get("initial_registration")
        .ok_or("operator-registration-document-unavailable")?;
    super::capture_schedule::validate_unique_json_keys(registration_bytes)
        .map_err(|_| "operator-registration-json-invalid")?;
    let registration: Value = serde_json::from_slice(registration_bytes)
        .map_err(|_| "operator-registration-json-invalid")?;
    let task_ids = strings(
        &registration["task_ids"],
        "operator-registration-task-inventory-mismatch",
    )?;
    if task_ids.len() != 13 {
        return Err("operator-registration-task-inventory-mismatch".into());
    }
    let skips = navigation_skips(&registration["navigation_skip_reasons"])?;
    let operation_ids = operation_ids(&registration["operation_ids"])?;
    let expected_operations = super::selector_stage::expected_registered_operation_ids(8, &skips)
        .map_err(|_| "operator-registration-operation-inventory-mismatch")?;
    if operation_ids != expected_operations {
        return Err("operator-registration-operation-inventory-mismatch".into());
    }
    let acquisition_calls =
        sum_acquisition_calls(&verified.acquisition_plan, stage_uuid, &task_ids)?;
    let (scraper_calls, health_calls) = capture_plan(&verified.artifacts, stage_uuid, &task_ids)?;
    let protocol = verified
        .artifacts
        .get("protocol")
        .ok_or("operator-protocol-document-unavailable")?;
    let (selector_input_map_required, selector_input_map_schema) = selector_input_map(protocol)?;
    let pins = registered_pins(&registration)?;
    let development_receipt_binding_status = match (stage_kind, receipt["status"].as_str()) {
        ("development", Some("not-required")) => "not-required".to_string(),
        ("confirmation", Some("verified")) => {
            "digest-schema-and-config-bindings-match-not-issuer-authenticated".to_string()
        }
        _ => return Err("operator-config-development-stage-not-passed".into()),
    };
    let input = UntrustedStageFactsInput {
        schema: FACTS_SCHEMA.into(),
        inspection_scope: INSPECTION_SCOPE.into(),
        config_sha256: verified.config_sha256,
        checkout_source_sha256: checkout.source_sha256,
        development_receipt_binding_status,
        development_receipt_sha256: receipt["receipt_sha256"].as_str().map(str::to_string),
        development_stage_uuid: receipt["development_stage_uuid"]
            .as_str()
            .map(str::to_string),
        development_result_sha256: receipt["result_sha256"].as_str().map(str::to_string),
        stage_uuid: stage_uuid.into(),
        stage_kind: stage_kind.into(),
        source_revision: source_revision.into(),
        registration_sha256: verified
            .artifact_sha256
            .get("initial_registration")
            .ok_or("operator-registration-document-unavailable")?
            .clone(),
        pins,
        navigation_skip_reasons: skips,
        operation_ids,
        acquisition_calls,
        scraper_calls,
        health_calls,
        selector_input_map_required,
        selector_input_map_schema,
    };
    UntrustedStageFacts::from_untrusted_inspection(input)
}

pub(super) fn cli(args: &[OsString]) -> Result<(), String> {
    let mut config_path = None;
    let mut config_sha256 = None;
    let mut checkout_path = None;
    let mut iter = args.iter();
    while let Some(flag) = iter.next() {
        let value = iter.next().ok_or_else(usage)?;
        match flag.to_str() {
            Some("--config") if config_path.is_none() => config_path = Some(value),
            Some("--config-sha256") if config_sha256.is_none() => {
                config_sha256 = Some(value.to_str().ok_or("operator-config-pin-invalid")?)
            }
            Some("--checkout") if checkout_path.is_none() => checkout_path = Some(value),
            _ => return Err(usage()),
        }
    }
    let facts = inspect(
        Path::new(config_path.ok_or_else(usage)?),
        config_sha256.ok_or_else(usage)?,
        Path::new(checkout_path.ok_or_else(usage)?),
    )?;
    serde_json::to_writer(std::io::stdout().lock(), &facts)
        .map_err(|_| "guarded driver inspection output failed")?;
    use std::io::Write;
    std::io::stdout()
        .lock()
        .write_all(b"\n")
        .map_err(|_| "guarded driver inspection output failed".into())
}

fn usage() -> String {
    "usage: ssx-coverage-replay guarded-driver inspect --config PATH --config-sha256 SHA256 --checkout PATH".into()
}
