//! Durable response slots for registered source capture.

use super::{
    acquisition::valid_uuid,
    capture_schedule::{MAX_CONTEXT_CHARS, MAX_RESPONSE_BYTES, Source, archived_sources},
    frozen_pools::{document, sync_directory, write_once},
    transport::{digest, is_digest},
};
use serde::Serialize;
use serde_json::{Value, json, value::RawValue};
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
    sources: Vec<Source>,
}

pub(super) struct ArchivedResponse<'a> {
    pub(super) complete: bool,
    pub(super) status: &'static str,
    pub(super) http_status: Option<u16>,
    pub(super) body: &'a [u8],
}

pub(super) struct CapturedContext {
    text: String,
    pub(super) characters: usize,
    pub(super) sha256: String,
    pub(super) truncated: bool,
}

impl CapturedContext {
    pub(super) fn from_markdown(markdown: &str) -> Self {
        let mut characters = markdown.chars();
        let text: String = characters.by_ref().take(MAX_CONTEXT_CHARS).collect();
        Self {
            sha256: digest(text.as_bytes()),
            characters: text.chars().count(),
            truncated: characters.next().is_some(),
            text,
        }
    }
}

// Fields follow Python's sorted JSON order. RawValue retains an exact
// registered result index even when it exceeds native integer widths.
#[derive(Serialize)]
struct ContextDocument<'a> {
    context: &'a str,
    context_characters: usize,
    context_sha256: &'a str,
    engine: &'a str,
    relative_path: &'a str,
    result_index: &'a RawValue,
    schema: &'static str,
    source_id: &'a str,
    source_url: Option<&'a str>,
    task_id: &'a str,
    title: &'a str,
    truncated: bool,
}

#[cfg(any(target_os = "linux", all(test, unix)))]
#[derive(Serialize)]
struct InventoryRow<'a> {
    task_id: &'a str,
    source_id: &'a str,
    result_index: &'a RawValue,
    url: Option<&'a str>,
    title: &'a str,
    engine: &'a str,
    #[serde(flatten)]
    receipt: &'a Value,
}

#[cfg(any(target_os = "linux", all(test, unix)))]
#[derive(Serialize)]
struct Inventory<'a> {
    schema: &'static str,
    #[serde(flatten)]
    stage: &'a Value,
    sources: Vec<InventoryRow<'a>>,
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
        let sources = archived_sources(manifest)?;
        new_directory(root)?;
        sync_directory(parent).map_err(|error| error.to_string())?;
        Self::create_stage(root, stage_uuid, revision, manifest, sources)
    }

    #[cfg(target_os = "linux")]
    pub(super) fn require_private_root(root: &Path) -> Result<(), String> {
        use std::os::unix::fs::MetadataExt;
        let info = fs::symlink_metadata(root).map_err(|_| "capture receipt root unavailable")?;
        if !info.is_dir()
            || info.mode() & 0o7777 != 0o700
            || info.uid() != nix::unistd::geteuid().as_raw()
        {
            return Err("capture receipt root must be private and operator-owned".into());
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    pub(super) fn create_live(
        root: &Path,
        schedule: &Value,
        manifest: &[u8],
        qualification: &[u8],
    ) -> Result<Self, String> {
        Self::require_private_root(root)?;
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
        let sources = archived_sources(manifest)?;
        let archive = Self::create_stage(root, stage_uuid, revision, manifest, sources)?;
        write_once(
            &archive.stage.join("protected-capture-qualification.json"),
            qualification,
        )?;
        sync_directory(&archive.stage).map_err(|error| error.to_string())?;
        Ok(archive)
    }

    fn create_stage(
        root: &Path,
        stage_uuid: &str,
        revision: &str,
        manifest: &[u8],
        sources: Vec<Source>,
    ) -> Result<Self, String> {
        let stage = root.join(stage_uuid);
        new_directory(&stage)?;
        sync_directory(root).map_err(|error| error.to_string())?;
        write_once(&stage.join("source-manifest.json"), manifest)?;
        sync_directory(&stage).map_err(|error| error.to_string())?;
        Ok(Self {
            stage,
            stage_uuid: stage_uuid.into(),
            revision: revision.into(),
            sources,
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

    pub(super) fn write_context(
        &self,
        index: usize,
        context: &CapturedContext,
    ) -> Result<(String, String), String> {
        let source = self
            .sources
            .get(index)
            .ok_or("context source is outside the registered manifest")?;
        let relative_path = format!("context-{:04}.json", index + 1);
        let payload = ContextDocument {
            context: &context.text,
            context_characters: context.characters,
            context_sha256: &context.sha256,
            engine: &source.engine,
            relative_path: &relative_path,
            result_index: source.result_index.as_ref(),
            schema: "coverage-source-context/1",
            source_id: &source.source_id,
            source_url: source.url.as_deref(),
            task_id: &source.task_id,
            title: &source.title,
            truncated: context.truncated,
        };
        let mut bytes = serde_json::to_vec(&payload).map_err(|error| error.to_string())?;
        bytes.push(b'\n');
        write_once(&self.stage.join(&relative_path), &bytes)?;
        sync_directory(&self.stage).map_err(|error| error.to_string())?;
        Ok((relative_path, digest(&bytes)))
    }

    #[cfg(any(target_os = "linux", all(test, unix)))]
    pub(super) fn write_inventory(
        &self,
        state: &Value,
        receipts: &[Value],
    ) -> Result<String, String> {
        if receipts.len() != self.sources.len() {
            return Err("capture inventory does not cover the registered source manifest".into());
        }
        let inventory = Inventory {
            schema: "coverage-source-capture-inventory/1",
            stage: state,
            sources: self
                .sources
                .iter()
                .zip(receipts)
                .map(|(source, receipt)| InventoryRow {
                    task_id: &source.task_id,
                    source_id: &source.source_id,
                    result_index: &source.result_index,
                    url: source.url.as_deref(),
                    title: &source.title,
                    engine: &source.engine,
                    receipt,
                })
                .collect(),
        };
        let encoded = serde_json::to_string(&inventory).map_err(|error| error.to_string())?;
        let mut raw = ssx_json::canonical_json_text(&encoded, ssx_json::JsonProfile::Utf8Compact)
            .map_err(|_| "cannot encode capture inventory")?;
        raw.push(b'\n');
        let pending = self.stage.join("inventory.json.tmp");
        write_once(&pending, &raw)?;
        fs::rename(&pending, self.stage.join("inventory.json"))
            .map_err(|error| error.to_string())?;
        sync_directory(&self.stage).map_err(|error| error.to_string())?;
        Ok(digest(&raw))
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{
        os::unix::fs::PermissionsExt,
        time::{SystemTime, UNIX_EPOCH},
    };

    struct Scratch(PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn capture_archive_context_retains_registered_index_and_exact_bytes() {
        let base = std::env::var_os("SLOPSEARX_TEST_TEMP_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = Scratch(base.join(format!("capture-context-{}-{unique}", std::process::id())));
        let stage_uuid = "f611a79a-9eef-46f4-b211-3d4d394e9e21";
        let manifest = r#"{"candidate_endpoint_sha256":"a","candidate_identity_sha256":"b","cohorts_sha256":"c","protocol_sha256":"d","schema":"coverage-source-capture-manifest/1","source_revision":"e","sources":[{"engine":"wikipedia","result_index":170141183460469231731687303715884105728,"source_id":"one","task_id":"D01","title":"Café","url":"https://example.org/"}],"stage":"development","stage_uuid":"f611a79a-9eef-46f4-b211-3d4d394e9e21"}"#;
        let schedule = json!({
            "source_manifest_sha256": digest(manifest.as_bytes()),
            "stage_uuid": stage_uuid,
            "source_revision": "e".repeat(40),
        });
        let archive = CaptureArchive::create(&root.0, &schedule, manifest.as_bytes()).unwrap();
        let context = CapturedContext::from_markdown("é🦀");
        let (file, pin) = archive.write_context(0, &context).unwrap();
        let file = root.0.join(stage_uuid).join(file);
        let bytes = fs::read(&file).unwrap();
        let expected = format!(
            concat!(
                "{{\"context\":\"é🦀\",\"context_characters\":2,\"context_sha256\":\"{}\",",
                "\"engine\":\"wikipedia\",\"relative_path\":\"context-0001.json\",",
                "\"result_index\":170141183460469231731687303715884105728,",
                "\"schema\":\"coverage-source-context/1\",\"source_id\":\"one\",",
                "\"source_url\":\"https://example.org/\",\"task_id\":\"D01\",",
                "\"title\":\"Café\",\"truncated\":false}}\n"
            ),
            digest("é🦀".as_bytes())
        );
        assert_eq!(bytes, expected.as_bytes());
        assert_eq!(pin, digest(&bytes));
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(archive.write_context(0, &context).is_err());
        assert!(archive.write_context(1, &context).is_err());
        assert_eq!(fs::read(file).unwrap(), bytes);

        let receipt_rows = [json!({"attempted": true, "status": "captured"})];
        let partial = archive
            .write_inventory(&json!({"status": "partial"}), &receipt_rows)
            .unwrap();
        let complete = archive
            .write_inventory(&json!({"status": "complete"}), &receipt_rows)
            .unwrap();
        assert_ne!(partial, complete);
        let inventory_path = root.0.join(stage_uuid).join("inventory.json");
        assert!(!root.0.join(stage_uuid).join("inventory.json.tmp").exists());
        let expected = concat!(
            r#"{"schema":"coverage-source-capture-inventory/1","sources":[{"attempted":true,"#,
            r#""engine":"wikipedia","result_index":170141183460469231731687303715884105728,"#,
            r#""source_id":"one","status":"captured","task_id":"D01","title":"Café","url":"https://example.org/"}],"#,
            r#""status":"complete"}"#,
            "\n"
        );
        assert_eq!(fs::read(&inventory_path).unwrap(), expected.as_bytes());
        assert_eq!(complete, digest(expected.as_bytes()));
        assert_eq!(
            fs::metadata(&inventory_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(
            archive
                .write_inventory(&json!({"status": "partial"}), &[])
                .is_err()
        );
        assert_eq!(fs::read(inventory_path).unwrap(), expected.as_bytes());
    }
}
