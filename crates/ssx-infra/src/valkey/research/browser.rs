//! Atomic browser action admission. The existing research worker owns execution.
use super::{Error, RETENTION, ResearchStore};
use crate::valkey::{Failure, keys};
use sha2::{Digest, Sha256};
use ssx_domain::{
    FiniteF64, JobId, WallClockTimestamp,
    research::{ResearchJob, ResearchQuery},
};

#[derive(Clone, Copy)]
pub(crate) enum BrowserResearchAction {
    Cancel,
    Retry,
}

impl BrowserResearchAction {
    fn name(self) -> &'static str {
        match self {
            Self::Cancel => "cancel",
            Self::Retry => "retry",
        }
    }
}

pub(crate) struct BrowserResearchSnapshot {
    pub job: Box<ResearchJob>,
    raw: Vec<u8>,
    marker: Option<Vec<u8>>,
}

#[derive(Clone, Copy)]
pub(crate) struct BrowserResearchCommand<'a> {
    pub id: &'a JobId,
    pub action: BrowserResearchAction,
    pub revision: u64,
    pub principal: &'a str,
    pub idempotency: &'a str,
}

pub(crate) enum BrowserResearchAdmission {
    Accepted,
    Drifted,
}

fn hash(parts: &[&[u8]]) -> sha2::digest::Output<Sha256> {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part);
    }
    hash.finalize()
}

impl BrowserResearchSnapshot {
    pub fn revision(&self) -> u64 {
        let revision = hash(&[&self.raw, self.marker.as_deref().unwrap_or_default()]);
        u64::from_be_bytes(revision[..8].try_into().expect("eight digest bytes"))
    }

    pub fn can_cancel(&self, now: WallClockTimestamp) -> bool {
        !self.job.cancel_requested
            && self.job.deadline.get() > now.seconds()
            && matches!(self.job.state.as_str(), "queued" | "running")
    }

    pub fn can_retry(&self, now: WallClockTimestamp) -> bool {
        if self.job.caller_completed
            || self.job.cancel_requested
            || self.job.deadline.get() <= now.seconds()
            || matches!(self.job.state.as_str(), "cancelled" | "expired")
            || !self.job.queries.iter().any(ResearchQuery::retryable)
        {
            return false;
        }
        let mut job = self.job.as_ref().clone();
        job.normalize_legacy_evidence();
        if job
            .initialize_budget(super::NATIVE_RESEARCH_CEILINGS)
            .is_err()
        {
            return false;
        }
        let budget = job.budget_summary();
        budget.remaining["attempts"] > 0
            && budget.remaining["results"] > 0
            && job
                .queries
                .iter()
                .find(|q| q.state == "pending" || q.retryable())
                .is_some_and(|q| {
                    let engines = q.engines.len() as u64;
                    engines <= budget.limits["engines_per_query"]
                        && engines <= budget.remaining["engine_attempts"]
                })
    }
}

impl ResearchStore {
    pub(crate) async fn browser_snapshot(
        &self,
        id: &JobId,
    ) -> Result<BrowserResearchSnapshot, Error> {
        let (raw, mut job) = self.raw(id).await?;
        let marker = self.merge_cancel(&mut job).await?;
        Ok(BrowserResearchSnapshot {
            job: Box::new(job),
            raw,
            marker,
        })
    }

    /// The form is eligible only when Valkey confirms there is no live lease.
    /// Keep the submit-time lease check in the action transaction for races.
    pub(crate) async fn browser_retry_unleased(&self, id: &JobId) -> bool {
        let mut query = redis::cmd("EXISTS");
        query.arg(self.key("lease", id.as_str()));
        matches!(
            self.store.execute(query, false).await,
            Ok(redis::Value::Int(0))
        )
    }

    pub(crate) async fn browser_mutate(
        &self,
        observed: &BrowserResearchSnapshot,
        command: BrowserResearchCommand<'_>,
        now: WallClockTimestamp,
    ) -> Result<BrowserResearchAdmission, Error> {
        let revision_matches = command.revision == observed.revision();
        let mut next = String::new();
        let operation = match command.action {
            BrowserResearchAction::Cancel if revision_matches && observed.can_cancel(now) => {
                "cancel"
            }
            BrowserResearchAction::Retry if revision_matches && observed.can_retry(now) => {
                let mut job = observed.job.as_ref().clone();
                job.normalize_legacy_evidence();
                job.initialize_budget(super::NATIVE_RESEARCH_CEILINGS)?;
                job.reset_retryable_queries();
                job.state = "queued".into();
                job.owner_id = None;
                job.lease_token = None;
                job.lease_expires_at = FiniteF64::default();
                job.stop_reason = None;
                observed.job.validate_transition(&job)?;
                next =
                    ssx_json::to_string(&job.to_payload()?).map_err(|_| Failure::InvalidInput)?;
                "retry"
            }
            // Give an existing successful receipt a chance to match, even after
            // a worker changes revision, finishes, or reaches the deadline.
            _ => "",
        };
        let id = command.id.as_str();
        let action = command.action.name();
        let receipt = hash(&[
            self.tenant.as_str().as_bytes(),
            command.principal.as_bytes(),
            action.as_bytes(),
            command.idempotency.as_bytes(),
        ]);
        let digest = hash(&[id.as_bytes(), &command.revision.to_be_bytes()]);
        let receipt_key = format!(
            "mcp:browser-research-action:v1:{}",
            crate::browser_identity::hex(&receipt)
        );
        let mut lua = redis::cmd("EVAL");
        lua.arg(include_str!("../research_scripts/browser_action.lua"))
            .arg(6)
            .arg(self.key("job", id))
            .arg(self.key("cancel", id))
            .arg(self.key("lease", id))
            .arg(receipt_key)
            .arg(keys::research_ready(&self.tenant))
            .arg(keys::RESEARCH_READY_TENANTS)
            .arg(observed.raw.as_slice())
            .arg(observed.marker.as_deref().unwrap_or_default())
            .arg(&digest[..])
            .arg(operation)
            .arg(observed.job.deadline.get())
            .arg(RETENTION.get())
            .arg(next)
            .arg(id)
            .arg(self.tenant.as_str());
        match self.store.execute(lua, !operation.is_empty()).await? {
            redis::Value::Int(0 | 1) => Ok(BrowserResearchAdmission::Accepted),
            redis::Value::Int(-1) => Err(Error::Conflict),
            redis::Value::Int(-2) => Err(Error::Missing),
            redis::Value::Int(-4) => Ok(BrowserResearchAdmission::Drifted),
            _ => Err(Failure::Malformed.into()),
        }
    }
}
