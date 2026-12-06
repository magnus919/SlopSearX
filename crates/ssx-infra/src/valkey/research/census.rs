//! Bounded, read-only reconciliation view for one tenant's research records.
//!
//! Each call consumes exactly one SCAN cursor page (`COUNT 32`, with a hard
//! ceiling of 128 returned keys) and reads only the matching tenant's job,
//! lease, cancellation, idempotency, ready, and recent records. SCAN COUNT is
//! a hint; an oversized response fails closed without returning a cursor. The
//! cursor is not persisted. Concurrent writes can make adjacent pages repeat
//! or omit keys, so callers deduplicate by `record_id` and repeat a full pass
//! before treating it as a stable reconciliation. Nothing is repaired here.
use super::{Error, Failure, Read, ResearchStore};
use crate::valkey::keys;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use ssx_domain::{JobId, TenantId};

const SCAN_COUNT: usize = 32;
const MAX_PAGE_KEYS: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "state", content = "milliseconds", rename_all = "snake_case")]
pub enum TtlObservation {
    Missing,
    Persistent,
    ExpiresInMs(u64),
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ResearchCensusPage {
    /// Opaque SHA-256 tenant identity; the source tenant string is omitted.
    pub tenant_id: String,
    /// The next Valkey SCAN cursor. Zero marks the end of this pass.
    pub next_cursor: u64,
    /// Number of distinct keys returned by this SCAN page.
    pub returned_records: usize,
    /// Ready and recent indexes are derived hints, never job authority.
    pub ready_index_members: u64,
    pub ready_index_id: String,
    pub ready_index_ttl: TtlObservation,
    pub recent_index_members: u64,
    pub recent_index_id: String,
    pub recent_index_ttl: TtlObservation,
    pub tenant_rotation_index_id: String,
    pub tenant_rotation_index_ttl: TtlObservation,
    pub tenant_rotation_score: Option<f64>,
    pub records: Vec<ResearchCensusRecord>,
    /// These reads are sequential and read-only, not a transactional snapshot.
    pub consistency: &'static str,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ResearchCensusRecord {
    /// SHA-256 of `tenant bytes || NUL || job ID bytes`; no raw tenant or job ID.
    pub record_id: String,
    pub record_present: bool,
    /// SHA-256 of the exact persisted job bytes, when the key still exists.
    pub record_sha256: Option<String>,
    pub record_ttl: TtlObservation,
    pub state: Option<String>,
    pub logical_deadline_seconds: Option<f64>,
    pub cancel_requested: Option<bool>,
    /// Presence flags deliberately omit the owner name and lease token.
    pub owner_present: Option<bool>,
    pub record_token_present: Option<bool>,
    pub lease_key_id: String,
    pub lease: TtlObservation,
    pub cancellation_key_id: String,
    pub cancellation_flag: TtlObservation,
    /// Current score/membership observations from rebuildable indexes.
    pub ready_score: Option<f64>,
    pub ready_membership_matches_state: Option<bool>,
    pub recent_score: Option<f64>,
    pub idempotency: Option<ResearchIdempotencyObservation>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ResearchIdempotencyObservation {
    pub idempotency_id: String,
    pub legacy: MappingObservation,
    pub native_v2: MappingObservation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IdempotencyNamespace {
    Legacy,
    NativeV2,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ResearchIdempotencyPage {
    pub tenant_id: String,
    pub namespace: IdempotencyNamespace,
    pub next_cursor: u64,
    pub returned_mappings: usize,
    pub mappings: Vec<ResearchIdempotencyRecord>,
    pub consistency: &'static str,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ResearchIdempotencyRecord {
    /// Hash of the exact idempotency key string; the source value is omitted.
    pub idempotency_id: String,
    pub mapping: MappingObservation,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MappingObservation {
    /// Redacted when a legacy mapping cannot be proven to belong to this tenant.
    pub key_id: Option<String>,
    pub ttl: Option<TtlObservation>,
    pub value_sha256: Option<String>,
    pub binding: MappingBinding,
    /// If a mapping targets another job, only its tenant-scoped opaque ID is returned.
    pub target_record_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MappingBinding {
    Missing,
    MatchesRecord,
    TargetsOtherRecord,
    TargetsValidRecord,
    TargetMissing,
    TargetMismatch,
    TargetMalformed,
    Redacted,
    Malformed,
}

impl ResearchStore {
    /// Inspect one bounded tenant page without changing records or indexes.
    pub async fn census_page(&self, cursor: u64) -> Result<ResearchCensusPage, Error> {
        let tenant = self.tenant();
        let prefix = format!("mcp:job:{}:", tenant.as_str());
        let mut scan = redis::cmd("SCAN");
        scan.arg(cursor)
            .arg("MATCH")
            .arg(keys::literal_scan_prefix(&prefix))
            .arg("COUNT")
            .arg(SCAN_COUNT);
        let (next_cursor, names): (u64, Vec<String>) =
            redis::from_redis_value(self.store.execute(scan, false).await?)
                .map_err(|_| Error::Store(Failure::Malformed))?;
        if names.len() > MAX_PAGE_KEYS {
            return Err(Error::Store(Failure::Malformed));
        }
        let mut ids = std::collections::BTreeSet::new();
        for name in names {
            let suffix = name
                .strip_prefix(&prefix)
                .filter(|id| !id.is_empty())
                .ok_or(Error::Store(Failure::Malformed))?;
            // The legacy tenant delimiter makes child tenant keys appear under
            // a parent prefix. Canonical job IDs cannot contain colons.
            if suffix.contains(':') {
                continue;
            }
            let id = suffix;
            JobId::new(id.to_owned()).map_err(|_| Error::Store(Failure::Malformed))?;
            ids.insert(id.to_owned());
        }

        let mut records = Vec::with_capacity(ids.len());
        for id in ids {
            records.push(self.observe_record(&id).await?);
        }
        let ready_key = keys::research_ready(tenant);
        let recent_key = keys::research_recent(tenant);
        let ready_index_members = cardinality(self, &ready_key).await?;
        let ready_index_ttl = ttl(self, &ready_key).await?;
        let recent_index_members = cardinality(self, &recent_key).await?;
        let recent_index_ttl = ttl(self, &recent_key).await?;
        let rotation_key = keys::RESEARCH_READY_TENANTS;
        let tenant_rotation_index_ttl = ttl(self, rotation_key).await?;
        let tenant_rotation_score = score(self, rotation_key.into(), tenant.as_str()).await?;

        Ok(ResearchCensusPage {
            tenant_id: digest(tenant.as_str().as_bytes()),
            next_cursor,
            returned_records: records.len(),
            ready_index_members,
            ready_index_id: digest(ready_key.as_bytes()),
            ready_index_ttl,
            recent_index_members,
            recent_index_id: digest(recent_key.as_bytes()),
            recent_index_ttl,
            tenant_rotation_index_id: digest(rotation_key.as_bytes()),
            tenant_rotation_index_ttl,
            tenant_rotation_score,
            records,
            consistency: "sequential_read_only_not_transactional",
        })
    }

    /// Enumerate one page of either tenant-scoped idempotency namespace.
    /// Keep independent cursors for `Legacy` and `NativeV2`; mappings are
    /// checked against their referenced authoritative job without returning
    /// raw idempotency keys, mapping values, or job IDs.
    pub async fn census_idempotency_page(
        &self,
        namespace: IdempotencyNamespace,
        cursor: u64,
    ) -> Result<ResearchIdempotencyPage, Error> {
        let tenant = self.tenant();
        let prefix = match namespace {
            IdempotencyNamespace::Legacy => format!("mcp:idem:{}:", tenant.as_str()),
            IdempotencyNamespace::NativeV2 => {
                format!("mcp:idem-v2:{}:{}:", tenant.as_str().len(), tenant.as_str())
            }
        };
        let mut scan = redis::cmd("SCAN");
        scan.arg(cursor)
            .arg("MATCH")
            .arg(keys::literal_scan_prefix(&prefix))
            .arg("COUNT")
            .arg(SCAN_COUNT);
        let (next_cursor, names): (u64, Vec<String>) =
            redis::from_redis_value(self.store.execute(scan, false).await?)
                .map_err(|_| Error::Store(Failure::Malformed))?;
        if names.len() > MAX_PAGE_KEYS {
            return Err(Error::Store(Failure::Malformed));
        }
        let mut idempotency_keys = std::collections::BTreeSet::new();
        for name in names {
            let key = name
                .strip_prefix(&prefix)
                .filter(|key| !key.is_empty())
                .ok_or(Error::Store(Failure::Malformed))?;
            idempotency_keys.insert(key.to_owned());
        }
        let mut mappings = Vec::with_capacity(idempotency_keys.len());
        for idempotency_key in idempotency_keys {
            let key = match namespace {
                IdempotencyNamespace::Legacy => self.key("idem", &idempotency_key),
                IdempotencyNamespace::NativeV2 => {
                    keys::research_idempotency_v2(tenant, &idempotency_key)
                }
            };
            let observation = mapping(
                self,
                &key,
                None,
                &idempotency_key,
                namespace == IdempotencyNamespace::Legacy,
            )
            .await?;
            if namespace == IdempotencyNamespace::Legacy
                && observation.binding == MappingBinding::Redacted
            {
                continue;
            }
            mappings.push(ResearchIdempotencyRecord {
                idempotency_id: digest(idempotency_key.as_bytes()),
                mapping: observation,
            });
        }
        Ok(ResearchIdempotencyPage {
            tenant_id: digest(tenant.as_str().as_bytes()),
            namespace,
            next_cursor,
            returned_mappings: mappings.len(),
            mappings,
            consistency: "sequential_read_only_not_transactional",
        })
    }

    async fn observe_record(&self, id: &str) -> Result<ResearchCensusRecord, Error> {
        let record_key = self.key("job", id);
        let lease_key = self.key("lease", id);
        let cancellation_key = self.key("cancel", id);
        let record_id = opaque_record_id(self.tenant(), id);
        let record_ttl = ttl(self, &record_key).await?;
        let lease = ttl(self, &lease_key).await?;
        let cancellation_flag = ttl(self, &cancellation_key).await?;
        let ready_score = score(self, keys::research_ready(self.tenant()), id).await?;
        let recent_score = score(self, keys::research_recent(self.tenant()), id).await?;
        let lease_key_id = digest(lease_key.as_bytes());
        let cancellation_key_id = digest(cancellation_key.as_bytes());

        let (raw, job) = match self.raw(&JobId::new(id.to_owned())?).await {
            Ok(value) => value,
            Err(Error::Missing) => {
                return Ok(ResearchCensusRecord {
                    record_id,
                    record_present: false,
                    record_sha256: None,
                    record_ttl,
                    state: None,
                    logical_deadline_seconds: None,
                    cancel_requested: None,
                    owner_present: None,
                    record_token_present: None,
                    lease_key_id,
                    lease,
                    cancellation_key_id,
                    cancellation_flag,
                    ready_score,
                    ready_membership_matches_state: None,
                    recent_score,
                    idempotency: None,
                });
            }
            Err(error) => return Err(error),
        };
        let idempotency = match job.idempotency_key.as_deref().filter(|key| !key.is_empty()) {
            Some(key) => Some(self.observe_idempotency(id, key).await?),
            None => None,
        };
        let active = matches!(job.state.as_str(), "queued" | "running");
        let ready_membership_matches_state = Some(active == ready_score.is_some());
        Ok(ResearchCensusRecord {
            record_id,
            record_present: true,
            record_sha256: Some(digest(&raw)),
            record_ttl,
            state: Some(job.state),
            logical_deadline_seconds: Some(job.deadline.get()),
            cancel_requested: Some(job.cancel_requested),
            owner_present: Some(job.owner_id.is_some()),
            record_token_present: Some(job.lease_token.is_some()),
            lease_key_id,
            lease,
            cancellation_key_id,
            cancellation_flag,
            ready_score,
            ready_membership_matches_state,
            recent_score,
            idempotency,
        })
    }

    async fn observe_idempotency(
        &self,
        record: &str,
        idempotency_key: &str,
    ) -> Result<ResearchIdempotencyObservation, Error> {
        let legacy_key = self.key("idem", idempotency_key);
        let v2_key = keys::research_idempotency_v2(self.tenant(), idempotency_key);
        Ok(ResearchIdempotencyObservation {
            idempotency_id: digest(idempotency_key.as_bytes()),
            legacy: mapping(self, &legacy_key, Some(record), idempotency_key, true).await?,
            native_v2: mapping(self, &v2_key, Some(record), idempotency_key, false).await?,
        })
    }
}

async fn mapping(
    store: &ResearchStore,
    key: &str,
    expected_record: Option<&str>,
    idempotency_key: &str,
    require_tenant_binding: bool,
) -> Result<MappingObservation, Error> {
    let raw = match store.store.get(key).await {
        Read::Found(raw) => Some(raw),
        Read::Missing => None,
        Read::Unavailable => return Err(Error::Store(Failure::Unavailable)),
        Read::Closed => return Err(Error::Store(Failure::Closed)),
        Read::Malformed if require_tenant_binding => {
            return Ok(redacted_mapping());
        }
        Read::Malformed => return Err(Error::Store(Failure::Malformed)),
    };
    let (binding, target_job_id) = match raw.as_deref() {
        None => (MappingBinding::Missing, None),
        Some(raw) => {
            let parsed = serde_json::from_slice::<Value>(raw).ok();
            match parsed
                .as_ref()
                .and_then(|value| value.get("job_id"))
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty() && !id.contains(':'))
            {
                Some(id) => {
                    let binding = match JobId::new(id.to_owned()) {
                        Ok(job_id) => match store.raw(&job_id).await {
                            Ok((_, job))
                                if job.idempotency_key.as_deref() == Some(idempotency_key) =>
                            {
                                match expected_record {
                                    Some(expected) if id == expected => {
                                        MappingBinding::MatchesRecord
                                    }
                                    Some(_) => MappingBinding::TargetsOtherRecord,
                                    None => MappingBinding::TargetsValidRecord,
                                }
                            }
                            Ok(_) => MappingBinding::TargetMismatch,
                            Err(Error::Missing) => MappingBinding::TargetMissing,
                            Err(Error::Store(Failure::Malformed) | Error::Invalid(_)) => {
                                MappingBinding::TargetMalformed
                            }
                            Err(error) => return Err(error),
                        },
                        Err(_) => MappingBinding::TargetMalformed,
                    };
                    (binding, Some(id.to_owned()))
                }
                None => (MappingBinding::Malformed, None),
            }
        }
    };
    let authorized = matches!(
        (raw.as_deref(), expected_record, &binding),
        (None, Some(_), _)
            | (
                Some(_),
                _,
                MappingBinding::MatchesRecord | MappingBinding::TargetsValidRecord
            )
    );
    if require_tenant_binding && !authorized {
        return Ok(redacted_mapping());
    }
    let ttl = match raw {
        Some(_) => Some(ttl(store, key).await?),
        None => Some(TtlObservation::Missing),
    };
    Ok(MappingObservation {
        key_id: Some(digest(key.as_bytes())),
        ttl,
        value_sha256: raw.as_deref().map(digest),
        binding,
        target_record_id: target_job_id
            .as_deref()
            .map(|id| opaque_record_id(store.tenant(), id)),
    })
}

fn redacted_mapping() -> MappingObservation {
    MappingObservation {
        key_id: None,
        ttl: None,
        value_sha256: None,
        binding: MappingBinding::Redacted,
        target_record_id: None,
    }
}

async fn ttl(store: &ResearchStore, key: &str) -> Result<TtlObservation, Error> {
    let mut command = redis::cmd("PTTL");
    command.arg(key);
    match store.store.execute(command, false).await? {
        redis::Value::Int(-2) => Ok(TtlObservation::Missing),
        redis::Value::Int(-1) => Ok(TtlObservation::Persistent),
        redis::Value::Int(milliseconds) if milliseconds >= 0 => {
            Ok(TtlObservation::ExpiresInMs(milliseconds as u64))
        }
        _ => Err(Error::Store(Failure::Malformed)),
    }
}

async fn cardinality(store: &ResearchStore, key: &str) -> Result<u64, Error> {
    let mut command = redis::cmd("ZCARD");
    command.arg(key);
    match store.store.execute(command, false).await? {
        redis::Value::Int(count) if count >= 0 => {
            u64::try_from(count).map_err(|_| Error::Store(Failure::Malformed))
        }
        _ => Err(Error::Store(Failure::Malformed)),
    }
}

async fn score(store: &ResearchStore, key: String, member: &str) -> Result<Option<f64>, Error> {
    let mut command = redis::cmd("ZSCORE");
    command.arg(key).arg(member);
    let value = store.store.execute(command, false).await?;
    let value: Option<f64> =
        redis::from_redis_value(value).map_err(|_| Error::Store(Failure::Malformed))?;
    if value.is_some_and(|score| !score.is_finite()) {
        return Err(Error::Store(Failure::Malformed));
    }
    Ok(value)
}

fn opaque_record_id(tenant: &TenantId, job_id: &str) -> String {
    let mut value = Vec::with_capacity(tenant.as_str().len() + job_id.len() + 1);
    value.extend_from_slice(tenant.as_str().as_bytes());
    value.push(0);
    value.extend_from_slice(job_id.as_bytes());
    digest(&value)
}

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
