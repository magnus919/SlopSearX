//! Durable, offline pool snapshots for a registered acquisition replay.
use super::transport::digest;
use serde_json::{Value, json};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::{
    fs::{self, DirBuilder, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

pub(super) const INDEX_NAME: &str = "frozen-replay-pool-index.json";
const INDEX_STAGING_NAME: &str = ".frozen-replay-pool-index.pending";
pub(super) const MAX_SNAPSHOT_BYTES: usize = 64_000_000;
pub(super) const INDEX_SCHEMA: &str = "slopsearx-coverage-frozen-replay-index/1";
pub(super) const POOL_SCHEMA: &str = "slopsearx-coverage-frozen-replay-pool/1";

pub(super) struct FrozenPools {
    root: PathBuf,
    manifest: Value,
    rows: Vec<Value>,
}

#[cfg(unix)]
pub(super) fn sync_directory(path: &Path) -> io::Result<()> {
    fs::File::open(path)?.sync_all()
}

#[cfg(not(unix))]
pub(super) fn sync_directory(_path: &Path) -> io::Result<()> {
    Ok(())
}

pub(super) fn write_once(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(path).map_err(|error| error.to_string())?;
    file.write_all(bytes).map_err(|error| error.to_string())?;
    file.sync_all().map_err(|error| error.to_string())
}

pub(super) fn document(value: &Value) -> Result<Vec<u8>, String> {
    let mut bytes = serde_json::to_vec(value).map_err(|error| error.to_string())?;
    bytes.push(b'\n');
    if bytes.len() > MAX_SNAPSHOT_BYTES {
        return Err("frozen replay snapshot exceeds its byte limit".into());
    }
    Ok(bytes)
}

pub(super) fn operation_filename(index: usize) -> String {
    format!("operation-{:02}.json", index + 1)
}

impl FrozenPools {
    pub(super) fn create(
        root: &Path,
        manifest_raw: &[u8],
        plan_raw: &[u8],
    ) -> Result<Self, String> {
        let manifest =
            serde_json::from_slice(manifest_raw).map_err(|_| "invalid verified manifest")?;
        let parent = root
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        if !fs::symlink_metadata(parent).is_ok_and(|info| info.is_dir()) {
            return Err("frozen replay output requires an existing non-symlink parent".into());
        }
        let mut builder = DirBuilder::new();
        #[cfg(unix)]
        builder.mode(0o700);
        builder
            .create(root)
            .map_err(|error| format!("cannot create fresh frozen replay directory: {error}"))?;
        sync_directory(parent).map_err(|error| error.to_string())?;
        write_once(&root.join("acquisition-manifest.json"), manifest_raw)?;
        write_once(&root.join("acquisition-plan.json"), plan_raw)?;
        sync_directory(root).map_err(|error| error.to_string())?;
        Ok(Self {
            root: root.into(),
            manifest,
            rows: Vec::new(),
        })
    }

    pub(super) fn write_operation(&mut self, operation: &Value) -> Result<(), String> {
        let research = self.manifest["research_cases"]
            .as_array()
            .ok_or("verified replay manifest missing research cases")?;
        let navigation = self.manifest["navigation_targets"]
            .as_array()
            .ok_or("verified replay manifest missing navigation targets")?;
        let plan = research
            .iter()
            .chain(navigation)
            .nth(self.rows.len())
            .ok_or("unexpected frozen replay operation")?;
        let id_field = if self.rows.len() < research.len() {
            "task_id"
        } else {
            "target_id"
        };
        let id = plan
            .get(id_field)
            .and_then(Value::as_str)
            .ok_or("frozen replay operation identity missing")?;
        if operation["operation_id"] != id {
            return Err("frozen replay operation order mismatch".into());
        }
        let native_order: Vec<_> = match operation["canonical_response"]["results"].as_array() {
            Some(results) => (0..results.len())
                .map(|index| format!("c{index}"))
                .collect(),
            None => Vec::new(),
        };
        let output = json!({
            "schema": POOL_SCHEMA,
            "stage_uuid": self.manifest["stage_uuid"],
            "source_revision": self.manifest["source_revision"],
            "source_closure_sha256": self.manifest["source_closure_sha256"],
            "protocol_sha256": self.manifest["protocol_sha256"],
            "cohorts_sha256": self.manifest["cohorts_sha256"],
            "input_manifest_sha256": self.manifest["input_manifest_sha256"],
            "acquisition_plan_sha256": self.manifest["acquisition_plan_sha256"],
            "stage_manifest_sha256": operation["manifest_sha256"],
            "task_plan": plan,
            "native_order": native_order,
            "operation": operation,
            "quality_credit": false,
        });
        let bytes = document(&output)?;
        let filename = operation_filename(self.rows.len());
        write_once(&self.root.join(&filename), &bytes)?;
        sync_directory(&self.root).map_err(|error| error.to_string())?;
        self.rows.push(json!({
            "operation_id": id,
            "kind": operation["kind"],
            "acquisition_status": operation["status"],
            "card_count": operation["pool_count"],
            "bundle_sha256": operation["replay"]["bundle_sha256"],
            "file": filename,
            "sha256": digest(&bytes),
            "bytes": bytes.len(),
        }));
        Ok(())
    }

    pub(super) fn publish(
        self,
        stage: &Value,
        before_publish: impl FnOnce() -> Result<(), String>,
    ) -> Result<Value, String> {
        if stage["operations"].as_array().map(Vec::len) != Some(self.rows.len()) {
            return Err("frozen replay operation inventory is incomplete".into());
        }
        let index = json!({
            "schema": INDEX_SCHEMA,
            "stage": stage["stage"],
            "stage_uuid": stage["stage_uuid"],
            "source_revision": stage["source_revision"],
            "execution_profile": stage["execution_profile"],
            "stage_manifest_sha256": stage["manifest_sha256"],
            "acquisition_plan_sha256": stage["acquisition_plan_sha256"],
            "replay_index_sha256": stage["replay_index_sha256"],
            "status": stage["status"],
            "failed_operation_ids": stage["failed_operation_ids"],
            "admitted_replay_requests": stage["admitted_replay_requests"],
            "provider_requests": 0,
            "fresh_execution_authorized": false,
            "quality_credit": false,
            "operations": self.rows,
        });
        let bytes = document(&index)?;
        let pending = self.root.join(INDEX_STAGING_NAME);
        write_once(&pending, &bytes)?;
        before_publish()?;
        // A reader sees the final name only after the complete index is flushed.
        fs::hard_link(&pending, self.root.join(INDEX_NAME)).map_err(|error| error.to_string())?;
        fs::remove_file(pending).map_err(|error| error.to_string())?;
        sync_directory(&self.root).map_err(|error| error.to_string())?;
        Ok(json!({"file": INDEX_NAME, "sha256": digest(&bytes)}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn expired_evidence_window_cannot_publish_staged_index() {
        struct Scratch(PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let root = std::env::var_os("SLOPSEARX_TEST_TEMP_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = Scratch(root.join(format!(
            "ssx-frozen-index-test-{}-{nonce}",
            std::process::id()
        )));
        let pools = FrozenPools::create(&root.0, b"{}", b"{}").unwrap();
        let stage = json!({"operations": []});
        let result = pools.publish(&stage, || {
            assert!(root.0.join(INDEX_STAGING_NAME).is_file());
            assert!(!root.0.join(INDEX_NAME).exists());
            Err("frozen collection stage clock expired or inconsistent".into())
        });
        assert_eq!(
            result,
            Err("frozen collection stage clock expired or inconsistent".into())
        );
        assert!(!root.0.join(INDEX_NAME).exists());
    }
}
