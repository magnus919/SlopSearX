//! Offline, externally pinned replay for the original intent-ranking manifest.
use super::{
    acquisition::valid_uuid,
    coverage_request::{self, SelectionInput},
    coverage_response,
    frozen_pools::document,
    read_bounded, response_archive,
    transport::{digest, is_digest},
};
use serde_json::{Value, value::RawValue};
use std::{
    collections::{BTreeSet, HashSet},
    io::Write,
    path::Path,
};

const MANIFEST_SCHEMA: &str = "intent-ranking-offline-replay-manifest/1";
const MAX_MANIFEST_BYTES: usize = 64_000_000;
const MAX_OPERATIONS: usize = 160;

struct Operation {
    operation_id: String,
    request_sha256: String,
    receipt_sha256: String,
    selection: SelectionInput,
}

fn inspect(raw: &RawValue, depth: usize) -> Result<(), String> {
    if depth > 128 {
        return Err("manifest-json-invalid".into());
    }
    let text = raw.get();
    match text.as_bytes().first() {
        Some(b'{') => {
            let values: coverage_response::UniqueMap<Box<RawValue>> =
                serde_json::from_str(text).map_err(|_| "manifest-duplicate-key")?;
            for value in values.0.values() {
                inspect(value, depth + 1)?;
            }
        }
        Some(b'[') => {
            let values: Vec<Box<RawValue>> =
                serde_json::from_str(text).map_err(|_| "manifest-json-invalid")?;
            for value in &values {
                inspect(value, depth + 1)?;
            }
        }
        Some(b'-' | b'0'..=b'9') if text.bytes().any(|byte| matches!(byte, b'.' | b'e' | b'E')) => {
            let number = text.parse::<f64>().map_err(|_| "manifest-nonfinite")?;
            if !number.is_finite() {
                return Err("manifest-nonfinite".into());
            }
        }
        _ => {}
    }
    Ok(())
}

fn parser_error_offset(raw: &[u8], error: &serde_json::Error) -> Option<usize> {
    let line = error.line();
    if line == 0 {
        return None;
    }
    let mut seen_line = 1;
    let mut offset = 0;
    while seen_line < line && offset < raw.len() {
        if raw[offset] == b'\n' {
            seen_line += 1;
        }
        offset += 1;
    }
    Some(offset.saturating_add(error.column()).min(raw.len()))
}

fn value_boundary_before(byte: Option<u8>) -> bool {
    byte.is_none_or(|byte| byte.is_ascii_whitespace() || matches!(byte, b':' | b',' | b'[' | b'{'))
}

fn value_boundary_after(byte: Option<u8>) -> bool {
    byte.is_none_or(|byte| byte.is_ascii_whitespace() || matches!(byte, b',' | b']' | b'}'))
}

fn nonfinite_at_parser_error(raw: &[u8], through: usize) -> Option<String> {
    let mut offset = 0;
    while offset <= through && offset < raw.len() {
        if raw[offset] == b'"' {
            // Skip quoted strings, honoring JSON escapes so token lookalikes in
            // values or object keys never acquire parser-error semantics.
            offset += 1;
            while offset < raw.len() {
                match raw[offset] {
                    b'\\' => offset = (offset + 2).min(raw.len()),
                    b'"' => {
                        offset += 1;
                        break;
                    }
                    _ => offset += 1,
                }
            }
            continue;
        }

        if value_boundary_before(
            offset
                .checked_sub(1)
                .and_then(|index| raw.get(index).copied()),
        ) {
            for (token, error) in [
                (&b"-Infinity"[..], "manifest-nonfinite:-Infinity"),
                (&b"Infinity"[..], "manifest-nonfinite:Infinity"),
                (&b"NaN"[..], "manifest-nonfinite:NaN"),
            ] {
                let end = offset + token.len();
                if raw.get(offset..end) != Some(token) {
                    continue;
                }
                let mut after = end;
                while raw.get(after).is_some_and(u8::is_ascii_whitespace) {
                    after += 1;
                }
                if value_boundary_after(raw.get(end).copied()) && raw.get(after) != Some(&b':') {
                    return Some(error.to_owned());
                }
            }
        }
        offset += 1;
    }
    None
}

fn json_parse_error(raw: &[u8], error: &serde_json::Error) -> String {
    parser_error_offset(raw, error)
        .and_then(|offset| nonfinite_at_parser_error(raw, offset))
        .unwrap_or_else(|| "manifest-json-invalid".into())
}

fn parse_manifest(raw: &[u8], pin: &str) -> Result<Value, String> {
    if raw.len() > MAX_MANIFEST_BYTES {
        return Err("manifest-size-or-type".into());
    }
    if !is_digest(pin) {
        return Err("expected-manifest-digest-invalid".into());
    }
    if digest(raw) != pin {
        return Err("manifest-digest-mismatch".into());
    }
    let root: &RawValue =
        serde_json::from_slice(raw).map_err(|error| json_parse_error(raw, &error))?;
    inspect(root, 0)?;
    let value: Value = serde_json::from_str(root.get()).map_err(|_| "manifest-json-invalid")?;
    let object = value.as_object().ok_or("manifest-schema")?;
    let expected = ["schema", "stage_uuid", "source_revision", "operations"];
    if object.len() != expected.len() || expected.iter().any(|key| !object.contains_key(*key)) {
        return Err("manifest-schema".into());
    }
    Ok(value)
}

fn operation_id_valid(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value.bytes().enumerate().all(|(index, byte)| {
            byte.is_ascii_alphanumeric() || (index > 0 && b"._-".contains(&byte))
        })
}

fn parse_expected_ids(raw: &str) -> Result<Vec<String>, String> {
    let values: Vec<_> = raw.split(',').collect();
    if values.is_empty() || values.len() > MAX_OPERATIONS {
        return Err("expected-operation-inventory-shape".into());
    }
    if values.iter().any(|value| !operation_id_valid(value)) {
        return Err("expected-operation-id-invalid".into());
    }
    if values.iter().collect::<HashSet<_>>().len() != values.len() {
        return Err("expected-operation-duplicate".into());
    }
    Ok(values.into_iter().map(str::to_owned).collect())
}

fn input_for(row: &Value) -> Result<Value, String> {
    let object = row.as_object().ok_or("operation-schema")?;
    let expected = [
        "operation_id",
        "request_body_sha256",
        "receipt_sha256",
        "query",
        "purpose",
        "facets",
        "candidates",
        "incumbent_order",
    ];
    if object.len() != expected.len() || expected.iter().any(|key| !object.contains_key(*key)) {
        return Err("operation-schema".into());
    }
    let operation_id = row["operation_id"].as_str().ok_or("operation-id-invalid")?;
    if !operation_id_valid(operation_id) {
        return Err("operation-id-invalid".into());
    }
    for field in ["request_body_sha256", "receipt_sha256"] {
        if row[field].as_str().is_none_or(|value| !is_digest(value)) {
            return Err(format!("{field}-invalid"));
        }
    }
    Ok(serde_json::json!({
        "query": row["query"],
        "purpose": row["purpose"],
        "facets": row["facets"],
        "candidates": row["candidates"],
        "incumbent_order": row["incumbent_order"],
    }))
}

pub(super) fn canonical(value: &Value) -> Result<Vec<u8>, String> {
    ssx_json::canonical_json_text(&value.to_string(), ssx_json::JsonProfile::Utf8Compact)
        .map_err(|_| "result-json-invalid".into())
}

pub(super) fn replay_manifest(
    archive_root: &Path,
    manifest_bytes: &[u8],
    expected_manifest_sha256: &str,
    expected_stage_uuid: &str,
    expected_source_revision: &str,
    expected_operation_ids: &[String],
    expected_result_sha256: Option<&str>,
) -> Result<Value, String> {
    if manifest_bytes.len() > MAX_MANIFEST_BYTES {
        return Err("manifest-size-or-type".into());
    }
    if !is_digest(expected_manifest_sha256) {
        return Err("expected-manifest-digest-invalid".into());
    }
    if digest(manifest_bytes) != expected_manifest_sha256 {
        return Err("manifest-digest-mismatch".into());
    }
    if !valid_uuid(expected_stage_uuid) {
        return Err("expected-stage-uuid-invalid".into());
    }
    if expected_source_revision.len() != 40
        || !expected_source_revision
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return Err("expected-source-revision-invalid".into());
    }
    if expected_operation_ids.is_empty() || expected_operation_ids.len() > MAX_OPERATIONS {
        return Err("expected-operation-inventory-shape".into());
    }
    if expected_operation_ids
        .iter()
        .any(|value| !operation_id_valid(value))
    {
        return Err("expected-operation-id-invalid".into());
    }
    if expected_operation_ids.iter().collect::<HashSet<_>>().len() != expected_operation_ids.len() {
        return Err("expected-operation-duplicate".into());
    }
    let manifest = parse_manifest(manifest_bytes, expected_manifest_sha256)?;
    if manifest["schema"] != MANIFEST_SCHEMA {
        return Err("manifest-schema-unsupported".into());
    }
    if !manifest["stage_uuid"].as_str().is_some_and(valid_uuid) {
        return Err("manifest-stage-uuid-invalid".into());
    }
    if manifest["stage_uuid"] != expected_stage_uuid {
        return Err("stage-binding-mismatch".into());
    }
    if manifest["source_revision"].as_str().is_none_or(|value| {
        value.len() != 40
            || !value
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    }) {
        return Err("source-revision-binding-mismatch".into());
    }
    if manifest["source_revision"] != expected_source_revision {
        return Err("source-revision-binding-mismatch".into());
    }

    let rows = manifest["operations"]
        .as_array()
        .ok_or("operation-inventory-count")?;
    if rows.len() != expected_operation_ids.len() {
        return Err("operation-inventory-count".into());
    }
    let observed_ids: Vec<_> = rows
        .iter()
        .map(|row| row["operation_id"].as_str().ok_or("operation-id-invalid"))
        .collect::<Result<_, _>>()?;
    if observed_ids.iter().collect::<HashSet<_>>().len() != observed_ids.len() {
        return Err("operation-inventory-duplicate".into());
    }
    if observed_ids.iter().copied().collect::<BTreeSet<_>>()
        != expected_operation_ids.iter().map(String::as_str).collect()
    {
        return Err("operation-inventory-mismatch".into());
    }
    if observed_ids
        != expected_operation_ids
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
    {
        return Err("operation-inventory-order".into());
    }

    // Compile and bind every request before touching the response archive.
    let mut operations = Vec::with_capacity(rows.len());
    for row in rows {
        let input = input_for(row)?;
        let (request, selection) = coverage_request::compile_manifest_input(input)
            .map_err(|_| "operation-input-invalid")?;
        let request_sha256 = digest(&request);
        if row["request_body_sha256"] != request_sha256 {
            return Err("request-body-binding-mismatch".into());
        }
        operations.push(Operation {
            operation_id: row["operation_id"].as_str().unwrap().to_owned(),
            request_sha256,
            receipt_sha256: row["receipt_sha256"].as_str().unwrap().to_owned(),
            selection,
        });
    }

    let expected_slots: BTreeSet<_> = operations
        .iter()
        .map(|row| row.operation_id.as_str())
        .collect();
    response_archive::verify_stage_inventory(archive_root, expected_stage_uuid, &expected_slots)
        .map_err(|_| "response-archive-invalid")?;
    let mut archived = Vec::with_capacity(operations.len());
    for operation in &operations {
        let binding = serde_json::json!({
            "stage_uuid": expected_stage_uuid,
            "operation_id": operation.operation_id,
            "request_sha256": operation.request_sha256,
            "source_revision": expected_source_revision,
        });
        let (receipt, body) =
            response_archive::read_archive(archive_root, &operation.receipt_sha256, &binding)
                .map_err(|_| "response-archive-invalid")?;
        archived.push((receipt, body));
    }

    // Parse only after every receipt and response body has passed verification.
    let mut results = Vec::with_capacity(operations.len());
    for (operation, (_receipt, body)) in operations.iter().zip(archived) {
        let result = coverage_response::diagnostic_result(&body, &operation.selection)?;
        results.push(serde_json::json!({
            "operation_id": operation.operation_id,
            "status": result["status"],
            "reason": result["reason"],
            "ordered_ids": result["ordered_ids"],
            "audit": result["audit"],
            "receipt_sha256": operation.receipt_sha256,
        }));
    }
    let result = serde_json::json!({
        "schema": "intent-ranking-offline-replay-result/1",
        "status": "diagnostic_only",
        "stage_uuid": expected_stage_uuid,
        "source_revision": expected_source_revision,
        "manifest_sha256": expected_manifest_sha256,
        "results": results,
    });
    let result_sha256 = digest(&canonical(&result)?);
    if expected_result_sha256.is_some_and(|expected| !is_digest(expected)) {
        return Err("expected-result-digest-invalid".into());
    }
    if expected_result_sha256.is_some_and(|expected| expected != result_sha256) {
        return Err("result-digest-mismatch".into());
    }
    let mut result = result;
    result["result_sha256"] = result_sha256.into();
    Ok(result)
}

pub(super) fn cli(
    manifest_path: &Path,
    manifest_sha256: &str,
    stage_uuid: &str,
    source_revision: &str,
    archive_root: &Path,
    expected_operation_ids: &str,
    expected_result_sha256: Option<&str>,
) -> Result<(), String> {
    let manifest_bytes = read_bounded(manifest_path, MAX_MANIFEST_BYTES)?;
    let ids = parse_expected_ids(expected_operation_ids)?;
    let result = replay_manifest(
        archive_root,
        &manifest_bytes,
        manifest_sha256,
        stage_uuid,
        source_revision,
        &ids,
        expected_result_sha256,
    )?;
    let mut stdout = std::io::stdout().lock();
    stdout
        .write_all(&document(&result)?)
        .map_err(|error| error.to_string())
}
