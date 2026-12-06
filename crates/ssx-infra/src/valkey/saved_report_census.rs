//! Bounded, read-only inventory of retained reports for one saved definition.
//!
//! The saved definition authenticates tenant and search ID before the report
//! index or report-key namespace is inspected. Report keys and the sorted
//! index are both hints: each report payload must bind its exact search ID and
//! run ID before digest, expiry, or TTL metadata is returned.
pub use super::census_support::TtlObservation;
use super::{Failure, Read, Valkey, census_support};
use crate::valkey::keys;
use serde::Serialize;
use ssx_domain::{SavedSearchId, TenantId, saved::SavedDefinition};
use std::collections::{BTreeMap, BTreeSet};

const SCAN_COUNT: usize = 32;
const MAX_SCAN_KEYS: usize = 128;
const MAX_PAGE_COUNT: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportIndexState {
    Present,
    Missing,
    Malformed,
    /// Index metadata could not be read; report rows remain available with unknown membership.
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SavedReportStatus {
    Found,
    Missing,
    Malformed,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SavedReportObservation {
    /// SHA-256 of tenant, saved-definition ID, and run ID with NUL separators.
    pub report_id: String,
    /// SHA-256 of tenant and run ID with a NUL separator.
    pub run_id: String,
    pub status: SavedReportStatus,
    pub logical_expires_at: Option<f64>,
    pub retention_state: Option<&'static str>,
    pub physical_ttl: Option<TtlObservation>,
    pub content_sha256: Option<String>,
    /// The saved-report index score is the publication's `finished_at` time.
    pub index_score: Option<f64>,
    /// `None` means the index could not be inspected reliably.
    pub index_member: Option<bool>,
    pub index_score_matches_finished_at: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SavedReportCensusPage {
    /// Opaque SHA-256 tenant and saved-definition identities.
    pub tenant_id: String,
    pub definition_id: String,
    pub definition_revision: u64,
    pub definition_state: &'static str,
    pub next_report_cursor: Option<u64>,
    /// `None` means the index cursor was not requested or is exhausted.
    pub next_index_offset: Option<u64>,
    pub index_state: ReportIndexState,
    pub index_members_total: Option<u64>,
    /// Invalid run-ID members are counted without returning their values.
    pub malformed_index_members: usize,
    pub reports: Vec<SavedReportObservation>,
    pub consistency: &'static str,
}

pub struct SavedReportCensus<'a> {
    store: &'a Valkey,
    tenant: TenantId,
}

struct IndexWindow {
    state: ReportIndexState,
    total: Option<u64>,
    scores: BTreeMap<String, f64>,
    malformed_members: usize,
    page_members: usize,
}

impl<'a> SavedReportCensus<'a> {
    pub fn new(store: &'a Valkey, tenant: TenantId) -> Self {
        Self { store, tenant }
    }

    /// Inspect one bounded report-key SCAN page and one bounded sorted-index
    /// page. A full pass requires following both returned cursors; it is not a
    /// transactional snapshot. `count` is capped to keep each pass bounded.
    pub async fn page(
        &self,
        id: &SavedSearchId,
        report_cursor: Option<u64>,
        index_offset: Option<u64>,
        count: usize,
    ) -> Result<SavedReportCensusPage, Failure> {
        if !(1..=MAX_PAGE_COUNT).contains(&count)
            || (report_cursor.is_none() && index_offset.is_none())
        {
            return Err(Failure::InvalidInput);
        }
        let definition = self.authenticated_definition(id).await?;
        let definition_id = census_support::opaque_record_id(&self.tenant, id.as_str());
        let report_prefix = keys::saved("report", &self.tenant, Some(&format!("{}:", id.as_str())))
            .ok_or(Failure::InvalidInput)?;
        let (next_report_cursor, names) = match report_cursor {
            Some(cursor) => {
                let (next, names) = self.scan(&report_prefix, cursor, count).await?;
                (Some(next).filter(|cursor| *cursor != 0), names)
            }
            None => (None, Vec::new()),
        };
        let index_key =
            keys::saved("reports", &self.tenant, Some(id.as_str())).ok_or(Failure::InvalidInput)?;
        let index = self.index_window(&index_key, index_offset, count).await?;
        let now = self.now().await?;

        let mut runs = BTreeSet::new();
        for name in names {
            let Some(run_id) = name
                .strip_prefix(&report_prefix)
                .filter(|run| !run.is_empty())
            else {
                continue;
            };
            // Run IDs cannot contain colons. This also excludes report keys
            // for a longer tenant/search-ID prefix before any read or digest.
            if ssx_domain::saved::validate_saved_id(run_id).is_err() {
                continue;
            }
            let expected = report_key(&self.tenant, id, run_id)?;
            if expected == name {
                runs.insert(run_id.to_owned());
            }
        }
        runs.extend(index.scores.keys().cloned());

        let mut reports = Vec::with_capacity(runs.len());
        for run_id in runs {
            let (score, member) = self.index_observation(&index_key, &index, &run_id).await?;
            reports.push(self.read_report(id, &run_id, score, member, now).await?);
        }
        let next_index_offset = match (index_offset, index.state, index.total) {
            (Some(offset), ReportIndexState::Present, Some(total)) => {
                let next = offset
                    .checked_add(index.page_members as u64)
                    .ok_or(Failure::InvalidInput)?;
                (index.page_members > 0 && next < total).then_some(next)
            }
            _ => None,
        };
        Ok(SavedReportCensusPage {
            tenant_id: census_support::digest(self.tenant.as_str().as_bytes()),
            definition_id,
            definition_revision: definition.revision,
            definition_state: definition_state(&definition, now),
            next_report_cursor,
            next_index_offset,
            index_state: index.state,
            index_members_total: index.total,
            malformed_index_members: index.malformed_members,
            reports,
            consistency: "sequential_read_only_not_transactional",
        })
    }

    async fn authenticated_definition(
        &self,
        id: &SavedSearchId,
    ) -> Result<SavedDefinition, Failure> {
        if ssx_domain::saved::validate_saved_id(id.as_str()).is_err() {
            return Err(Failure::InvalidInput);
        }
        let key = keys::saved("definition", &self.tenant, Some(id.as_str()))
            .ok_or(Failure::InvalidInput)?;
        let raw = match self.store.get(&key).await {
            Read::Found(raw) if raw.len() <= ssx_json::MAX_JSON_BYTES => raw,
            Read::Found(_) | Read::Malformed => return Err(Failure::Malformed),
            Read::Missing => return Err(Failure::InvalidInput),
            Read::Unavailable => return Err(Failure::Unavailable),
            Read::Closed => return Err(Failure::Closed),
        };
        let value: ssx_json::Value = ssx_json::from_slice(&raw).map_err(|_| Failure::Malformed)?;
        let definition = SavedDefinition::from_payload(&value).map_err(|_| Failure::Malformed)?;
        definition
            .validate_binding(self.tenant.as_str(), id.as_str())
            .map_err(|_| Failure::Malformed)?;
        if keys::saved(
            "definition",
            &self.tenant,
            Some(definition.search_id.as_str()),
        )
        .as_deref()
            != Some(key.as_str())
        {
            return Err(Failure::Malformed);
        }
        Ok(definition)
    }

    async fn scan(
        &self,
        prefix: &str,
        cursor: u64,
        count: usize,
    ) -> Result<(u64, Vec<String>), Failure> {
        let mut command = redis::cmd("SCAN");
        command
            .arg(cursor)
            .arg("MATCH")
            .arg(keys::literal_scan_prefix(prefix))
            .arg("COUNT")
            .arg(count.min(SCAN_COUNT));
        let (next, keys): (u64, Vec<String>) =
            redis::from_redis_value(self.store.execute(command, false).await?)
                .map_err(|_| Failure::Malformed)?;
        if keys.len() > MAX_SCAN_KEYS {
            return Err(Failure::Malformed);
        }
        Ok((next, keys))
    }

    async fn index_window(
        &self,
        index_key: &str,
        offset: Option<u64>,
        count: usize,
    ) -> Result<IndexWindow, Failure> {
        let mut kind_command = redis::cmd("TYPE");
        kind_command.arg(index_key);
        let kind: String = match self.store.execute(kind_command, false).await {
            Ok(value) => match redis::from_redis_value(value) {
                Ok(kind) => kind,
                Err(_) => return Ok(malformed_index_window()),
            },
            Err(Failure::Malformed) => return Ok(malformed_index_window()),
            Err(Failure::Unavailable) => return Ok(unavailable_index_window()),
            Err(error) => return Err(error),
        };
        if kind == "none" {
            return Ok(IndexWindow {
                state: ReportIndexState::Missing,
                total: Some(0),
                scores: BTreeMap::new(),
                malformed_members: 0,
                page_members: 0,
            });
        }
        if kind != "zset" {
            return Ok(malformed_index_window());
        }
        let mut card_command = redis::cmd("ZCARD");
        card_command.arg(index_key);
        let total = match self.store.execute(card_command, false).await {
            Ok(value) => match redis::from_redis_value::<u64>(&value) {
                Ok(total) => total,
                Err(_) => return Ok(malformed_index_window()),
            },
            Err(Failure::Malformed) => return Ok(malformed_index_window()),
            Err(Failure::Unavailable) => return Ok(unavailable_index_window()),
            Err(error) => return Err(error),
        };
        let Some(offset) = offset else {
            return Ok(IndexWindow {
                state: ReportIndexState::Present,
                total: Some(total),
                scores: BTreeMap::new(),
                malformed_members: 0,
                page_members: 0,
            });
        };
        if offset > total {
            return Err(Failure::InvalidInput);
        }
        let stop = offset
            .checked_add(count as u64 - 1)
            .ok_or(Failure::InvalidInput)?;
        let mut range_command = redis::cmd("ZRANGE");
        range_command
            .arg(index_key)
            .arg(offset)
            .arg(stop)
            .arg("WITHSCORES");
        let flat: Vec<redis::Value> = match self.store.execute(range_command, false).await {
            Ok(value) => match redis::from_redis_value(&value) {
                Ok(flat) => flat,
                Err(_) => return Ok(malformed_index_window()),
            },
            Err(Failure::Malformed) => return Ok(malformed_index_window()),
            Err(Failure::Unavailable) => return Ok(unavailable_index_window()),
            Err(error) => return Err(error),
        };
        if flat.len() % 2 != 0 {
            return Ok(malformed_index_window());
        }
        let mut scores = BTreeMap::new();
        let mut malformed_members = 0;
        for pair in flat.chunks_exact(2) {
            let member: String = match redis::from_redis_value(&pair[0]) {
                Ok(member) => member,
                Err(_) => return Ok(malformed_index_window()),
            };
            let score: f64 = match redis::from_redis_value(&pair[1]) {
                Ok(score) if score.is_finite() => score,
                _ => return Ok(malformed_index_window()),
            };
            if ssx_domain::saved::validate_saved_id(&member).is_err() {
                malformed_members += 1;
            } else {
                scores.insert(member, score);
            }
        }
        Ok(IndexWindow {
            state: ReportIndexState::Present,
            total: Some(total),
            scores,
            malformed_members,
            page_members: flat.len() / 2,
        })
    }

    async fn index_observation(
        &self,
        index_key: &str,
        index: &IndexWindow,
        run_id: &str,
    ) -> Result<(Option<f64>, Option<bool>), Failure> {
        if let Some(score) = index.scores.get(run_id).copied() {
            return Ok((Some(score), Some(true)));
        }
        match index.state {
            ReportIndexState::Missing => Ok((None, Some(false))),
            ReportIndexState::Malformed | ReportIndexState::Unavailable => Ok((None, None)),
            ReportIndexState::Present => {
                match census_support::score(self.store, index_key, run_id).await {
                    Ok(score) => Ok((score, Some(score.is_some()))),
                    Err(Failure::Malformed | Failure::Unavailable) => Ok((None, None)),
                    Err(error) => Err(error),
                }
            }
        }
    }

    async fn read_report(
        &self,
        id: &SavedSearchId,
        run_id: &str,
        index_score: Option<f64>,
        index_member: Option<bool>,
        now: f64,
    ) -> Result<SavedReportObservation, Failure> {
        let key = report_key(&self.tenant, id, run_id)?;
        let report_id = opaque_report_id(&self.tenant, id.as_str(), run_id);
        let raw = match self.store.get(&key).await {
            Read::Found(raw) => raw,
            Read::Missing => {
                return Ok(SavedReportObservation {
                    report_id,
                    run_id: census_support::opaque_record_id(&self.tenant, run_id),
                    status: SavedReportStatus::Missing,
                    logical_expires_at: None,
                    retention_state: None,
                    physical_ttl: Some(TtlObservation::Missing),
                    content_sha256: None,
                    index_score,
                    index_member,
                    index_score_matches_finished_at: None,
                });
            }
            Read::Malformed => {
                return Ok(malformed_report(
                    &self.tenant,
                    run_id,
                    report_id,
                    index_score,
                    index_member,
                ));
            }
            Read::Unavailable => return Err(Failure::Unavailable),
            Read::Closed => return Err(Failure::Closed),
        };
        if raw.len() > ssx_json::MAX_JSON_BYTES {
            return Ok(malformed_report(
                &self.tenant,
                run_id,
                report_id,
                index_score,
                index_member,
            ));
        }
        let report: ssx_json::Value = match ssx_json::from_slice(&raw) {
            Ok(report) if report.is_object() => report,
            _ => {
                return Ok(malformed_report(
                    &self.tenant,
                    run_id,
                    report_id,
                    index_score,
                    index_member,
                ));
            }
        };
        let Some(finished_at) = report["finished_at"]
            .as_f64()
            .filter(|value| value.is_finite())
        else {
            return Ok(malformed_report(
                &self.tenant,
                run_id,
                report_id,
                index_score,
                index_member,
            ));
        };
        let Some(expires_at) = report["expires_at"]
            .as_f64()
            .filter(|value| value.is_finite())
        else {
            return Ok(malformed_report(
                &self.tenant,
                run_id,
                report_id,
                index_score,
                index_member,
            ));
        };
        if report["search_id"].as_str() != Some(id.as_str())
            || report["run_id"].as_str() != Some(run_id)
            || report["revision"]
                .as_u64()
                .is_none_or(|revision| revision == 0)
            || report["scheduled_at"]
                .as_f64()
                .is_none_or(|v| !v.is_finite())
            || report["started_at"].as_f64().is_none_or(|v| !v.is_finite())
            || report["slot"].as_i64().is_none_or(|slot| slot < 0)
            || report["missed_slots"].as_u64().is_none()
            || report["status"].as_str().is_none()
            || expires_at <= finished_at
        {
            return Ok(malformed_report(
                &self.tenant,
                run_id,
                report_id,
                index_score,
                index_member,
            ));
        }
        let physical_ttl = census_support::ttl(self.store, &key).await?;
        Ok(SavedReportObservation {
            report_id,
            run_id: census_support::opaque_record_id(&self.tenant, run_id),
            status: SavedReportStatus::Found,
            logical_expires_at: Some(expires_at),
            retention_state: Some(if expires_at <= now {
                "expired"
            } else {
                "retained"
            }),
            physical_ttl: Some(physical_ttl),
            content_sha256: Some(census_support::digest(&raw)),
            index_score,
            index_member,
            index_score_matches_finished_at: index_score.map(|score| score == finished_at),
        })
    }

    async fn now(&self) -> Result<f64, Failure> {
        let reply = self.store.execute(redis::cmd("TIME"), false).await?;
        let (seconds, micros): (u64, u64) =
            redis::from_redis_value(reply).map_err(|_| Failure::Malformed)?;
        Ok(seconds as f64 + micros as f64 / 1_000_000.0)
    }
}

fn report_key(tenant: &TenantId, id: &SavedSearchId, run_id: &str) -> Result<String, Failure> {
    ssx_domain::saved::validate_saved_id(run_id).map_err(|_| Failure::InvalidInput)?;
    keys::saved("report", tenant, Some(&format!("{}:{run_id}", id.as_str())))
        .ok_or(Failure::InvalidInput)
}

fn opaque_report_id(tenant: &TenantId, saved_id: &str, run_id: &str) -> String {
    let mut identity =
        Vec::with_capacity(tenant.as_str().len() + saved_id.len() + run_id.len() + 2);
    identity.extend_from_slice(tenant.as_str().as_bytes());
    identity.push(0);
    identity.extend_from_slice(saved_id.as_bytes());
    identity.push(0);
    identity.extend_from_slice(run_id.as_bytes());
    census_support::digest(&identity)
}

fn malformed_report(
    tenant: &TenantId,
    run_id: &str,
    report_id: String,
    index_score: Option<f64>,
    index_member: Option<bool>,
) -> SavedReportObservation {
    SavedReportObservation {
        report_id,
        run_id: census_support::opaque_record_id(tenant, run_id),
        status: SavedReportStatus::Malformed,
        logical_expires_at: None,
        retention_state: None,
        physical_ttl: None,
        content_sha256: None,
        index_score,
        index_member,
        index_score_matches_finished_at: None,
    }
}

fn malformed_index_window() -> IndexWindow {
    IndexWindow {
        state: ReportIndexState::Malformed,
        total: None,
        scores: BTreeMap::new(),
        malformed_members: 0,
        page_members: 0,
    }
}

fn unavailable_index_window() -> IndexWindow {
    IndexWindow {
        state: ReportIndexState::Unavailable,
        total: None,
        scores: BTreeMap::new(),
        malformed_members: 0,
        page_members: 0,
    }
}

fn definition_state(definition: &SavedDefinition, now: f64) -> &'static str {
    if definition.deleted {
        "deleted"
    } else if definition.expires_at.get() <= now {
        "expired"
    } else if definition.paused {
        "paused"
    } else {
        "active"
    }
}
