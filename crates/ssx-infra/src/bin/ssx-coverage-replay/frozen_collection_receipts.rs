//! Compose the operator's terminal frozen-collection documents from retained artifacts.

use super::{
    acquisition::{STAGE_CAP, valid_uuid},
    frozen_request_ledger::{canonical_body, index_in_directory as ledger_index, read},
    saved_package::{DIRECTORY_FLAGS, directory_stat},
    transport::{digest, is_digest},
};
use jiff::Timestamp;
use nix::{dir::Dir, sys::stat::Mode};
use serde::Serialize;
use ssx_json::{JsonProfile, MAX_JSON_BYTES, Map, Value, canonical_json, from_slice};
use std::{io::Write, path::Path};

const MODE: &str = "frozen-pool/1";
const SOURCE_FIELDS: &[&str] = &[
    "stage_uuid",
    "source_revision",
    "source_closure_sha256",
    "protocol_sha256",
    "cohorts_sha256",
    "acquisition_plan_sha256",
];
const CANDIDATE_FIELDS: &[&str] = &["candidate_identity_sha256", "candidate_endpoint_sha256"];
const CLOCK_FIELDS: &[&str] = &[
    "stage_deadline_monotonic",
    "collection_started_monotonic",
    "collection_completed_monotonic",
    "collection_started_utc",
    "collection_completed_utc",
];

struct Artifact {
    bytes: Vec<u8>,
    value: Value,
    pin: String,
}

impl Artifact {
    fn read(dir: &Dir, name: &str) -> Result<Self, String> {
        let bytes =
            read(dir, name, MAX_JSON_BYTES as u64).map_err(|error| format!("{name}: {error}"))?;
        canonical_body(&bytes).map_err(|error| format!("{name}: {error}"))?;
        let value = from_slice(&bytes).map_err(|error| format!("{name}: {error}"))?;
        let pin = digest(&bytes);
        Ok(Self { bytes, value, pin })
    }
}

fn matches_fields(actual: &Value, expected: &Value, keys: &[&str]) -> bool {
    keys.iter().all(|key| {
        expected
            .get(key)
            .is_some_and(|value| actual.get(key) == Some(value))
    })
}

fn copy_fields(destination: &mut Map<String, Value>, source: &Value, keys: &[&str]) {
    for &key in keys {
        destination.insert(key.into(), source[key].clone());
    }
}

fn valid_clock(summary: &Value) -> bool {
    let utc = |key: &str| {
        summary[key]
            .as_str()
            .filter(|text| text.ends_with('Z'))?
            .parse::<Timestamp>()
            .ok()
    };
    let (
        Some(start),
        Some(end),
        Some(deadline),
        Some(utc_start),
        Some(utc_end),
        Some(utc_deadline),
    ) = (
        summary["collection_started_monotonic"].as_f64(),
        summary["collection_completed_monotonic"].as_f64(),
        summary["stage_deadline_monotonic"].as_f64(),
        utc("collection_started_utc"),
        utc("collection_completed_utc"),
        utc("stage_deadline_utc"),
    )
    else {
        return false;
    };
    let utc_remaining =
        (utc_deadline.as_microsecond() - utc_end.as_microsecond()) as f64 / 1_000_000.0;
    let utc_elapsed = (utc_end.as_microsecond() - utc_start.as_microsecond()) as f64 / 1_000_000.0;
    0.0 <= start
        && start <= end
        && end < deadline
        && utc_start <= utc_end
        && utc_end < utc_deadline
        && (utc_elapsed - (end - start)).abs() <= 2.0
        && (utc_remaining - (deadline - end)).abs() <= 2.0
}

fn operation_rows<'a>(document: &'a Value, key: &str) -> Result<&'a [Value], String> {
    document[key]
        .as_array()
        .filter(|rows| rows.len() == 13)
        .map(Vec::as_slice)
        .ok_or_else(|| format!("invalid frozen collection operation inventory: {key}"))
}

fn ordered_operations(
    manifest: &Value,
    pool: &Value,
    availability: &Value,
    summary: &Value,
    control: &Value,
) -> Result<(), String> {
    let research = manifest["research_cases"]
        .as_array()
        .filter(|rows| rows.len() == 8)
        .ok_or("invalid frozen collection research inventory")?;
    let navigation = manifest["navigation_targets"]
        .as_array()
        .filter(|rows| rows.len() == 5)
        .ok_or("invalid frozen collection navigation inventory")?;
    let ids = research
        .iter()
        .map(|row| &row["task_id"])
        .chain(navigation.iter().map(|row| &row["target_id"]));
    let pools = operation_rows(pool, "operations")?;
    let outcomes = operation_rows(availability, "operations")?;
    let statuses = operation_rows(summary, "operation_statuses")?;
    let eligibility = operation_rows(summary, "pool_eligibility")?;
    let invocations = operation_rows(control, "operation_invocations")?;
    let mut expected_fatal = Vec::new();
    for (n, id) in ids.enumerate() {
        let status = &statuses[n]["status"];
        let pool_status = &pools[n]["pool_status"];
        if id.as_str().is_none_or(str::is_empty)
            || [pools, outcomes, statuses, eligibility, invocations]
                .into_iter()
                .any(|rows| rows[n].get("operation_id") != Some(id))
            || pools[n].get("acquisition_status") != Some(status)
            || eligibility[n].get("pool_status") != Some(pool_status)
            || !matches!(pool_status.as_str(), Some("complete" | "inconclusive"))
            || !matches!(
                status.as_str(),
                Some("complete" | "inconclusive" | "not_invoked_after_fatal_failure")
            )
            || !statuses[n]["failure_reasons"]
                .as_array()
                .is_some_and(|reasons| reasons.iter().all(|reason| reason.as_str().is_some()))
            || (summary["status"].as_str() == Some("complete")
                && pool_status.as_str() != Some("complete"))
        {
            return Err("frozen collection operation binding mismatch".into());
        }
        if status.as_str() == Some("not_invoked_after_fatal_failure") {
            expected_fatal.push(id.clone());
        }
    }
    if summary["fatal_uninvoked_slots"].as_array() != Some(&expected_fatal)
        || (summary["status"].as_str() == Some("complete") && !expected_fatal.is_empty())
    {
        return Err("frozen collection fatal inventory mismatch".into());
    }
    Ok(())
}

fn document(fields: Map<String, Value>) -> Result<String, String> {
    let bytes = canonical_json(&Value::Object(fields), JsonProfile::Utf8Compact)
        .map_err(|error| error.to_string())?;
    let mut text = String::from_utf8(bytes).map_err(|error| error.to_string())?;
    text.push('\n');
    Ok(text)
}

#[derive(Serialize)]
struct Receipts {
    collector_receipt: String,
    frozen_pool_evidence: String,
}

fn compose(root: &Path, manifest_pin: &str, admission_pin: &str) -> Result<Receipts, String> {
    let mut dir =
        Dir::open(root, DIRECTORY_FLAGS, Mode::empty()).map_err(|error| error.to_string())?;
    directory_stat(&dir)?;
    let manifest = Artifact::read(&dir, "acquisition-manifest.json")?;
    let admission = Artifact::read(&dir, "admission.json")?;
    let pool = Artifact::read(&dir, "frozen-pool-index.json")?;
    let availability = Artifact::read(&dir, "engine-availability.json")?;
    let control = Artifact::read(&dir, "transport-control.json")?;
    let ledger = Artifact::read(&dir, "request-ledger-index.json")?;
    let summary = Artifact::read(&dir, "collection-summary.json")?;
    if !is_digest(manifest_pin)
        || manifest.pin != manifest_pin
        || !is_digest(admission_pin)
        || admission.pin != admission_pin
    {
        return Err("frozen collection manifest or admission pin mismatch".into());
    }

    let stage_uuid = manifest.value["stage_uuid"]
        .as_str()
        .filter(|id| valid_uuid(id))
        .ok_or("invalid frozen collection stage UUID")?;
    let stage = manifest.value["stage"]
        .as_str()
        .filter(|kind| !kind.is_empty())
        .ok_or("invalid frozen collection stage kind")?;
    let status = summary.value["status"]
        .as_str()
        .filter(|s| matches!(*s, "complete" | "inconclusive"))
        .ok_or("invalid frozen collection terminal status")?;
    for (artifact, schema) in [
        (&admission, "coverage-frozen-collection-admission/1"),
        (&pool, "coverage-frozen-pool-index/1"),
        (&availability, "coverage-engine-availability/1"),
        (&control, "coverage-acquisition-execution-controls/1"),
        (&ledger, "coverage-frozen-request-ledger-index/1"),
        (&summary, "coverage-frozen-collection-summary/1"),
    ] {
        if artifact.value["schema"].as_str() != Some(schema)
            || artifact.value["stage_uuid"].as_str() != Some(stage_uuid)
        {
            return Err(format!(
                "frozen collection component binding mismatch: {schema}"
            ));
        }
    }
    if ![&admission, &pool, &control]
        .into_iter()
        .all(|item| matches_fields(&item.value, &manifest.value, SOURCE_FIELDS))
        || !matches_fields(&pool.value, &admission.value, CANDIDATE_FIELDS)
        || !CANDIDATE_FIELDS
            .iter()
            .all(|&key| admission.value[key].as_str().is_some_and(is_digest))
        || ![
            "input_manifest_sha256",
            "source_closure_sha256",
            "protocol_sha256",
            "cohorts_sha256",
            "acquisition_plan_sha256",
        ]
        .into_iter()
        .all(|key| manifest.value[key].as_str().is_some_and(is_digest))
        || !matches_fields(
            &admission.value,
            &manifest.value,
            &["input_manifest_sha256", "stage"],
        )
        || !matches_fields(&control.value, &manifest.value, &["input_manifest_sha256"])
        || admission.value["pool_input_mode"].as_str() != Some(MODE)
        || summary.value["pool_input_mode"].as_str() != Some(MODE)
        || [&admission, &control, &summary]
            .into_iter()
            .any(|item| item.value["stage_manifest_sha256"].as_str() != Some(manifest_pin))
        || pool.value["pool_manifest_sha256"].as_str() != Some(manifest_pin)
        || pool.value["availability_sha256"].as_str() != Some(&availability.pin)
        || pool.value["stage"].as_str() != Some(stage)
        || pool.value["stage_kind"].as_str() != Some(stage)
        || pool.value["status"].as_str() != Some(status)
        || summary.value["quality_credit"].as_bool() != Some(false)
        || !valid_clock(&summary.value)
    {
        return Err("frozen collection terminal documents are inconsistent".into());
    }
    let attempts = ledger.value["entries"]
        .as_array()
        .ok_or("invalid frozen request ledger")?
        .len();
    let dispatches = control.value["physical_dispatch_offsets_us"]
        .as_array()
        .ok_or("invalid frozen collection physical dispatch inventory")?
        .len();
    if dispatches > STAGE_CAP
        || dispatches > attempts
        || summary.value["physical_request_count"].as_u64() != Some(dispatches as u64)
        || summary.value["transfer_bytes"].as_u64().is_none()
        || ledger_index(&mut dir, manifest_pin, attempts)? != ledger.bytes
    {
        return Err("frozen collection request evidence mismatch".into());
    }
    ordered_operations(
        &manifest.value,
        &pool.value,
        &availability.value,
        &summary.value,
        &control.value,
    )?;

    let mut evidence = Map::new();
    copy_fields(&mut evidence, &manifest.value, SOURCE_FIELDS);
    copy_fields(&mut evidence, &admission.value, CANDIDATE_FIELDS);
    copy_fields(&mut evidence, &summary.value, CLOCK_FIELDS);
    for (key, value) in [
        ("stage_kind", stage),
        ("pool_manifest_sha256", manifest_pin),
        ("pool_snapshot_index_sha256", &pool.pin),
        ("availability_sha256", &availability.pin),
    ] {
        evidence.insert(key.into(), value.into());
    }
    let mut receipt = evidence.clone();
    for (key, value) in [
        ("schema", "coverage-frozen-pool-collection-receipt/1"),
        ("scope", "registered-frozen-pool-collection"),
        ("status", status),
        ("admission_sha256", admission_pin),
        ("transport_control_sha256", &control.pin),
        ("request_ledger_index_sha256", &ledger.pin),
        ("collection_summary_sha256", &summary.pin),
    ] {
        receipt.insert(key.into(), value.into());
    }
    let collector_receipt = document(receipt)?;
    evidence.insert("schema".into(), "coverage-frozen-pool-evidence/1".into());
    evidence.insert(
        "collector_receipt_sha256".into(),
        digest(collector_receipt.as_bytes()).into(),
    );
    evidence.insert("quality_credit".into(), false.into());
    let frozen_pool_evidence = document(evidence)?;
    Ok(Receipts {
        collector_receipt,
        frozen_pool_evidence,
    })
}

pub(super) fn cli(root: &Path, manifest_pin: &str, admission_pin: &str) -> Result<(), String> {
    let receipts = compose(root, manifest_pin, admission_pin)?;
    let mut stdout = std::io::stdout().lock();
    serde_json::to_writer(&mut stdout, &receipts).map_err(|error| error.to_string())?;
    stdout.write_all(b"\n").map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frozen_terminal_clock_preserves_python_fractional_spelling() {
        let raw = br#"{"collection_completed_monotonic":84.00001200000001,"collection_completed_utc":"2026-12-11T00:01:24.000012Z","collection_started_monotonic":0.0,"collection_started_utc":"2026-12-11T00:00:00Z","stage_deadline_monotonic":28800.0,"stage_deadline_utc":"2026-12-11T08:00:00Z"}"#;
        let mut summary: Value = from_slice(raw).unwrap();
        assert!(valid_clock(&summary));
        let mut fields = Map::new();
        copy_fields(&mut fields, &summary, CLOCK_FIELDS);
        let projected = document(fields).unwrap();
        assert!(projected.contains("\"collection_completed_monotonic\":84.00001200000001"));
        assert!(projected.contains("\"collection_started_monotonic\":0.0"));
        summary["collection_completed_utc"] = "2026-12-11T00:09:24.000012Z".into();
        assert!(!valid_clock(&summary));
        summary = from_slice(raw).unwrap();
        summary["stage_deadline_utc"] = "2026-12-11T09:00:00Z".into();
        assert!(!valid_clock(&summary));
    }
}
