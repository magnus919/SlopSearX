//! Durable response slots for registered source capture.

use super::{
    acquisition::valid_uuid,
    capture_schedule::MAX_RESPONSE_BYTES,
    frozen_pools::{document, sync_directory, write_once},
    transport::{digest, is_digest},
};
use serde_json::{Value, json};
#[cfg(unix)]
use std::os::unix::fs::DirBuilderExt;
use std::{
    fs::{self, DirBuilder},
    path::{Path, PathBuf},
};

const REPORT: &str = "replay-report.json";
const PENDING_REPORT: &str = ".replay-report.pending";

pub(super) struct CaptureArchive {
    stage: PathBuf,
    stage_uuid: String,
    revision: String,
}

pub(super) struct ArchivedResponse<'a> {
    pub(super) complete: bool,
    pub(super) status: &'static str,
    pub(super) http_status: Option<u16>,
    pub(super) body: &'a [u8],
}

impl CaptureArchive {
    pub(super) fn create(root: &Path, schedule: &Value, manifest: &[u8]) -> Result<Self, String> {
        if !cfg!(unix) {
            return Err("capture archive publication requires Unix file permissions".into());
        }
        let stage_uuid = schedule["stage_uuid"]
            .as_str()
            .filter(|stage| valid_uuid(stage))
            .ok_or("capture archive requires a valid stage identity")?;
        let revision = schedule["source_revision"]
            .as_str()
            .ok_or("capture archive requires a source revision")?;
        if schedule["source_manifest_sha256"] != digest(manifest) {
            return Err("capture archive manifest identity mismatch".into());
        }
        let parent = root
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        if !fs::symlink_metadata(parent).is_ok_and(|entry| entry.is_dir()) {
            return Err("capture archive requires an existing non-symlink parent".into());
        }
        new_directory(root)?;
        sync_directory(parent).map_err(|error| error.to_string())?;
        let stage = root.join(stage_uuid);
        new_directory(&stage)?;
        sync_directory(root).map_err(|error| error.to_string())?;
        write_once(&stage.join("source-manifest.json"), manifest)?;
        sync_directory(&stage).map_err(|error| error.to_string())?;
        Ok(Self {
            stage,
            stage_uuid: stage_uuid.into(),
            revision: revision.into(),
        })
    }

    pub(super) fn write_response(
        &mut self,
        operation_id: &str,
        request_pin: &str,
        response: ArchivedResponse<'_>,
    ) -> Result<String, String> {
        let valid_source = operation_id.strip_prefix("source-").is_some_and(|number| {
            number.len() == 4 && number.bytes().all(|byte| byte.is_ascii_digit())
        });
        if (operation_id != "health" && !valid_source)
            || !is_digest(request_pin)
            || response.body.len() > MAX_RESPONSE_BYTES
        {
            return Err("capture archive response identity or size invalid".into());
        }
        let slot = self.stage.join(operation_id);
        new_directory(&slot)?;
        sync_directory(&self.stage).map_err(|error| error.to_string())?;
        let receipt = document(&json!({
            "schema": "intent-ranking-response-archive/1",
            "stage_uuid": self.stage_uuid,
            "operation_id": operation_id,
            "request_body_sha256": request_pin,
            "source_revision": self.revision,
            "complete": response.complete,
            "status": response.status,
            "http_status": response.http_status,
            "response_body_sha256": digest(response.body),
            "response_body_bytes": response.body.len(),
        }))?;
        write_once(&slot.join("response.bin"), response.body)?;
        write_once(&slot.join("receipt.json"), &receipt)?;
        sync_directory(&slot).map_err(|error| error.to_string())?;
        Ok(digest(&receipt))
    }

    pub(super) fn publish(self, report: &Value) -> Result<Value, String> {
        let raw = document(report)?;
        let pending = self.stage.join(PENDING_REPORT);
        write_once(&pending, &raw)?;
        fs::hard_link(&pending, self.stage.join(REPORT)).map_err(|error| error.to_string())?;
        fs::remove_file(pending).map_err(|error| error.to_string())?;
        sync_directory(&self.stage).map_err(|error| error.to_string())?;
        Ok(json!({
            "stage_uuid": self.stage_uuid,
            "file": REPORT,
            "sha256": digest(&raw),
        }))
    }
}

fn new_directory(path: &Path) -> Result<(), String> {
    let mut builder = DirBuilder::new();
    #[cfg(unix)]
    builder.mode(0o700);
    builder
        .create(path)
        .map_err(|error| format!("cannot create fresh capture archive directory: {error}"))
}
