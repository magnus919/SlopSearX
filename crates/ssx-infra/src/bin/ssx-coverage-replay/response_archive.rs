//! Read a pinned selector slot from the immutable response archive.
use super::{frozen_pools::document, transport::digest};
use serde::Deserialize;
use serde_json::Value;
use ssx_infra::rerank::MAX_RESPONSE_BYTES;
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::{
    collections::BTreeSet,
    ffi::OsStr,
    fs::{self, File},
    io::Read,
    path::Path,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Receipt {
    schema: String,
    pub(super) stage_uuid: String,
    pub(super) operation_id: String,
    pub(super) request_body_sha256: String,
    pub(super) source_revision: String,
    complete: bool,
    status: String,
    pub(super) http_status: u16,
    pub(super) response_body_sha256: String,
    pub(super) response_body_bytes: usize,
}

impl Receipt {
    pub(super) fn verify_body(&self, body: &[u8]) -> Result<(), String> {
        if body.len() != self.response_body_bytes || digest(body) != self.response_body_sha256 {
            return Err("archive response digest or length mismatch".into());
        }
        Ok(())
    }
}

fn directory(path: &Path, private: bool) -> Result<(), String> {
    let info = fs::symlink_metadata(path).map_err(|_| "archive directory is unavailable")?;
    if !info.is_dir() {
        return Err("archive path is not a directory".into());
    }
    #[cfg(unix)]
    if private && info.permissions().mode() & 0o7777 != 0o700 {
        return Err("archive directory must have mode 0700".into());
    }
    #[cfg(not(unix))]
    let _ = private;
    Ok(())
}

fn read_file(path: &Path, limit: usize) -> Result<Vec<u8>, String> {
    let before = fs::symlink_metadata(path).map_err(|_| "archive file is unavailable")?;
    if !before.is_file() || before.len() > limit as u64 {
        return Err("archive file type or size is invalid".into());
    }
    #[cfg(unix)]
    if before.permissions().mode() & 0o7777 != 0o600 {
        return Err("archive file must have mode 0600".into());
    }
    let file = File::open(path).map_err(|_| "cannot open archive file")?;
    let opened = file
        .metadata()
        .map_err(|_| "cannot inspect opened archive file")?;
    if !opened.is_file() || opened.len() > limit as u64 {
        return Err("opened archive file type or size is invalid".into());
    }
    #[cfg(unix)]
    if (opened.dev(), opened.ino()) != (before.dev(), before.ino())
        || opened.permissions().mode() & 0o7777 != 0o600
    {
        return Err("archive file changed while opening".into());
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "cannot read archive file")?;
    if bytes.len() > limit {
        return Err("archive file exceeds its size limit".into());
    }
    Ok(bytes)
}

pub(super) fn verify_stage_inventory(
    root: &Path,
    stage_id: &str,
    expected: &BTreeSet<&str>,
) -> Result<(), String> {
    directory(root, false)?;
    let mut stages = fs::read_dir(root).map_err(|_| "cannot inspect selector archive root")?;
    let Some(stage) = stages.next() else {
        return if expected.is_empty() {
            Ok(())
        } else {
            Err("selector archive stage missing".into())
        };
    };
    let stage = stage.map_err(|_| "cannot inspect selector archive stage")?;
    if stage.file_name() != OsStr::new(stage_id) || stages.next().is_some() {
        return Err("selector archive stage inventory mismatch".into());
    }
    verify_stage_slots(root, stage_id, expected)
}

pub(super) fn verify_stage_slots(
    root: &Path,
    stage_id: &str,
    expected: &BTreeSet<&str>,
) -> Result<(), String> {
    directory(root, false)?;
    let stage = root.join(stage_id);
    directory(&stage, true)?;
    let mut count = 0;
    for entry in fs::read_dir(&stage).map_err(|_| "cannot inspect selector archive inventory")? {
        let entry = entry.map_err(|_| "cannot read selector archive inventory")?;
        if entry
            .file_name()
            .to_str()
            .is_none_or(|name| !expected.contains(name))
        {
            return Err("selector archive slot inventory mismatch".into());
        }
        directory(&entry.path(), true)?;
        count += 1;
    }
    if count != expected.len() {
        return Err("selector archive slot inventory mismatch".into());
    }
    Ok(())
}

pub(super) fn read_archive(
    root: &Path,
    pin: &str,
    request: &Value,
) -> Result<(Receipt, Vec<u8>), String> {
    let stage_id = request["stage_uuid"]
        .as_str()
        .ok_or("missing verified stage")?;
    let operation_id = request["operation_id"]
        .as_str()
        .ok_or("missing verified operation")?;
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
        .map_err(|_| "cannot inspect archive slot")?;
    if names.len() != 2
        || !names.contains(OsStr::new("receipt.json"))
        || !names.contains(OsStr::new("response.bin"))
    {
        return Err("archive slot inventory mismatch".into());
    }
    let raw = read_file(&slot.join("receipt.json"), 16_384)?;
    if digest(&raw) != pin {
        return Err("archive receipt digest mismatch".into());
    }
    let receipt = verify_receipt(&raw, request)?;
    let body = read_file(&slot.join("response.bin"), MAX_RESPONSE_BYTES)?;
    receipt.verify_body(&body)?;
    Ok((receipt, body))
}

pub(super) fn verify_receipt(raw: &[u8], request: &Value) -> Result<Receipt, String> {
    let receipt: Receipt = serde_json::from_slice(raw).map_err(|_| "invalid archive receipt")?;
    let wire: Value = serde_json::from_slice(raw).map_err(|_| "invalid archive receipt")?;
    if document(&wire)? != raw {
        return Err("archive receipt is not canonical".into());
    }
    if receipt.schema != "intent-ranking-response-archive/1"
        || request["stage_uuid"] != receipt.stage_uuid.as_str()
        || request["operation_id"] != receipt.operation_id.as_str()
        || request["request_sha256"] != receipt.request_body_sha256.as_str()
        || request["source_revision"] != receipt.source_revision.as_str()
    {
        return Err("archive receipt binding mismatch".into());
    }
    if !receipt.complete
        || receipt.status != "complete"
        || !(200..300).contains(&receipt.http_status)
    {
        return Err("archive receipt requires a complete successful response".into());
    }
    Ok(receipt)
}
