//! Durable, offline pool snapshots for a registered acquisition replay.
use super::{
    acquisition_archive::AcquisitionArchive, acquisition_authority::ADMISSION_NAME,
    transport::digest,
};
use serde_json::{Value, json};
use ssx_application::normalise_url;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::{
    collections::BTreeSet,
    fs::{self, DirBuilder, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

pub(super) const AVAILABILITY_NAME: &str = "engine-availability.json";
pub(super) const INDEX_NAME: &str = "frozen-replay-pool-index.json";
const INDEX_STAGING_NAME: &str = ".frozen-replay-pool-index.pending";
pub(super) const MAX_SNAPSHOT_BYTES: usize = 64_000_000;
pub(super) const INDEX_SCHEMA: &str = "slopsearx-coverage-frozen-replay-index/1";
pub(super) const POOL_SCHEMA: &str = "slopsearx-coverage-frozen-replay-pool/1";

pub(super) struct FrozenPools {
    root: PathBuf,
    manifest: Value,
    rows: Vec<Value>,
    archive: Arc<AcquisitionArchive>,
    admission_sha256: Option<String>,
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

pub(super) fn pool_status(operation: &Value) -> &'static str {
    if pool_eligible(operation) {
        "complete"
    } else {
        "inconclusive"
    }
}

fn pool_eligible(operation: &Value) -> bool {
    let response = &operation["canonical_response"];
    if response["query"] != operation["query"]
        || response["scope"]["selected_engines"] != operation["engines"]
        || response["ranking_explanation"] != "tier_then_cross_engine_presence"
        || response["deadline_exceeded"] != false
        || operation["replay"]["denied_requests"] != 0
        || !operation["replay"]["unused_scenario_ids"]
            .as_array()
            .is_some_and(Vec::is_empty)
    {
        return false;
    }
    let (Some(engines), Some(outcomes), Some(reasons), Some(results)) = (
        operation["engines"].as_array(),
        response["engine_outcomes"].as_array(),
        operation["failure_reasons"].as_array(),
        response["results"].as_array(),
    ) else {
        return false;
    };
    let mut seen = BTreeSet::new();
    let mut expected_reasons = Vec::new();
    for outcome in outcomes {
        let (Some(engine), Some(status)) = (outcome["engine"].as_str(), outcome["status"].as_str())
        else {
            return false;
        };
        if !seen.insert(engine) {
            return false;
        }
        match status {
            "ok" => {}
            "rate_limited" | "timeout" | "unavailable" => {
                expected_reasons.push(json!(format!("engine_failure:{engine}:{status}")));
            }
            _ => return false,
        }
    }
    if seen.len() != engines.len()
        || !seen
            .iter()
            .all(|engine| engines.iter().any(|selected| selected == *engine))
        || reasons.len() != expected_reasons.len()
        || !expected_reasons
            .iter()
            .all(|reason| reasons.contains(reason))
    {
        return false;
    }
    match operation["kind"].as_str() {
        Some("research") if operation["band_valid"] == true => match operation["band"].as_str() {
            Some("research_le_40") => (1..=40).contains(&results.len()),
            Some("research_41_80") => (41..=80).contains(&results.len()),
            _ => false,
        },
        Some("navigation") if operation["target_found_at_rank1"] == true => results
            .first()
            .and_then(|result| result["url"].as_str())
            .zip(operation["target_url"].as_str())
            .is_some_and(|(url, target)| normalise_url(url) == normalise_url(target)),
        _ => false,
    }
}

pub(super) fn availability_row(operation: &Value) -> Result<Value, String> {
    let response = &operation["canonical_response"];
    let mut engines = Vec::new();
    if !response.is_null() {
        let outcomes = response["engine_outcomes"]
            .as_array()
            .ok_or("frozen replay response missing engine outcomes")?;
        engines.reserve(outcomes.len());
        for outcome in outcomes {
            let (Some(engine), Some(status), Some(result_count)) = (
                outcome["engine"].as_str(),
                outcome["status"].as_str(),
                outcome["result_count"].as_u64(),
            ) else {
                return Err("invalid frozen replay engine outcome".into());
            };
            engines.push(json!({"engine": engine, "status": status, "result_count": result_count}));
        }
    }
    Ok(json!({"operation_id": operation["operation_id"], "engines": engines}))
}

pub(super) fn availability_document(stage_uuid: &Value, operations: Vec<Value>) -> Value {
    json!({
        "schema": "coverage-engine-availability/1",
        "stage_uuid": stage_uuid,
        "operations": operations,
    })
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
            archive: Arc::new(AcquisitionArchive::create(root)?),
            admission_sha256: None,
        })
    }

    pub(super) fn write_admission(&mut self, receipt: &Value) -> Result<(), String> {
        let bytes = document(receipt)?;
        write_once(&self.root.join(ADMISSION_NAME), &bytes)?;
        sync_directory(&self.root).map_err(|error| error.to_string())?;
        self.admission_sha256 = Some(digest(&bytes));
        Ok(())
    }

    pub(super) fn archive(&self) -> Arc<AcquisitionArchive> {
        self.archive.clone()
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
            "pool_status": pool_status(operation),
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
        let operations = stage["operations"]
            .as_array()
            .filter(|operations| operations.len() == self.rows.len())
            .ok_or("frozen replay operation inventory is incomplete")?;
        let admitted = stage["admitted_replay_requests"]
            .as_u64()
            .ok_or("invalid replay admission count")?;
        let admitted = usize::try_from(admitted).map_err(|_| "invalid replay admission count")?;
        let attempts = self.archive.inventory(admitted)?;
        let availability = operations
            .iter()
            .map(availability_row)
            .collect::<Result<_, _>>()?;
        let availability = document(&availability_document(&stage["stage_uuid"], availability))?;
        let mut index = json!({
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
            "http_attempt_archive": attempts,
            "availability_sha256": digest(&availability),
        });
        if let Some(pin) = self.admission_sha256 {
            index["admission_sha256"] = json!(pin);
        }
        let bytes = document(&index)?;
        write_once(&self.root.join(AVAILABILITY_NAME), &availability)?;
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
pub(super) mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static SCRATCH_SEQUENCE: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn eligibility_checks_partial_outcomes_and_replay_integrity_independently() {
        let mut operation = json!({
            "kind": "research",
            "query": "dependency updates",
            "engines": ["github", "openalex"],
            "band": "research_le_40",
            "band_valid": true,
            "status": "inconclusive",
            "failure_reasons": ["engine_failure:openalex:rate_limited"],
            "replay": {"denied_requests": 0, "unused_scenario_ids": []},
            "canonical_response": {
                "query": "dependency updates",
                "scope": {"selected_engines": ["github", "openalex"]},
                "ranking_explanation": "tier_then_cross_engine_presence",
                "deadline_exceeded": false,
                "engine_outcomes": [
                    {"engine": "github", "status": "ok", "result_count": 1, "latency_ms": 4},
                    {"engine": "openalex", "status": "rate_limited", "result_count": 0}
                ],
                "results": [{"url": "https://github.com/sample/project"}]
            }
        });
        assert_eq!(pool_status(&operation), "complete");
        operation["operation_id"] = json!("C-R01");
        assert_eq!(
            availability_row(&operation).unwrap(),
            json!({
                "operation_id": "C-R01",
                "engines": [
                    {"engine": "github", "status": "ok", "result_count": 1},
                    {"engine": "openalex", "status": "rate_limited", "result_count": 0}
                ]
            })
        );
        assert_eq!(
            availability_row(&json!({"operation_id": "C-R02", "canonical_response": null}))
                .unwrap(),
            json!({"operation_id": "C-R02", "engines": []})
        );
        let mut invalid = operation.clone();
        invalid["replay"]["denied_requests"] = json!(1);
        assert_eq!(pool_status(&invalid), "inconclusive");
        invalid = operation.clone();
        invalid["canonical_response"]["engine_outcomes"][1]["engine"] = json!("github");
        assert_eq!(pool_status(&invalid), "inconclusive");
        invalid = operation.clone();
        invalid["canonical_response"]["results"] = json!([]);
        assert_eq!(pool_status(&invalid), "inconclusive");
        operation["canonical_response"]["engine_outcomes"][1]["status"] = json!("blocked");
        operation["failure_reasons"] = json!(["engine_failure:openalex:blocked"]);
        assert_eq!(pool_status(&operation), "inconclusive");
    }

    pub(in super::super) struct Scratch(pub(in super::super) PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    pub(in super::super) fn scratch() -> Scratch {
        let root = std::env::var_os("SLOPSEARX_TEST_TEMP_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let sequence = SCRATCH_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        Scratch(root.join(format!(
            "ssx-frozen-index-test-{}-{nonce}-{sequence}",
            std::process::id()
        )))
    }

    #[test]
    fn expired_evidence_window_cannot_publish_staged_index() {
        let root = scratch();
        let pools = FrozenPools::create(&root.0, b"{}", b"{}").unwrap();
        let stage = json!({"operations": [], "admitted_replay_requests": 0});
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

    #[test]
    fn overflowed_attempt_archive_cannot_publish_frozen_index() {
        use super::super::{
            acquisition::STAGE_CAP, acquisition_archive::TerminalAttempt, transport::Engine,
        };
        use ssx_infra::http::Request;

        let root = scratch();
        let pools = FrozenPools::create(&root.0, b"{}", b"{}").unwrap();
        let archive = pools.archive();
        let request =
            Request::get("https://api.github.com/search/repositories?q=receipt-fixture").unwrap();
        for expected in 1..=STAGE_CAP {
            let sequence = archive
                .start("C-R01", Engine::Github, &request, 128)
                .unwrap();
            assert_eq!(sequence, expected);
            archive
                .finish(
                    sequence,
                    TerminalAttempt {
                        dispatched: true,
                        outcome: "timeout",
                        response_status: None,
                        response_bytes: 0,
                        response_sha256: None,
                    },
                )
                .unwrap();
        }
        assert!(archive.inventory(STAGE_CAP).is_ok());
        assert_eq!(
            archive.start("C-R01", Engine::Github, &request, 128),
            Err("acquisition HTTP attempt archive limit exceeded".into())
        );

        let stage = json!({"operations": [], "admitted_replay_requests": STAGE_CAP});
        assert_eq!(
            pools.publish(&stage, || panic!("incomplete archive reached publication")),
            Err("acquisition HTTP attempt archive is incomplete".into())
        );
        assert!(!root.0.join(INDEX_STAGING_NAME).exists());
        assert!(!root.0.join(INDEX_NAME).exists());
    }
}
