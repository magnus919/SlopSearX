//! Atomically fence the staged record and selected snapshot during research admission.
use super::{Error, IDEMPOTENT_CREATE_V2, RETENTION, ResearchStore};
use crate::valkey::{
    Failure, Read, keys,
    scripts::{Reply, Script},
};
use sha2::{Digest, Sha256};
use ssx_application::composition::ResolvedSource;
use ssx_domain::{
    JobId, SnapshotId, StagedSearchId, WallClockTimestamp, research::ResearchJob, staged::Record,
    storage,
};

pub(crate) struct BrowserStagedSource {
    pub record: Record,
    raw: Vec<u8>,
}

impl BrowserStagedSource {
    pub fn revision(&self) -> u64 {
        let digest = Sha256::digest(&self.raw);
        u64::from_be_bytes(digest[..8].try_into().expect("eight digest bytes"))
    }

    fn selection(&self) -> Option<Selection<'_>> {
        let record = self.record.value();
        let id = record["selected_result_attempt_id"]
            .as_str()
            .filter(|id| !id.is_empty())?;
        let (stage, attempt) = record["stages"].as_array()?.iter().find_map(|stage| {
            stage["attempts"]
                .as_array()?
                .iter()
                .find(|attempt| attempt["attempt_id"].as_str() == Some(id))
                .map(|attempt| (stage, attempt))
        })?;
        Some(Selection {
            id,
            cursor: attempt["cursor"]
                .as_str()
                .filter(|cursor| !cursor.is_empty())?,
            attempt,
            engines: stage["scope"]["selected_engines"].as_array()?,
        })
    }
}

struct Selection<'a> {
    id: &'a str,
    cursor: &'a str,
    attempt: &'a ssx_json::Value,
    engines: &'a [ssx_json::Value],
}

pub(crate) struct BrowserCompositionFence {
    staged: BrowserStagedSource,
    snapshot_id: SnapshotId,
    snapshot_raw: Vec<u8>,
    snapshot_expiry: Option<f64>,
    snapshot_query_id: String,
    snapshot_query: String,
    snapshot_count: usize,
    pub submitted_revision: u64,
}

impl BrowserCompositionFence {
    pub fn snapshot_digest(&self) -> String {
        crate::browser_identity::hex(&Sha256::digest(&self.snapshot_raw))
    }

    pub fn matches(&self, source: &ResolvedSource) -> bool {
        let Some(selection) = self.staged.selection() else {
            return false;
        };
        source.artifact.id() == self.staged.record.id().as_str()
            && source.details["selected_attempt_id"].as_str() == Some(selection.id)
            && source.details["selected_snapshot"].as_str() == Some(selection.cursor)
            && source.details["query_id"].as_str() == Some(self.snapshot_query_id.as_str())
            && source.details["result_count"].as_u64() == Some(self.snapshot_count as u64)
            && source.query.as_deref() == Some(self.snapshot_query.as_str())
    }
}

fn required_raw(raw: Read<Vec<u8>>) -> Result<Vec<u8>, Error> {
    match raw {
        Read::Found(bytes) => Ok(bytes),
        Read::Missing => Err(Error::Missing),
        Read::Unavailable => Err(Failure::Unavailable.into()),
        Read::Malformed => Err(Failure::Malformed.into()),
        Read::Closed => Err(Failure::Closed.into()),
    }
}

impl ResearchStore {
    pub(crate) async fn browser_staged_source(
        &self,
        id: &StagedSearchId,
        now: WallClockTimestamp,
    ) -> Result<BrowserStagedSource, Error> {
        let key =
            keys::staged("record", &self.tenant, Some(id.as_str())).expect("fixed staged key kind");
        let raw = required_raw(self.store.get(&key).await)?;
        let record =
            Record::from_value(ssx_json::from_slice(&raw).map_err(|_| Failure::Malformed)?)
                .map_err(|_| Failure::Malformed)?;
        if record.id() != *id || record.tenant() != self.tenant {
            return Err(Failure::Malformed.into());
        }
        if now.seconds() >= record.expires_at() {
            return Err(Error::Expired);
        }
        Ok(BrowserStagedSource { record, raw })
    }

    pub(crate) async fn browser_composition_fence(
        &self,
        staged: BrowserStagedSource,
        submitted_revision: u64,
        now: WallClockTimestamp,
    ) -> Result<BrowserCompositionFence, Error> {
        let selection = staged.selection().ok_or(Error::Conflict)?;
        let snapshot_id = SnapshotId::new(selection.cursor).map_err(|_| Failure::Malformed)?;
        let snapshot_raw = required_raw(
            self.store
                .get(&keys::snapshot(&self.tenant, snapshot_id.as_str()))
                .await,
        )?;
        let snapshot = storage::snapshot::decode(
            ssx_json::from_slice(&snapshot_raw).map_err(|_| Failure::Malformed)?,
        )
        .map_err(|_| Failure::Malformed)?;
        let scope = &snapshot.scope().selected_engines;
        if snapshot.id() != &snapshot_id
            || snapshot.tenant() != &self.tenant
            || selection.attempt["query_id"].as_str() != Some(snapshot.query_id().as_str())
            || scope.is_empty()
            || !scope.iter().all(|engine| {
                selection
                    .engines
                    .iter()
                    .any(|allowed| allowed.as_str() == Some(engine))
            })
        {
            return Err(Failure::Malformed.into());
        }
        let snapshot_expiry = snapshot
            .expires_at()
            .map(|expiry| expiry.timestamp().seconds());
        if snapshot_expiry.is_some_and(|expiry| now.seconds() > expiry) {
            return Err(Error::Expired);
        }
        Ok(BrowserCompositionFence {
            staged,
            snapshot_id,
            snapshot_raw,
            snapshot_expiry,
            snapshot_query_id: snapshot.query_id().to_string(),
            snapshot_query: snapshot.query().into(),
            snapshot_count: snapshot.results().len(),
            submitted_revision,
        })
    }

    pub(crate) async fn create_browser_composed(
        &self,
        job: &ResearchJob,
        fence: &BrowserCompositionFence,
    ) -> Result<(ResearchJob, bool), Error> {
        self.validate(job)?;
        if job.owner_id.is_some() || job.lease_token.is_some() {
            return Err(Failure::InvalidInput.into());
        }
        let idem = job
            .idempotency_key
            .as_deref()
            .filter(|key| !key.is_empty())
            .ok_or(Failure::InvalidInput)?;
        let stage_id = fence.staged.record.id();
        let script = format!(
            "{}{IDEMPOTENT_CREATE_V2}",
            include_str!("../research_scripts/browser_compose_fence.lua")
        );
        let mut command = redis::cmd("EVAL");
        command
            .arg(script)
            .arg(5)
            .arg(keys::research_idempotency_v2(&self.tenant, idem))
            .arg(self.key("job", &job.job_id))
            .arg(self.key("idem", idem))
            .arg(
                keys::staged("record", &self.tenant, Some(stage_id.as_str()))
                    .expect("fixed staged key kind"),
            )
            .arg(keys::snapshot(&self.tenant, fence.snapshot_id.as_str()))
            .arg(RETENTION.get())
            .arg(ssx_json::to_string(&job.to_payload()?).map_err(|_| Failure::InvalidInput)?)
            .arg(
                ssx_json::to_string(&ssx_json::json!({"job_id":job.job_id}))
                    .map_err(|_| Failure::InvalidInput)?,
            )
            .arg(&job.job_id)
            .arg(self.key("job", ""))
            .arg(self.tenant.as_str())
            .arg(idem)
            .arg(fence.staged.raw.as_slice())
            .arg(fence.snapshot_raw.as_slice())
            .arg(fence.staged.record.expires_at())
            .arg(
                fence
                    .snapshot_expiry
                    .map(|value| value.to_string())
                    .unwrap_or_default(),
            )
            .arg(if fence.submitted_revision == fence.staged.revision() {
                "1"
            } else {
                "0"
            });
        let raw = self.store.execute(command, true).await?;
        match raw {
            redis::Value::Array(ref fields) => match fields.first() {
                Some(redis::Value::Int(-3)) => return Err(Error::Missing),
                Some(redis::Value::Int(-4 | -2)) => return Err(Error::Conflict),
                _ => (),
            },
            _ => return Err(Failure::Malformed.into()),
        }
        let Reply::ResearchCreated { created, job_id } =
            Script::ResearchIdempotentCreate.decode(raw)?
        else {
            return Err(Failure::Malformed.into());
        };
        let (_, accepted) = self.raw(&JobId::new(job_id)?).await?;
        Ok((accepted, created))
    }
}
