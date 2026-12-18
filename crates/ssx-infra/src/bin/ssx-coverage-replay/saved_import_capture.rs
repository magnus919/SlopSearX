//! Recheck saved source provenance and every attempted operation archive.
use super::{
    Archive, Inputs, Value, canonical_line, digest, fs, is_digest, json, matches_fields,
    strict_json,
};
use crate::capture_schedule::{MAX_CONTEXT_CHARS, MAX_RESPONSE_BYTES, eligible_source_key};
use std::collections::{BTreeMap, BTreeSet};

const SOURCE_FIELDS: &[&str] = &[
    "task_id",
    "source_id",
    "result_index",
    "url",
    "title",
    "engine",
];

pub(super) struct Verified {
    pub(super) status: String,
    pub(super) rows: Vec<Value>,
    pub(super) contexts: BTreeMap<String, Vec<u8>>,
    pub(super) failed: usize,
    pub(super) attempts: usize,
}

fn verify_slot(
    archive: &Archive<'_>,
    origin: &super::Origin,
    operation: &str,
    request: &str,
    row: &Value,
    must_succeed: bool,
) -> Result<(), String> {
    let receipt_name = format!("{operation}/receipt.json");
    let body_name = format!("{operation}/response.bin");
    let receipt_raw = archive.read(&receipt_name, 16_384)?;
    let receipt = strict_json(&receipt_raw, true)?;
    let body = archive.read(&body_name, MAX_RESPONSE_BYTES)?;
    let body_pin = digest(&body);
    if !receipt.as_object().is_some_and(|fields| fields.len() == 10)
        || receipt["schema"] != "intent-ranking-response-archive/1"
        || receipt["stage_uuid"] != origin.stage_uuid
        || receipt["source_revision"] != origin.source_revision
        || receipt["operation_id"] != operation
        || receipt["request_body_sha256"] != request
        || receipt["response_body_sha256"] != body_pin
        || receipt["response_body_bytes"] != body.len()
        || row["receipt_sha256"] != digest(&receipt_raw)
        || (!row["response_sha256"].is_null() && row["response_sha256"] != body_pin)
        || row["response_body_bytes"] != body.len()
        || !receipt["complete"].is_boolean()
        || !receipt["status"].is_string()
        || receipt.get("http_status").is_none()
        || (must_succeed
            && (receipt["complete"] != true
                || receipt["status"] != "complete"
                || !receipt["http_status"]
                    .as_u64()
                    .is_some_and(|status| (200..300).contains(&status))))
    {
        return Err("saved capture response receipt, body or request binding mismatch".into());
    }
    let directory = archive.root.join(operation);
    let entries = fs::read_dir(directory).map_err(|error| error.to_string())?;
    if entries.take(3).count() != 2 {
        return Err("unexpected saved capture response archive contents".into());
    }
    Ok(())
}

fn context(
    archive: &Archive<'_>,
    row: &Value,
    source: &Value,
    name: &str,
) -> Result<Vec<u8>, String> {
    let raw = archive.read(name, 64_000)?;
    let artifact = strict_json(&raw, true)?;
    let text = artifact["context"]
        .as_str()
        .ok_or("saved capture context is missing")?;
    let chars = text.chars().count();
    if artifact["schema"] != "coverage-source-context/1"
        || !matches_fields(
            &artifact,
            source,
            &["task_id", "source_id", "result_index", "title", "engine"],
        )
        || artifact["source_url"] != source["url"]
        || artifact["relative_path"] != name
        || artifact["context_sha256"] != digest(text.as_bytes())
        || row["context_sha256"] != artifact["context_sha256"]
        || artifact["context_characters"] != chars
        || row["context_characters"] != chars
        || !(1..=MAX_CONTEXT_CHARS).contains(&chars)
    {
        return Err("saved capture context provenance, text or length mismatch".into());
    }
    Ok(raw)
}

pub(super) fn verify(
    archive: &Archive<'_>,
    inputs: &Inputs,
    expected_manifest: &Value,
) -> Result<Verified, String> {
    let origin = &inputs.origin;
    let (manifest, manifest_pin) = archive.json("source-manifest.json")?;
    let (inventory, inventory_pin) = archive.json("inventory.json")?;
    let (qualification, qualification_pin) =
        archive.json("protected-capture-qualification.json")?;
    let recorded_qualification = &inventory["protected_capture_qualification"];
    let bindings = &qualification["bindings"];
    if manifest != *expected_manifest
        || manifest_pin != origin.capture_manifest_sha256
        || inventory_pin != origin.capture_inventory_sha256
        || inventory["schema"] != "coverage-source-capture-inventory/1"
        || inventory["source_manifest_sha256"] != manifest_pin
        || inventory["quality_credit"] != false
        || !matches_fields(
            &inventory,
            &manifest,
            &[
                "stage_uuid",
                "source_revision",
                "protocol_sha256",
                "cohorts_sha256",
            ],
        )
        || qualification["schema"] != "coverage-operator-authority-receipt/1"
        || qualification["scope"] != "protected-source-capture"
        || qualification["decision"] != "allow"
        || recorded_qualification["receipt_file"] != "protected-capture-qualification.json"
        || recorded_qualification["receipt_sha256"] != qualification_pin
        || recorded_qualification["bindings"] != *bindings
        || !matches_fields(
            bindings,
            &manifest,
            &[
                "stage_uuid",
                "source_revision",
                "protocol_sha256",
                "candidate_identity_sha256",
                "candidate_endpoint_sha256",
            ],
        )
        || bindings["capture_module_sha256"] != origin.capture_producer_source_sha256
        || !matches!(
            bindings["candidate_endpoint_scheme"].as_str(),
            Some("http" | "https")
        )
        || (!bindings["ca_bundle_sha256"].is_null()
            && !bindings["ca_bundle_sha256"].as_str().is_some_and(is_digest))
    {
        return Err("saved capture manifest, inventory or qualification binding mismatch".into());
    }
    let sources = manifest["sources"]
        .as_array()
        .ok_or("saved capture manifest sources missing")?;
    let rows = inventory["sources"]
        .as_array()
        .filter(|rows| rows.len() == sources.len())
        .ok_or("saved capture inventory source membership mismatch")?;
    let mut expected_files: BTreeSet<String> = [
        "source-manifest.json",
        "inventory.json",
        "protected-capture-qualification.json",
        "health/receipt.json",
        "health/response.bin",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    verify_slot(
        archive,
        origin,
        "health",
        &digest(b""),
        &json!({
            "receipt_sha256":inventory["health_receipt_sha256"],
            "response_body_bytes":inventory["health_response_body_bytes"],
        }),
        true,
    )?;
    let mut attempts = 0;
    let mut failed = 0;
    let mut contexts = BTreeMap::new();
    let mut dispatched_urls = BTreeSet::new();
    for (index, (row, source)) in rows.iter().zip(sources).enumerate() {
        if !matches_fields(row, source, SOURCE_FIELDS) {
            return Err("saved capture row order or source provenance mismatch".into());
        }
        let sequence = index + 1;
        let skipped = match source["url"].as_str().and_then(eligible_source_key) {
            Some(key) if dispatched_urls.contains(&key) => Some("duplicate_url_not_attempted"),
            Some(key) => {
                dispatched_urls.insert(key);
                None
            }
            None => Some("unsupported_url_not_attempted"),
        };
        if let Some(status) = skipped {
            if row["status"] == status
                && row["attempted"] == false
                && row["context_artifact"].is_null()
                && row["context_sha256"].is_null()
                && row["receipt_sha256"].is_null()
                && row["response_sha256"].is_null()
            {
                continue;
            }
            return Err("saved capture omission does not match source eligibility".into());
        }
        match (row["status"].as_str(), row["attempted"].as_bool()) {
            (Some("captured"), Some(true)) => {
                let name = format!("context-{sequence:04}.json");
                if row["context_artifact"] != name {
                    return Err("saved capture context filename binding mismatch".into());
                }
                let bytes = context(archive, row, source, &name)?;
                expected_files.insert(name.clone());
                contexts.insert(name, bytes);
            }
            (Some("source_response_failure"), Some(true))
                if row["context_artifact"].is_null() && row["context_sha256"].is_null() =>
            {
                failed += 1;
            }
            _ => return Err("saved capture outcome and dispatch status disagree".into()),
        }
        let operation = format!("source-{sequence:04}");
        let request = canonical_line(&json!({
            "url":source["url"], "formats":["markdown"], "onlyMainContent":true,
        }))?;
        verify_slot(
            archive,
            origin,
            &operation,
            &digest(&request),
            row,
            row["status"] == "captured",
        )?;
        attempts += 1;
        expected_files.insert(format!("{operation}/receipt.json"));
        expected_files.insert(format!("{operation}/response.bin"));
    }
    let status = if failed == 0 {
        "complete"
    } else {
        "complete-with-source-failures"
    };
    if inventory["scrape_calls"] != attempts
        || inventory["health_calls"] != 1
        || inventory["owned_http_calls"] != attempts + 1
        || inventory["status"] != status
        || !archive
            .files
            .keys()
            .copied()
            .eq(expected_files.iter().map(String::as_str))
    {
        return Err("saved capture file or physical call inventory mismatch".into());
    }
    let top_level: BTreeSet<_> = expected_files
        .iter()
        .map(|name| name.split('/').next().unwrap_or(name))
        .collect();
    let entries = fs::read_dir(archive.root).map_err(|error| error.to_string())?;
    let mut actual = BTreeSet::new();
    for entry in entries.take(top_level.len() + 1) {
        let name = entry.map_err(|error| error.to_string())?.file_name();
        actual.insert(
            name.into_string()
                .map_err(|_| "saved capture member name is not UTF-8")?,
        );
    }
    if !actual.iter().map(String::as_str).eq(top_level) {
        return Err("saved capture top-level inventory mismatch".into());
    }
    Ok(Verified {
        status: status.into(),
        rows: rows.clone(),
        contexts,
        failed,
        attempts,
    })
}
