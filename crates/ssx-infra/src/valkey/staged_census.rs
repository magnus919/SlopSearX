//! Bounded, read-only staged-operation inventory for one tenant.
//!
//! The staged record namespace uses a truncated tenant hash. A matching key
//! prefix is only a candidate: no record metadata is returned until the
//! canonical `Record` tenant and operation ID reconstruct the exact key.
//! Global ready/running indexes and the per-tenant operation-ID index are
//! reported only by exact member score for those verified records. Aggregate
//! index cardinalities are intentionally omitted because tenant hashes can
//! collide. SCAN is a best-effort sequential observation, not a snapshot.
pub use super::census_support::TtlObservation;
use super::census_support::{digest, opaque_record_id, score, ttl};
use super::{Failure, Read, Valkey, keys};
use serde::Serialize;
use ssx_domain::{StagedSearchId, TenantId, staged::Record};

const SCAN_COUNT: usize = 32;
const MAX_PAGE_KEYS: usize = 128;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StagedCensusPage {
    /// Opaque SHA-256 tenant identity; the source tenant string is omitted.
    pub tenant_id: String,
    /// Cursor returned by this single SCAN call; zero completes the pass.
    pub next_cursor: u64,
    /// Number of canonical tenant records returned on this page.
    pub returned_records: usize,
    /// Opaque identity for the truncated-hash tenant index key.
    pub tenant_index_id: String,
    pub records: Vec<StagedCensusRecord>,
    /// Reads are sequential and may observe concurrent changes.
    pub consistency: &'static str,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StagedCensusRecord {
    /// SHA-256 of `tenant bytes || NUL || operation ID bytes`.
    pub record_id: String,
    /// SHA-256 of the exact authoritative record bytes.
    pub content_sha256: String,
    pub state: String,
    /// Logical expiry carried by the canonical record.
    pub logical_expires_at: f64,
    /// Physical Redis retention observed after identity validation.
    pub physical_ttl: TtlObservation,
    pub lease_key_id: String,
    pub lease_ttl: TtlObservation,
    /// Rebuildable global hints, queried by the exact canonical record key.
    pub ready_score: Option<f64>,
    pub running_score: Option<f64>,
    /// Rebuildable hint in the truncated-hash namespace, queried only for
    /// this verified operation ID; it cannot establish tenant ownership.
    pub tenant_index_score: Option<f64>,
    pub ready_membership_matches_state: bool,
    pub running_membership_matches_state: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "status", content = "record", rename_all = "snake_case")]
pub enum StagedRecordRead {
    Found(StagedCensusRecord),
    Missing,
    Malformed,
}

pub struct StagedCensus<'a> {
    store: &'a Valkey,
    tenant: TenantId,
}

impl<'a> StagedCensus<'a> {
    pub fn new(store: &'a Valkey, tenant: TenantId) -> Self {
        Self { store, tenant }
    }

    /// Read one bounded SCAN page. Invalid or hash-prefix-collision candidates
    /// are omitted without exposing their IDs, values, TTLs, or index rows.
    pub async fn page(&self, cursor: u64) -> Result<StagedCensusPage, Failure> {
        let record_prefix =
            keys::staged("record", &self.tenant, None).ok_or(Failure::InvalidInput)?;
        let exact_prefix = format!("{record_prefix}:");
        let mut scan = redis::cmd("SCAN");
        scan.arg(cursor)
            .arg("MATCH")
            .arg(keys::literal_scan_prefix(&exact_prefix))
            .arg("COUNT")
            .arg(SCAN_COUNT);
        let (next_cursor, names): (u64, Vec<String>) =
            redis::from_redis_value(self.store.execute(scan, false).await?)
                .map_err(|_| Failure::Malformed)?;
        if names.len() > MAX_PAGE_KEYS {
            return Err(Failure::Malformed);
        }

        let mut candidates = std::collections::BTreeSet::new();
        for name in names {
            let Some(id) = name.strip_prefix(&exact_prefix).filter(|id| !id.is_empty()) else {
                continue;
            };
            let Ok(id) = StagedSearchId::new(id) else {
                continue;
            };
            candidates.insert((name, id));
        }

        let mut records = Vec::with_capacity(candidates.len());
        let tenant_index =
            keys::staged("index", &self.tenant, None).ok_or(Failure::InvalidInput)?;
        for (record_key, id) in candidates {
            if let StagedRecordRead::Found(record) = self.record_at(&id, Some(&record_key)).await? {
                records.push(record);
            }
        }

        Ok(StagedCensusPage {
            tenant_id: digest(self.tenant.as_str().as_bytes()),
            next_cursor,
            returned_records: records.len(),
            tenant_index_id: digest(tenant_index.as_bytes()),
            records,
            consistency: "sequential_read_only_not_transactional",
        })
    }

    /// Inspect a known tenant+operation ID while preserving absent and
    /// malformed as distinct outcomes. Malformed records expose no metadata.
    pub async fn record(&self, id: &StagedSearchId) -> Result<StagedRecordRead, Failure> {
        self.record_at(id, None).await
    }

    async fn record_at(
        &self,
        id: &StagedSearchId,
        scanned_key: Option<&str>,
    ) -> Result<StagedRecordRead, Failure> {
        let record_key =
            keys::staged("record", &self.tenant, Some(id.as_str())).ok_or(Failure::InvalidInput)?;
        if scanned_key.is_some_and(|key| key != record_key.as_str()) {
            return Ok(StagedRecordRead::Malformed);
        }
        let raw = match self.store.get(&record_key).await {
            Read::Found(raw) => raw,
            Read::Missing => return Ok(StagedRecordRead::Missing),
            Read::Malformed => return Ok(StagedRecordRead::Malformed),
            Read::Unavailable => return Err(Failure::Unavailable),
            Read::Closed => return Err(Failure::Closed),
        };
        let record = match Record::decode(&raw) {
            Ok(record) => record,
            Err(_) => return Ok(StagedRecordRead::Malformed),
        };
        let operation_id = record.id();
        if record.tenant().as_str() != self.tenant.as_str()
            || operation_id.as_str() != id.as_str()
            || keys::staged("record", &record.tenant(), Some(operation_id.as_str())).as_deref()
                != Some(record_key.as_str())
        {
            return Ok(StagedRecordRead::Malformed);
        }

        // Do not fingerprint or inspect TTLs/indexes until the stored tenant
        // and operation ID have authenticated the exact key.
        let physical_ttl = ttl(self.store, &record_key).await?;
        let lease_key =
            keys::staged("lease", &self.tenant, Some(id.as_str())).ok_or(Failure::InvalidInput)?;
        let lease_ttl = ttl(self.store, &lease_key).await?;
        let ready_score = score(self.store, keys::STAGED_READY, &record_key).await?;
        let running_score = score(self.store, keys::STAGED_RUNNING, &record_key).await?;
        let tenant_index =
            keys::staged("index", &self.tenant, None).ok_or(Failure::InvalidInput)?;
        let tenant_index_score = score(self.store, &tenant_index, id.as_str()).await?;
        let queued = record.state() == "queued";
        let running = record.state() == "running";
        Ok(StagedRecordRead::Found(StagedCensusRecord {
            record_id: opaque_record_id(&self.tenant, id.as_str()),
            content_sha256: digest(&raw),
            state: record.state().to_owned(),
            logical_expires_at: record.expires_at(),
            physical_ttl,
            lease_key_id: digest(lease_key.as_bytes()),
            lease_ttl,
            ready_score,
            running_score,
            tenant_index_score,
            ready_membership_matches_state: ready_score.is_some() == queued,
            running_membership_matches_state: running_score.is_some() == running,
        }))
    }
}
