//! File handoff between a native operator and an independent authority custodian.

use super::{
    capture_schedule::validate_unique_json_keys,
    coverage_collection::FrozenStageClock,
    frozen_pipeline::canonical_line,
    frozen_pools::{sync_directory, write_once},
    private_artifacts::{private_directory, read_pinned_file, read_private_file},
    registered_stage::executable_sha256,
    transport::{digest, is_digest},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::{self, DirBuilder},
    io,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

const CONTROL_LIMIT: usize = 16_384;
const RESPONSE_LIMIT: usize = 65_536;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Control {
    schema: String,
    stage_uuid: String,
    source_revision: String,
    config_sha256: String,
    executable_sha256: String,
    clock_sha256: String,
}

#[derive(Clone, Copy)]
pub(super) enum Scope {
    Acquisition,
    SavedImport,
    LateRegistration,
    Capture,
    ReferenceClosure,
    Selector,
    Answer,
}

impl Scope {
    fn name(self) -> &'static str {
        match self {
            Self::Acquisition => "acquisition",
            Self::SavedImport => "saved-corpus-import",
            Self::LateRegistration => "late-registration",
            Self::Capture => "source-capture",
            Self::ReferenceClosure => "reference-closure",
            Self::Selector => "selector",
            Self::Answer => "answer-execution",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Response {
    schema: String,
    scope: String,
    stage_uuid: String,
    request_sha256: String,
    artifacts: BTreeMap<String, String>,
}

pub(super) struct GrantedArtifacts {
    pub(super) directory: PathBuf,
    pub(super) response_sha256: String,
    artifacts: BTreeMap<String, String>,
}

impl GrantedArtifacts {
    pub(super) fn pin(&self, name: &str) -> Result<&str, String> {
        self.artifacts
            .get(name)
            .map(String::as_str)
            .ok_or_else(|| format!("independent artifact pin missing: {name}"))
    }

    pub(super) fn read(&self, name: &str, limit: usize) -> Result<Vec<u8>, String> {
        read_pinned_file(&self.directory.join(name), self.pin(name)?, limit, true)
    }
}

pub(super) struct Authority {
    control: Control,
    root: PathBuf,
    clock: Arc<FrozenStageClock>,
    pub(super) clock_document: Value,
}

fn canonical_json(raw: &[u8]) -> Result<Value, String> {
    validate_unique_json_keys(raw).map_err(|_| "authority handoff has duplicate JSON keys")?;
    let value: Value = serde_json::from_slice(raw).map_err(|_| "authority handoff JSON invalid")?;
    let canonical = ssx_json::canonical_json_text(
        std::str::from_utf8(raw).map_err(|_| "authority handoff UTF-8 invalid")?,
        ssx_json::JsonProfile::Utf8Compact,
    )
    .map_err(|_| "authority handoff JSON invalid")?;
    if raw.strip_suffix(b"\n") != Some(canonical.as_slice()) {
        return Err("authority handoff JSON is not canonical".into());
    }
    Ok(value)
}

pub(super) fn absolute_private_directory(path: &Path) -> Result<(), String> {
    if !path.is_absolute() || !fs::canonicalize(path).is_ok_and(|actual| actual == path) {
        return Err("operator handoff requires an absolute symlink-free directory".into());
    }
    private_directory(path)
}

pub(super) fn create_private_directory(path: &Path) -> Result<(), String> {
    let parent = path.parent().ok_or("operator directory has no parent")?;
    absolute_private_directory(parent)?;
    DirBuilder::new()
        .mode(0o700)
        .create(path)
        .map_err(|error| format!("cannot claim fresh operator directory: {error}"))?;
    sync_directory(parent).map_err(|error| error.to_string())
}

pub(super) fn publish_document(root: &Path, name: &str, document: &[u8]) -> Result<(), String> {
    let pending = root.join(format!(".{name}.pending"));
    write_once(&pending, document)?;
    let published = fs::hard_link(&pending, root.join(name));
    fs::remove_file(pending).map_err(|error| error.to_string())?;
    published.map_err(|error| format!("cannot exclusively publish operator artifact: {error}"))?;
    sync_directory(root).map_err(|error| error.to_string())
}

fn verify_response(
    raw: &[u8],
    stage_uuid: &str,
    scope: &str,
    request_pin: &str,
    files: &[&str],
) -> Result<Response, String> {
    if raw.len() > RESPONSE_LIMIT {
        return Err("independent authority response exceeds byte limit".into());
    }
    let response: Response = serde_json::from_value(canonical_json(raw)?)
        .map_err(|_| "independent response shape invalid")?;
    if response.schema != "coverage-native-operator-response/1"
        || response.stage_uuid != stage_uuid
        || response.scope != scope
        || response.request_sha256 != request_pin
        || response.artifacts.len() != files.len()
        || files.iter().any(|name| {
            !response
                .artifacts
                .get(*name)
                .is_some_and(|pin| is_digest(pin))
        })
    {
        return Err("independent authority response does not bind the exact phase request".into());
    }
    Ok(response)
}

impl Authority {
    pub(super) fn read(
        root: &Path,
        pin: &str,
        stage_uuid: &str,
        revision: &str,
        config_pin: &str,
    ) -> Result<Self, String> {
        absolute_private_directory(root)?;
        let control_raw = read_pinned_file(&root.join("operator.json"), pin, CONTROL_LIMIT, true)?;
        let control: Control = serde_json::from_value(canonical_json(&control_raw)?)
            .map_err(|_| "native operator authority input shape invalid")?;
        if control.schema != "coverage-native-operator-control/1"
            || control.stage_uuid != stage_uuid
            || control.source_revision != revision
            || control.config_sha256 != config_pin
            || control.executable_sha256 != executable_sha256()?
        {
            return Err("independent native operator control binding mismatch".into());
        }
        let raw = read_pinned_file(
            &root.join("clock.json"),
            &control.clock_sha256,
            CONTROL_LIMIT,
            true,
        )?;
        let clock = FrozenStageClock::from_pinned_bytes(&raw, &control.clock_sha256)?;
        let authority = Self {
            control,
            root: root.to_path_buf(),
            clock: Arc::new(clock),
            clock_document: serde_json::from_slice(&raw)
                .map_err(|_| "operator clock JSON invalid")?,
        };
        authority.remaining()?;
        Ok(authority)
    }

    pub(super) fn remaining(&self) -> Result<Duration, String> {
        self.clock.dispatch_remaining().map_err(str::to_owned)
    }

    pub(super) fn acquisition_windows(
        &self,
    ) -> (
        super::acquisition_guard::StageTimeBudget,
        super::acquisition_guard::StageTimeBudget,
    ) {
        let dispatch = self.clock.clone();
        let finalization = self.clock.clone();
        (
            Arc::new(move || dispatch.dispatch_remaining()),
            Arc::new(move || finalization.finalization_remaining()),
        )
    }

    pub(super) fn clock_sha256(&self) -> &str {
        &self.control.clock_sha256
    }

    pub(super) fn executable_sha256(&self) -> &str {
        &self.control.executable_sha256
    }

    pub(super) async fn request(
        &self,
        outbound: &Path,
        scope: Scope,
        bindings: Value,
        files: &[&str],
    ) -> Result<GrantedArtifacts, String> {
        let scope = scope.name();
        self.remaining()?;
        let request = canonical_line(&json!({
            "schema": "coverage-native-operator-request/1",
            "scope": scope,
            "stage_uuid": self.control.stage_uuid,
            "source_revision": self.control.source_revision,
            "config_sha256": self.control.config_sha256,
            "executable_sha256": self.control.executable_sha256,
            "clock_sha256": self.control.clock_sha256,
            "bindings": bindings,
        }))?;
        publish_document(outbound, &format!("{scope}.request.json"), &request)?;
        let request_pin = digest(&request);
        let directory = self.root.join(scope);
        let response_sha256 = loop {
            let remaining = self.remaining()?;
            match fs::symlink_metadata(&directory) {
                Ok(_) => private_directory(&directory)?,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    tokio::time::sleep(remaining.min(Duration::from_millis(100))).await;
                    continue;
                }
                Err(_) => return Err("cannot inspect independent response directory".into()),
            }
            let pin = directory.join("response.sha256");
            match fs::symlink_metadata(&pin) {
                Ok(_) => {
                    let raw = read_private_file(&pin, 65, true)?;
                    let text = std::str::from_utf8(&raw)
                        .ok()
                        .and_then(|text| text.strip_suffix('\n'))
                        .filter(|pin| is_digest(pin))
                        .ok_or("independent authority response pin invalid")?;
                    break text.to_owned();
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    tokio::time::sleep(remaining.min(Duration::from_millis(100))).await;
                }
                Err(_) => return Err("cannot inspect independent response pin".into()),
            }
        };
        let raw = read_pinned_file(
            &directory.join("response.json"),
            &response_sha256,
            RESPONSE_LIMIT,
            true,
        )?;
        let response = verify_response(&raw, &self.control.stage_uuid, scope, &request_pin, files)?;
        Ok(GrantedArtifacts {
            directory,
            response_sha256,
            artifacts: response.artifacts,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn independent_authority_response_binds_exact_ordered_phase_request() {
        let request = digest(b"exact phase request");
        let response = json!({
            "schema":"coverage-native-operator-response/1",
            "scope":"late-registration",
            "stage_uuid":"expected-stage",
            "request_sha256":request,
            "artifacts":{"registration.json":digest(b"independent registration")},
        });
        let verify = |raw: &[u8]| {
            verify_response(
                raw,
                "expected-stage",
                "late-registration",
                &request,
                &["registration.json"],
            )
        };
        let valid = canonical_line(&response).unwrap();
        assert!(verify(&valid).is_ok());
        assert!(verify(valid.strip_suffix(b"\n").unwrap()).is_err());
        assert!(verify(&vec![b' '; RESPONSE_LIMIT + 1]).is_err());
        for (field, value) in [
            ("stage_uuid", json!("stale-stage")),
            ("scope", json!("source-capture")),
            ("request_sha256", json!(digest(b"another phase request"))),
            ("unknown", json!(true)),
            ("artifacts", json!({})),
            ("artifacts", json!({"registration.json":"invalid"})),
            (
                "artifacts",
                json!({"registration.json":digest(b"a"),"other.json":digest(b"b")}),
            ),
        ] {
            let mut mutation = response.clone();
            mutation[field] = value;
            assert!(
                verify(&canonical_line(&mutation).unwrap()).is_err(),
                "{field}"
            );
        }
        let duplicate = String::from_utf8(valid).unwrap().replacen(
            "\"stage_uuid\":\"expected-stage\"",
            "\"stage_uuid\":\"stale-stage\",\"stage_uuid\":\"expected-stage\"",
            1,
        );
        assert!(verify(duplicate.as_bytes()).is_err());
    }
}
