//! Replay the existing response archive format without acquiring provider access.
use super::{frozen_pools::document, transport::digest, w0_request};
use serde::Deserialize;
use serde_json::{Value, json};
use ssx_infra::rerank::{MAX_RESPONSE_BYTES, replay_frozen_w0_response};
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::{
    collections::BTreeSet,
    ffi::OsStr,
    fs::{self, File},
    io::{Read, Write},
    path::Path,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    schema: String,
    stage_uuid: String,
    operation_id: String,
    request_body_sha256: String,
    source_revision: String,
    complete: bool,
    status: String,
    http_status: u16,
    response_body_sha256: String,
    response_body_bytes: usize,
}

fn directory(path: &Path, private: bool) -> Result<(), String> {
    let info = fs::symlink_metadata(path).map_err(|_| "W0 archive directory is unavailable")?;
    if !info.is_dir() {
        return Err("W0 archive path is not a directory".into());
    }
    #[cfg(unix)]
    if private && info.permissions().mode() & 0o7777 != 0o700 {
        return Err("W0 archive directory must have mode 0700".into());
    }
    #[cfg(not(unix))]
    let _ = private;
    Ok(())
}

fn read_file(path: &Path, limit: usize) -> Result<Vec<u8>, String> {
    let before = fs::symlink_metadata(path).map_err(|_| "W0 archive file is unavailable")?;
    if !before.is_file() || before.len() > limit as u64 {
        return Err("W0 archive file type or size is invalid".into());
    }
    #[cfg(unix)]
    if before.permissions().mode() & 0o7777 != 0o600 {
        return Err("W0 archive file must have mode 0600".into());
    }
    let file = File::open(path).map_err(|_| "cannot open W0 archive file")?;
    let opened = file
        .metadata()
        .map_err(|_| "cannot inspect opened W0 archive file")?;
    if !opened.is_file() || opened.len() > limit as u64 {
        return Err("opened W0 archive file type or size is invalid".into());
    }
    #[cfg(unix)]
    if (opened.dev(), opened.ino()) != (before.dev(), before.ino())
        || opened.permissions().mode() & 0o7777 != 0o600
    {
        return Err("W0 archive file changed while opening".into());
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "cannot read W0 archive file")?;
    if bytes.len() > limit {
        return Err("W0 archive file exceeds its size limit".into());
    }
    Ok(bytes)
}

fn read_archive(root: &Path, pin: &str, request: &Value) -> Result<(Receipt, Vec<u8>), String> {
    let stage_id = request["stage_uuid"]
        .as_str()
        .ok_or("missing verified W0 stage")?;
    let operation_id = request["operation_id"]
        .as_str()
        .ok_or("missing verified W0 operation")?;
    directory(root, false)?;
    let stage = root.join(stage_id);
    directory(&stage, true)?;
    let slot = stage.join(operation_id);
    directory(&slot, true)?;
    let names = fs::read_dir(&slot)
        .and_then(|entries| {
            entries
                .map(|entry| entry.map(|item| item.file_name()))
                .collect::<Result<BTreeSet<_>, _>>()
        })
        .map_err(|_| "cannot inspect W0 archive slot")?;
    if names.len() != 2
        || !names.contains(OsStr::new("receipt.json"))
        || !names.contains(OsStr::new("response.bin"))
    {
        return Err("W0 archive slot inventory mismatch".into());
    }
    let raw = read_file(&slot.join("receipt.json"), 16_384)?;
    if digest(&raw) != pin {
        return Err("W0 archive receipt digest mismatch".into());
    }
    let receipt: Receipt =
        serde_json::from_slice(&raw).map_err(|_| "invalid W0 archive receipt")?;
    let wire: Value = serde_json::from_slice(&raw).map_err(|_| "invalid W0 archive receipt")?;
    if document(&wire)? != raw {
        return Err("W0 archive receipt is not canonical".into());
    }
    if receipt.schema != "intent-ranking-response-archive/1"
        || receipt.stage_uuid != stage_id
        || receipt.operation_id != operation_id
        || request["request_sha256"] != receipt.request_body_sha256.as_str()
        || request["source_revision"] != receipt.source_revision.as_str()
    {
        return Err("W0 archive receipt binding mismatch".into());
    }
    if !receipt.complete
        || receipt.status != "complete"
        || !(200..300).contains(&receipt.http_status)
    {
        return Err("W0 archive receipt requires a complete successful response".into());
    }
    let body = read_file(&slot.join("response.bin"), MAX_RESPONSE_BYTES)?;
    if body.len() != receipt.response_body_bytes || digest(&body) != receipt.response_body_sha256 {
        return Err("W0 archive response digest or length mismatch".into());
    }
    Ok((receipt, body))
}

pub(super) async fn cli(
    snapshots: &Path,
    pin: &str,
    id: &str,
    variant: &str,
    archive: &Path,
    receipt_pin: &str,
) -> Result<(), String> {
    let request = w0_request::prepare(snapshots, pin, id, variant)?;
    let (receipt, body) = read_archive(archive, receipt_pin, &request)?;
    let candidates = request["candidate_source_ids"]
        .as_array()
        .ok_or("missing verified W0 source identities")?;
    let replay = replay_frozen_w0_response(&body, candidates.len()).await;
    let ordered_ids = replay.ordered_indices.as_ref().map(|indices| {
        indices
            .iter()
            .map(|index| format!("c{index}"))
            .collect::<Vec<_>>()
    });
    let ordered_source_ids = replay.ordered_indices.as_ref().map_or_else(
        || candidates.clone(),
        |indices| {
            indices
                .iter()
                .map(|&index| candidates[index].clone())
                .collect()
        },
    );
    let output = json!({
        "schema": "slopsearx-coverage-w0-response-replay/1",
        "stage_uuid": receipt.stage_uuid,
        "source_revision": receipt.source_revision,
        "frozen_v1_source_sha256": request["frozen_v1_source_sha256"],
        "snapshot_index_sha256": pin,
        "snapshot_sha256": request["snapshot_sha256"],
        "neutral_fixture_sha256": request["neutral_fixture_sha256"],
        "operation_id": receipt.operation_id,
        "acquisition_operation_id": request["acquisition_operation_id"],
        "variant": variant,
        "operation_input_sha256": request["operation_input_sha256"],
        "request_sha256": receipt.request_body_sha256,
        "archive_receipt_sha256": receipt_pin,
        "response_sha256": receipt.response_body_sha256,
        "response_bytes": body.len(),
        "status": if ordered_ids.is_some() { "applied" } else { "fallback" },
        "ordered_ids": ordered_ids,
        "ordered_source_ids": ordered_source_ids,
        "current_strict_json_compatible": replay.strict_reason == "strict_current_parser_accepts",
        "current_strict_json_reason": replay.strict_reason,
        "usage": replay.usage.map(|(input, output)| json!({
            "input_tokens": input,
            "output_tokens": output,
        })),
        "provider_requests": 0,
        "fresh_execution_authorized": false,
        "quality_credit": false,
    });
    std::io::stdout()
        .lock()
        .write_all(&document(&output)?)
        .map_err(|error| error.to_string())
}
