//! Bounded read-only census of one tenant's saved-search definitions.
//!
//! Definition keys are tenant-prefixed and IDs cannot contain colons. A key
//! matching the prefix is only a candidate: records are emitted only after
//! canonical decoding, saved-ID validation, tenant binding, and exact key
//! reconstruction. The page is sequential and is not a transactional snapshot.
pub use super::census_support::TtlObservation;
use super::{Failure, Read, Valkey, census_support};
use crate::valkey::keys;
use serde::Serialize;
use ssx_domain::{SavedSearchId, TenantId, saved::SavedDefinition};

const SCAN_COUNT: usize = 32;
const MAX_PAGE_KEYS: usize = 128;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SavedCensusPage {
    /// Opaque SHA-256 tenant identity; the source tenant string is omitted.
    pub tenant_id: String,
    pub next_cursor: u64,
    pub returned_definitions: usize,
    pub definitions: Vec<SavedCensusDefinition>,
    pub consistency: &'static str,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SavedCensusDefinition {
    /// SHA-256 of tenant bytes, NUL, and saved-search ID bytes.
    pub definition_id: String,
    pub content_sha256: String,
    pub revision: u64,
    /// `deleted`, `expired`, `paused`, or `active`, evaluated at observation time.
    pub state: &'static str,
    pub logical_expires_at: f64,
    pub next_due: f64,
    pub physical_ttl: TtlObservation,
    /// Digest of the exact lease key; the key and token are omitted.
    pub lease_key_id: String,
    pub lease: TtlObservation,
    pub record_token_present: bool,
    pub logical_lease_expires_at: Option<f64>,
    /// `None` means the lease key had an unexpected Redis type. Missing keys
    /// are compared against the record token presence and return `Some`.
    pub lease_token_matches_record: Option<bool>,
    pub definitions_score: Option<f64>,
    pub due_score: Option<f64>,
    pub recent_score: Option<f64>,
    pub definitions_score_matches_expiry: bool,
    pub due_score_matches_next_due: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "status", content = "definition", rename_all = "snake_case")]
pub enum SavedDefinitionRead {
    Found(Box<SavedCensusDefinition>),
    Missing,
    Malformed,
}

pub struct SavedCensus<'a> {
    store: &'a Valkey,
    tenant: TenantId,
}

impl<'a> SavedCensus<'a> {
    pub fn new(store: &'a Valkey, tenant: TenantId) -> Self {
        Self { store, tenant }
    }

    /// Read one bounded SCAN page. Foreign, malformed, and invalid-ID keys
    /// are omitted before any digest, TTL, lease, or index observation occurs.
    pub async fn page(&self, cursor: u64) -> Result<SavedCensusPage, Failure> {
        let prefix =
            keys::saved("definition", &self.tenant, Some("")).ok_or(Failure::InvalidInput)?;
        let mut command = redis::cmd("SCAN");
        command
            .arg(cursor)
            .arg("MATCH")
            .arg(keys::literal_scan_prefix(&prefix))
            .arg("COUNT")
            .arg(SCAN_COUNT);
        let (next_cursor, names): (u64, Vec<String>) =
            redis::from_redis_value(self.store.execute(command, false).await?)
                .map_err(|_| Failure::Malformed)?;
        if names.len() > MAX_PAGE_KEYS {
            return Err(Failure::Malformed);
        }

        let mut candidates = std::collections::BTreeSet::new();
        for name in names {
            let Some(id) = name.strip_prefix(&prefix).filter(|id| !id.is_empty()) else {
                continue;
            };
            // Tenant names may themselves share this prefix (for example
            // `team` and `team:child`); a colon is never a valid saved ID.
            if id.contains(':') {
                continue;
            }
            let Ok(id) = SavedSearchId::new(id) else {
                continue;
            };
            candidates.insert((name, id));
        }

        let mut definitions = Vec::with_capacity(candidates.len());
        for (key, id) in candidates {
            if let SavedDefinitionRead::Found(definition) = self.read_at(&id, Some(&key)).await? {
                definitions.push(*definition);
            }
        }
        Ok(SavedCensusPage {
            tenant_id: census_support::digest(self.tenant.as_str().as_bytes()),
            next_cursor,
            returned_definitions: definitions.len(),
            definitions,
            consistency: "sequential_read_only_not_transactional",
        })
    }

    /// Inspect one requested tenant+ID, preserving absent and malformed.
    pub async fn definition(&self, id: &SavedSearchId) -> Result<SavedDefinitionRead, Failure> {
        self.read_at(id, None).await
    }

    async fn read_at(
        &self,
        id: &SavedSearchId,
        scanned_key: Option<&str>,
    ) -> Result<SavedDefinitionRead, Failure> {
        let id_text = id.as_str();
        if ssx_domain::saved::validate_saved_id(id_text).is_err() {
            return Ok(SavedDefinitionRead::Malformed);
        }
        let key =
            keys::saved("definition", &self.tenant, Some(id_text)).ok_or(Failure::InvalidInput)?;
        if scanned_key.is_some_and(|candidate| candidate != key.as_str()) {
            return Ok(SavedDefinitionRead::Malformed);
        }
        let raw = match self.store.get(&key).await {
            Read::Found(raw) => raw,
            Read::Missing => return Ok(SavedDefinitionRead::Missing),
            Read::Malformed => return Ok(SavedDefinitionRead::Malformed),
            Read::Unavailable => return Err(Failure::Unavailable),
            Read::Closed => return Err(Failure::Closed),
        };
        if raw.len() > ssx_json::MAX_JSON_BYTES {
            return Ok(SavedDefinitionRead::Malformed);
        }
        let value: ssx_json::Value = match ssx_json::from_slice(&raw) {
            Ok(value) => value,
            Err(_) => return Ok(SavedDefinitionRead::Malformed),
        };
        let record = match SavedDefinition::from_payload(&value) {
            Ok(record) => record,
            Err(_) => return Ok(SavedDefinitionRead::Malformed),
        };
        if record
            .validate_binding(self.tenant.as_str(), id_text)
            .is_err()
            || keys::saved("definition", &self.tenant, Some(&record.search_id)).as_deref()
                != Some(key.as_str())
        {
            return Ok(SavedDefinitionRead::Malformed);
        }

        // Do not fingerprint the source or query side keys until the complete
        // source binding has been proven.
        let physical_ttl = census_support::ttl(self.store, &key).await?;
        let lease_key =
            keys::saved("lease", &self.tenant, Some(id_text)).ok_or(Failure::InvalidInput)?;
        let lease = census_support::ttl(self.store, &lease_key).await?;
        let lease_token_matches_record = match self.store.get(&lease_key).await {
            Read::Found(token) => Some(
                record
                    .lease_token
                    .as_deref()
                    .is_some_and(|v| v.as_bytes() == token.as_slice()),
            ),
            Read::Missing => Some(record.lease_token.is_none()),
            // The definition remains authoritative; a wrong-type lease is a
            // malformed hint and cannot invalidate the verified source row.
            Read::Malformed => None,
            Read::Unavailable => return Err(Failure::Unavailable),
            Read::Closed => return Err(Failure::Closed),
        };
        let definitions_key =
            keys::saved("definitions", &self.tenant, None).ok_or(Failure::InvalidInput)?;
        let due_key = keys::saved("due", &self.tenant, None).ok_or(Failure::InvalidInput)?;
        let recent_key = keys::saved("recent", &self.tenant, None).ok_or(Failure::InvalidInput)?;
        let definitions_score =
            census_support::score(self.store, &definitions_key, id_text).await?;
        let due_score = census_support::score(self.store, &due_key, id_text).await?;
        let recent_score = census_support::score(self.store, &recent_key, id_text).await?;
        let now = self.now().await?;
        let state = if record.deleted {
            "deleted"
        } else if record.expires_at.get() <= now {
            "expired"
        } else if record.paused {
            "paused"
        } else {
            "active"
        };
        Ok(SavedDefinitionRead::Found(Box::new(
            SavedCensusDefinition {
                definition_id: census_support::opaque_record_id(&self.tenant, id_text),
                content_sha256: census_support::digest(&raw),
                revision: record.revision,
                state,
                logical_expires_at: record.expires_at.get(),
                next_due: record.next_due.get(),
                physical_ttl,
                lease_key_id: census_support::digest(lease_key.as_bytes()),
                lease,
                record_token_present: record.lease_token.is_some(),
                logical_lease_expires_at: record
                    .lease_token
                    .as_ref()
                    .map(|_| record.lease_expires_at.get()),
                lease_token_matches_record,
                definitions_score,
                due_score,
                recent_score,
                definitions_score_matches_expiry: definitions_score
                    == Some(record.expires_at.get()),
                due_score_matches_next_due: due_score == Some(record.next_due.get()),
            },
        )))
    }

    async fn now(&self) -> Result<f64, Failure> {
        let reply = self.store.execute(redis::cmd("TIME"), false).await?;
        let (seconds, micros): (u64, u64) =
            redis::from_redis_value(reply).map_err(|_| Failure::Malformed)?;
        Ok(seconds as f64 + micros as f64 / 1_000_000.0)
    }
}
