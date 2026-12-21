//! The saved/staged compatibility profile admits only attributable drained state.
#[path = "workflow_acknowledgements.rs"]
mod acknowledgements;

pub(super) use acknowledgements::{Acknowledgement, acknowledgements, apply_acknowledgements};

use super::{
    Census, Failure, MAX_EPOCH_MS, MAX_MEMBERS, MAX_VALUE, Record, Result, Value, finite_score,
    keys, tenant,
};
use redis::Connection;
use serde::{Deserialize, Serialize};
use ssx_domain::{
    ArtifactKind, ArtifactRef, TenantId,
    canonical::parse_composite_artifact_id,
    saved::{SavedDefinition, baseline_expiry, validate_saved_id},
    staged::Record as StagedRecord,
};
use ssx_infra::saved_events::codec::{Cursor, Event};
use ssx_json::Value as Json;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Instant,
};

const SAVED: &str = "mcp:saved:v1:";
const STAGED: &str = "mcp:staged:v1:";
pub(super) const LEGACY_ACK: &str = "mcp:saved:v1:event-ack:";
pub(super) const NATIVE_ACK: &str = "mcp:saved:v2:event-ack:";

#[derive(Debug, Clone, Copy, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Kind {
    Definition,
    DefinitionCount,
    DefinitionIndex,
    Recent,
    Due,
    SavedTenants,
    Tombstone,
    Report,
    ReportIndex,
    Baseline,
    Events,
    LegacyAck,
    NativeAck,
    Consumers,
    ExpiryMarker,
    StagedRecord,
    StagedIndex,
    StagedIdem,
    StagedTenant,
    StagedReady,
}

impl Kind {
    pub(super) fn of(key: &str) -> Result<Option<Self>> {
        if key == keys::SAVED_TENANTS {
            return Ok(Some(Self::SavedTenants));
        }
        if key == keys::STAGED_READY {
            return Ok(Some(Self::StagedReady));
        }
        if key == keys::STAGED_RUNNING
            || key.starts_with("mcp:staged:v1:lease:")
            || key.starts_with("mcp:saved:v1:lease:")
        {
            return Err(Failure("undrained_workflow_authority"));
        }
        if key.starts_with(NATIVE_ACK) {
            return Ok(Some(Self::NativeAck));
        }
        if let Some((name, _)) = parts(key, SAVED) {
            return match name {
                "definition" => Ok(Some(Self::Definition)),
                "definition-count" => Ok(Some(Self::DefinitionCount)),
                "definitions" => Ok(Some(Self::DefinitionIndex)),
                "recent" => Ok(Some(Self::Recent)),
                "due" => Ok(Some(Self::Due)),
                "deleted" => Ok(Some(Self::Tombstone)),
                "report" => Ok(Some(Self::Report)),
                "reports" => Ok(Some(Self::ReportIndex)),
                "baseline" => Ok(Some(Self::Baseline)),
                "events" => Ok(Some(Self::Events)),
                "event-ack" => Ok(Some(Self::LegacyAck)),
                "event-consumers" => Ok(Some(Self::Consumers)),
                "event-expired" => Ok(Some(Self::ExpiryMarker)),
                _ => Err(Failure("unsupported_saved_family")),
            };
        }
        if let Some((name, _)) = parts(key, STAGED) {
            return match name {
                "record" => Ok(Some(Self::StagedRecord)),
                "index" => Ok(Some(Self::StagedIndex)),
                "idem" => Ok(Some(Self::StagedIdem)),
                "tenant" => Ok(Some(Self::StagedTenant)),
                _ => Err(Failure("unsupported_staged_family")),
            };
        }
        Ok(None)
    }

    pub(super) fn sorted_set(self) -> bool {
        matches!(
            self,
            Self::DefinitionIndex
                | Self::Recent
                | Self::Due
                | Self::SavedTenants
                | Self::ReportIndex
                | Self::Consumers
                | Self::StagedIndex
                | Self::StagedReady
        )
    }

    pub(super) fn expiry_valid(self, expiry: i64, now: i64) -> bool {
        if expiry == -1 {
            return matches!(
                self,
                Self::SavedTenants | Self::StagedReady | Self::Tombstone
            );
        }
        (now + 1..=MAX_EPOCH_MS).contains(&expiry)
    }
}

fn parts<'a>(key: &'a str, prefix: &str) -> Option<(&'a str, &'a str)> {
    key.strip_prefix(prefix)?.split_once(':')
}

pub(super) type StreamEntries = Vec<(String, Vec<Vec<u8>>)>;

pub(super) fn stream(connection: &mut Connection, key: &str) -> Result<(Value, i64)> {
    const READ: &str = r#"
local info = redis.call('XINFO', 'STREAM', KEYS[1])
for i = 1, #info, 2 do
    if info[i] == 'groups' and info[i + 1] == 0 and redis.call('XLEN', KEYS[1]) <= 1024 then
        return {redis.call('DUMP', KEYS[1]), redis.call('XRANGE', KEYS[1], '-', '+'),
                redis.call('PEXPIRETIME', KEYS[1])}
    end
end
return {}
"#;
    let (dump, entries, expiry): (Vec<u8>, StreamEntries, i64) = redis::cmd("EVAL_RO")
        .arg(READ)
        .arg(1)
        .arg(key)
        .query(connection)
        .map_err(|_| Failure("saved_stream_invalid_or_unsupported"))?;
    if dump.is_empty() || dump.len() > MAX_VALUE || entries.len() > MAX_MEMBERS {
        return Err(Failure("saved_stream_bound"));
    }
    Ok((Value::Stream { dump, entries }, expiry))
}

#[derive(Debug, Default, Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Summary {
    pub saved_definitions: usize,
    pub saved_reports: usize,
    pub saved_tombstones: usize,
    pub saved_events: usize,
    pub saved_acknowledgement_keys: usize,
    pub staged_records: usize,
    pub saved_to_staged_links: usize,
    pub research_source_links: usize,
}

fn payload(record: &Record) -> Result<Json> {
    ssx_json::from_slice(record.bytes()?).map_err(|_| Failure("invalid_workflow_payload"))
}

fn number(value: &Json) -> Result<f64> {
    value
        .as_f64()
        .filter(|value| value.is_finite())
        .ok_or(Failure("invalid_workflow_timestamp"))
}

fn require_horizon(record: &Record, logical: f64) -> Result<()> {
    if logical <= 0.0 || logical * 1000.0 > record.expiry_ms as f64 {
        return Err(Failure("workflow_expiry_mismatch"));
    }
    Ok(())
}

fn saved_id(id: &str) -> Result<&str> {
    validate_saved_id(id).map_err(|_| Failure("invalid_saved_identity"))?;
    Ok(id)
}

fn saved_parts(key: &str) -> Result<(&str, &str)> {
    parts(key, SAVED).ok_or(Failure("invalid_saved_key"))
}

fn saved_pair(suffix: &str) -> Result<(TenantId, &str)> {
    let (name, id) = suffix.split_once(':').ok_or(Failure("invalid_saved_key"))?;
    Ok((tenant(name)?, saved_id(id)?))
}

fn report_identity(suffix: &str) -> Result<(TenantId, &str, &str)> {
    let (name, pair) = suffix.split_once(':').ok_or(Failure("invalid_saved_key"))?;
    let (id, run) = pair.split_once(':').ok_or(Failure("invalid_saved_key"))?;
    Ok((tenant(name)?, saved_id(id)?, saved_id(run)?))
}

fn saved_key(kind: &str, owner: &TenantId, id: Option<&str>) -> String {
    keys::saved(kind, owner, id).expect("fixed saved key kind")
}

fn report_key(owner: &TenantId, id: &str, run: &str) -> String {
    saved_key("report", owner, Some(&format!("{id}:{run}")))
}

fn staged_key(kind: &str, owner: &TenantId, id: Option<&str>) -> String {
    keys::staged(kind, owner, id).expect("fixed staged key kind")
}

fn staged_hash(raw: &str, width: usize) -> bool {
    raw.len() == width
        && raw
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

// A producer can encode its record with cjson while retaining an exact index
// score. Compare the encoding of that actual score in the producer's direction.
pub(super) fn producer_score_matches(
    connection: &mut Connection,
    score: &str,
    stored: f64,
    reencoded: bool,
) -> Result<bool> {
    if finite_score(score)? == stored {
        return Ok(true);
    }
    if !reencoded {
        return Ok(false);
    }
    let encoded: String = redis::cmd("EVAL_RO")
        .arg("return cjson.encode(tonumber(ARGV[1]))")
        .arg(0)
        .arg(score)
        .query(connection)
        .map_err(|_| Failure("workflow_score_encoding_failed"))?;
    Ok(finite_score(&encoded)? == stored)
}

fn expiry_score_is_safe(score: f64, stored: f64, now_ms: i64, physical_ms: i64) -> bool {
    let score_ms = score * 1000.0;
    score_ms > 0.0
        && score_ms <= physical_ms as f64
        && (score_ms > now_ms as f64) == (stored * 1000.0 > now_ms as f64)
}

fn index_score(record: &Record, member: &str) -> Result<Option<f64>> {
    record
        .members()?
        .iter()
        .find(|(item, _)| item == member)
        .map(|(_, score)| finite_score(score))
        .transpose()
}

fn artifact(value: &Json) -> Result<ArtifactRef> {
    ArtifactRef::from_value(value).map_err(|_| Failure("invalid_workflow_artifact_reference"))
}

fn parent_ref(
    kind: ArtifactKind,
    id: &str,
    composition: &Json,
    lineage: &Json,
) -> Result<Option<ArtifactRef>> {
    if composition.is_null() {
        return Ok(None);
    }
    let source = artifact(&composition["source"]["artifact"])?;
    let [edge] = lineage.as_array().map(Vec::as_slice).unwrap_or_default() else {
        return Err(Failure("workflow_lineage_mismatch"));
    };
    let from = artifact(&edge["from"])?;
    if from.kind() != kind
        || from.id() != id
        || edge["relation"].as_str() != Some("derived_from")
        || artifact(&edge["to"])? != source
    {
        return Err(Failure("workflow_lineage_mismatch"));
    }
    Ok(Some(source))
}

#[derive(Default)]
struct References {
    saved: BTreeMap<String, SavedDefinition>,
    reports: BTreeMap<String, Json>,
    staged: BTreeMap<String, StagedRecord>,
    staged_tenants: BTreeMap<String, TenantId>,
}

impl References {
    fn live_definition(&self, owner: &TenantId, id: &str) -> Result<&SavedDefinition> {
        self.saved
            .get(&saved_key("definition", owner, Some(id)))
            .ok_or(Failure("saved_definition_authority_missing"))
    }

    fn saved_source(&self, owner: &TenantId, source: &ArtifactRef, input: &Json) -> Result<()> {
        let parts = parse_composite_artifact_id(source.id(), 2)
            .map_err(|_| Failure("invalid_saved_report_reference"))?;
        let (id, run) = (saved_id(&parts[0])?, saved_id(&parts[1])?);
        let report = self
            .reports
            .get(&report_key(owner, id, run))
            .ok_or(Failure("linked_saved_report_missing"))?;
        let details = &input["details"];
        let revision = report["revision"]
            .as_u64()
            .filter(|revision| *revision > 0)
            .ok_or(Failure("linked_saved_report_identity_mismatch"))?;
        let status = report["status"]
            .as_str()
            .filter(|status| matches!(*status, "baseline_initialized" | "compared"))
            .ok_or(Failure("linked_saved_report_identity_mismatch"))?;
        let query = report["observation"]["window"]["query"]
            .as_str()
            .filter(|query| !query.trim().is_empty())
            .ok_or(Failure("linked_saved_report_identity_mismatch"))?;
        if details["search_id"].as_str() != Some(id)
            || details["run_id"].as_str() != Some(run)
            || details["revision"].as_u64() != Some(revision)
            || details["report_status"].as_str() != Some(status)
            || input["query"].as_str() != Some(query)
        {
            return Err(Failure("linked_saved_report_identity_mismatch"));
        }
        Ok(())
    }

    fn validate_staged_composition(&self, record: &StagedRecord) -> Result<bool> {
        let value = record.value();
        let Some(source) = parent_ref(
            ArtifactKind::StagedSearch,
            record.id().as_str(),
            &value["composition"],
            &value["lineage"],
        )?
        else {
            return Ok(false);
        };
        if source.kind() != ArtifactKind::SavedReport {
            return Err(Failure("unsupported_staged_source_kind"));
        }
        self.saved_source(&record.tenant(), &source, &value["composition"]["source"])?;
        Ok(true)
    }

    fn validate_research_composition(&self, census: &Census) -> Result<usize> {
        let mut links = 0;
        for job in census.jobs.values() {
            let workflow = &job.data.workflow;
            let Some(composition) = workflow.get("composition") else {
                continue;
            };
            let lineage = workflow
                .get("lineage")
                .ok_or(Failure("workflow_lineage_mismatch"))?;
            let Some(source) = parent_ref(
                ArtifactKind::ResearchJob,
                &job.data.job_id,
                composition,
                lineage,
            )?
            else {
                return Err(Failure("workflow_lineage_mismatch"));
            };
            match source.kind() {
                ArtifactKind::SavedReport => {
                    self.saved_source(&job.tenant, &source, &composition["source"])?
                }
                ArtifactKind::StagedSearch => {
                    let record = self
                        .staged
                        .get(&staged_key("record", &job.tenant, Some(source.id())))
                        .ok_or(Failure("linked_staged_record_missing"))?;
                    let details = &composition["source"]["details"];
                    let selected = record.value()["selected_result_attempt_id"]
                        .as_str()
                        .ok_or(Failure("linked_staged_record_identity_mismatch"))?;
                    let attempt = record.value()["stages"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|stage| stage["attempts"].as_array())
                        .flatten()
                        .find(|attempt| attempt["attempt_id"].as_str() == Some(selected))
                        .ok_or(Failure("linked_staged_record_identity_mismatch"))?;
                    if details["operation_id"].as_str() != Some(source.id())
                        || details["selected_attempt_id"].as_str() != Some(selected)
                        || details["selected_snapshot"] != attempt["cursor"]
                    {
                        return Err(Failure("linked_staged_record_identity_mismatch"));
                    }
                    let cursor = attempt["cursor"]
                        .as_str()
                        .ok_or(Failure("linked_staged_record_identity_mismatch"))?;
                    census.validate_snapshot_link(
                        &job.tenant,
                        Some(cursor),
                        attempt["query_id"].as_str(),
                    )?;
                }
                ArtifactKind::Snapshot => census.validate_snapshot_link(
                    &job.tenant,
                    Some(source.id()),
                    composition["source"]["details"]["query_id"].as_str(),
                )?,
                _ => return Err(Failure("unsupported_research_source_kind")),
            }
            links += 1;
        }
        Ok(links)
    }
}

fn validate_saved_event(entries: &StreamEntries) -> Result<usize> {
    let mut identities = BTreeSet::new();
    let mut prior = Cursor::zero();
    for (id, fields) in entries {
        let cursor = Cursor::new(id.as_str()).map_err(|_| Failure("invalid_saved_event_cursor"))?;
        let [field, raw] = fields.as_slice() else {
            return Err(Failure("invalid_saved_event_payload"));
        };
        if field != b"payload" || cursor <= prior {
            return Err(Failure("invalid_saved_event_payload"));
        }
        let value =
            ssx_json::from_slice(raw).map_err(|_| Failure("invalid_saved_event_payload"))?;
        let event =
            Event::from_payload(value).map_err(|_| Failure("invalid_saved_event_payload"))?;
        let value = event.payload();
        let id = saved_id(
            value["saved_search_id"]
                .as_str()
                .ok_or(Failure("invalid_saved_event_identity"))?,
        )?;
        let definition = artifact(&value["saved_search"])?;
        let event_id = value["event_id"]
            .as_str()
            .ok_or(Failure("invalid_saved_event_identity"))?;
        if definition.kind() != ArtifactKind::SavedSearch
            || definition.id() != id
            || event.kind().is_none()
            || !identities.insert(event_id.to_owned())
        {
            return Err(Failure("invalid_saved_event_identity"));
        }
        if let Some(run) = value["run_id"].as_str() {
            let report = artifact(&value["run"])?;
            let parts = parse_composite_artifact_id(report.id(), 2)
                .map_err(|_| Failure("invalid_saved_event_identity"))?;
            if report.kind() != ArtifactKind::SavedReport
                || parts.as_slice() != [id, saved_id(run)?]
            {
                return Err(Failure("invalid_saved_event_identity"));
            }
        } else if !value["run_id"].is_null() || !value["run"].is_null() {
            return Err(Failure("invalid_saved_event_identity"));
        }
        // Events deliberately outlive some referenced reports or deleted definitions.
        prior = cursor;
    }
    Ok(entries.len())
}

pub(super) fn validate(
    connection: &mut Connection,
    census: &Census,
    deadline: Instant,
) -> Result<Summary> {
    let mut summary = Summary::default();
    let mut references = References::default();
    for (key, record) in &census.records {
        if Instant::now() >= deadline {
            return Err(Failure("inventory_deadline"));
        }
        let super::Kind::Workflow(kind) = record.kind else {
            continue;
        };
        match kind {
            Kind::Definition => {
                let (owner, id) = saved_pair(saved_parts(key)?.1)?;
                let definition = SavedDefinition::from_payload(&payload(record)?)
                    .map_err(|_| Failure("invalid_saved_definition"))?;
                if definition.tenant != owner.as_str()
                    || definition.search_id != id
                    || definition.deleted
                    || definition.revision == 0
                {
                    return Err(Failure("saved_definition_identity_mismatch"));
                }
                if definition.lease_token.is_some()
                    || definition.lease_expires_at.get() > census.now_ms as f64 / 1000.0
                {
                    return Err(Failure("undrained_workflow_authority"));
                }
                require_horizon(record, definition.expires_at.get())?;
                references.saved.insert(key.clone(), definition);
                summary.saved_definitions += 1;
            }
            Kind::Report => {
                let (_, id, run) = report_identity(saved_parts(key)?.1)?;
                let value = payload(record)?;
                if value["search_id"].as_str() != Some(id)
                    || value["run_id"].as_str() != Some(run)
                    || value["revision"]
                        .as_u64()
                        .is_none_or(|revision| revision == 0)
                    || !value["observation"].is_object()
                {
                    return Err(Failure("saved_report_identity_mismatch"));
                }
                number(&value["finished_at"])?;
                require_horizon(record, number(&value["expires_at"])?)?;
                references.reports.insert(key.clone(), value);
                summary.saved_reports += 1;
            }
            Kind::StagedRecord => {
                let record_value = StagedRecord::decode(record.bytes()?)
                    .map_err(|_| Failure("invalid_staged_record"))?;
                let owner = record_value.tenant();
                let id = record_value.id();
                let index = staged_key("index", &owner, None);
                if staged_key("record", &owner, Some(id.as_str())) != *key {
                    return Err(Failure("staged_record_identity_mismatch"));
                }
                if record_value.value()["state"].as_str() == Some("running")
                    || !record_value.value()["owner_token"].is_null()
                {
                    return Err(Failure("undrained_workflow_authority"));
                }
                require_horizon(record, record_value.expires_at())?;
                if references
                    .staged_tenants
                    .insert(index, owner.clone())
                    .is_some_and(|previous| previous != owner)
                {
                    return Err(Failure("staged_tenant_hash_collision"));
                }
                references.staged.insert(key.clone(), record_value);
                summary.staged_records += 1;
            }
            _ => (),
        }
    }
    if references.saved.is_empty() || references.staged.is_empty() {
        return Err(Failure("workflow_profile_missing_required_families"));
    }
    for (key, record) in &census.records {
        if Instant::now() >= deadline {
            return Err(Failure("inventory_deadline"));
        }
        let super::Kind::Workflow(kind) = record.kind else {
            continue;
        };
        match kind {
            Kind::DefinitionCount
            | Kind::DefinitionIndex
            | Kind::Recent
            | Kind::Due
            | Kind::SavedTenants
            | Kind::Tombstone
            | Kind::Report
            | Kind::ReportIndex
            | Kind::Baseline
            | Kind::ExpiryMarker => {
                validate_saved_index(connection, census, &references, key, record, kind)?;
                if kind == Kind::Tombstone {
                    summary.saved_tombstones += 1;
                }
            }
            Kind::Events => {
                tenant(saved_parts(key)?.1)?;
                let Value::Stream { entries, .. } = &record.value else {
                    return Err(Failure("invalid_saved_event_payload"));
                };
                summary.saved_events += validate_saved_event(entries)?;
            }
            Kind::Consumers => {
                tenant(saved_parts(key)?.1)?;
                for (consumer, score) in record.members()? {
                    ssx_infra::saved_events::codec::ConsumerId::new(consumer.as_str())
                        .map_err(|_| Failure("invalid_saved_consumer_identity"))?;
                    finite_score(score)?;
                }
            }
            Kind::LegacyAck | Kind::NativeAck => summary.saved_acknowledgement_keys += 1,
            Kind::StagedIndex | Kind::StagedReady | Kind::StagedTenant | Kind::StagedIdem => {
                validate_staged_index(connection, census, &references, key, record, kind)?;
            }
            Kind::StagedRecord => {
                if references.validate_staged_composition(&references.staged[key])? {
                    summary.saved_to_staged_links += 1;
                }
            }
            Kind::Definition => (),
        }
    }
    validate_discovery(census, &references, deadline)?;
    summary.research_source_links = references.validate_research_composition(census)?;
    acknowledgements::validate(census)?;
    Ok(summary)
}

fn validate_discovery(census: &Census, references: &References, deadline: Instant) -> Result<()> {
    for definition in references.saved.values() {
        if Instant::now() >= deadline {
            return Err(Failure("inventory_deadline"));
        }
        if definition.expires_at.get() * 1000.0 <= census.now_ms as f64 {
            continue;
        }
        let owner = tenant(&definition.tenant)?;
        let id = &definition.search_id;
        let definition_index = census
            .records
            .get(&saved_key("definitions", &owner, None))
            .ok_or(Failure("saved_definition_index_missing"))?;
        let tenant_index = census
            .records
            .get(keys::SAVED_TENANTS)
            .ok_or(Failure("saved_tenant_index_unbound"))?;
        let score =
            index_score(definition_index, id)?.ok_or(Failure("saved_definition_index_unbound"))?;
        if index_score(tenant_index, owner.as_str())?.is_none_or(|horizon| horizon < score) {
            return Err(Failure("saved_definition_index_unbound"));
        }
        let due = census
            .records
            .get(&saved_key("due", &owner, None))
            .map(|record| index_score(record, id))
            .transpose()?
            .flatten();
        if due != (!definition.paused).then(|| definition.next_due.get()) {
            return Err(Failure("saved_due_authority_mismatch"));
        }
    }
    for (key, record) in &references.staged {
        if Instant::now() >= deadline {
            return Err(Failure("inventory_deadline"));
        }
        let owner = record.tenant();
        let id = record.id();
        for stage in record.value()["stages"].as_array().into_iter().flatten() {
            for attempt in stage["attempts"].as_array().into_iter().flatten() {
                census.validate_snapshot_link(
                    &owner,
                    attempt["cursor"].as_str(),
                    attempt["query_id"].as_str(),
                )?;
            }
        }
        if record.expires_at() * 1000.0 <= census.now_ms as f64 {
            continue;
        }
        let index = census
            .records
            .get(&staged_key("index", &owner, None))
            .ok_or(Failure("staged_index_missing"))?;
        if index_score(index, id.as_str())?.is_none()
            || !census
                .records
                .contains_key(&staged_key("tenant", &owner, None))
        {
            return Err(Failure("staged_index_unbound"));
        }
        let ready = census
            .records
            .get(keys::STAGED_READY)
            .map(|record| index_score(record, key))
            .transpose()?
            .flatten();
        if ready.is_some() != (record.value()["state"].as_str() == Some("queued")) {
            return Err(Failure("staged_ready_state_mismatch"));
        }
    }
    Ok(())
}

fn validate_saved_index(
    connection: &mut Connection,
    census: &Census,
    references: &References,
    key: &str,
    record: &Record,
    kind: Kind,
) -> Result<()> {
    match kind {
        Kind::SavedTenants => {
            for (name, score) in record.members()? {
                let owner = tenant(name)?;
                let horizon = finite_score(score)?;
                let Some(index) = census.records.get(&saved_key("definitions", &owner, None))
                else {
                    // A legacy tenant hint can remain after its authoritative horizon passes.
                    if horizon * 1000.0 <= census.now_ms as f64 {
                        continue;
                    }
                    return Err(Failure("saved_tenant_index_unbound"));
                };
                if index
                    .members()?
                    .iter()
                    .any(|(_, expiry)| finite_score(expiry).is_ok_and(|t| t > horizon))
                {
                    return Err(Failure("saved_tenant_index_horizon"));
                }
            }
        }
        Kind::DefinitionCount => {
            let owner = tenant(saved_parts(key)?.1)?;
            let count = std::str::from_utf8(record.bytes()?)
                .ok()
                .and_then(|v| v.parse::<usize>().ok())
                .ok_or(Failure("invalid_saved_definition_count"))?;
            let actual = references
                .saved
                .values()
                .filter(|d| {
                    d.tenant == owner.as_str() && d.expires_at.get() * 1000.0 > census.now_ms as f64
                })
                .count();
            if count != actual {
                return Err(Failure("saved_definition_count_mismatch"));
            }
        }
        Kind::DefinitionIndex | Kind::Recent | Kind::Due => {
            let owner = tenant(saved_parts(key)?.1)?;
            for (id, score) in record.members()? {
                let definition = references.live_definition(&owner, saved_id(id)?)?;
                let matches = match kind {
                    Kind::DefinitionIndex => {
                        let authority = &census.records[&saved_key("definition", &owner, Some(id))];
                        let expiry = definition.expires_at.get();
                        // A schedule reset clears latest_run_id without rewriting the
                        // expiry index. A retained report still proves a prior claim
                        // could have rounded the durable expiry through cjson.
                        let has_retained_run = definition.latest_run_id.is_some()
                            || census
                                .records
                                .get(&saved_key("reports", &owner, Some(id)))
                                .map(Record::members)
                                .transpose()?
                                .is_some_and(|members| {
                                    members.iter().any(|(run, _)| {
                                        references
                                            .reports
                                            .get(&report_key(&owner, id, run))
                                            .and_then(|report| report["revision"].as_u64())
                                            .is_some_and(|revision| revision < definition.revision)
                                    })
                                });
                        expiry_score_is_safe(
                            finite_score(score)?,
                            expiry,
                            census.now_ms,
                            authority.expiry_ms,
                        ) && producer_score_matches(connection, score, expiry, has_retained_run)?
                    }
                    Kind::Recent => producer_score_matches(
                        connection,
                        score,
                        definition.created_at.get(),
                        definition.latest_run_id.is_some(),
                    )?,
                    Kind::Due if !definition.paused => {
                        finite_score(score)? == definition.next_due.get()
                    }
                    _ => return Err(Failure("saved_due_authority_mismatch")),
                };
                if !matches {
                    return Err(Failure("saved_index_score_mismatch"));
                }
            }
        }
        Kind::Tombstone => {
            let (owner, id) = saved_pair(saved_parts(key)?.1)?;
            let revision = match payload(record)? {
                Json::Object(value) => value.get("revision").and_then(Json::as_u64),
                number => number.as_u64(),
            };
            if revision.is_none_or(|revision| revision == 0)
                || references
                    .saved
                    .contains_key(&saved_key("definition", &owner, Some(id)))
            {
                return Err(Failure("saved_tombstone_authority_mismatch"));
            }
        }
        Kind::Report => {
            let (owner, id, run) = report_identity(saved_parts(key)?.1)?;
            let definition = references.live_definition(&owner, id)?;
            let report = &references.reports[key];
            let index = census
                .records
                .get(&saved_key("reports", &owner, Some(id)))
                .ok_or(Failure("saved_report_index_missing"))?;
            if report["revision"]
                .as_u64()
                .is_none_or(|rev| rev > definition.revision)
                || index_score(index, run)? != Some(number(&report["finished_at"])?)
                || index.expiry_ms < record.expiry_ms
            {
                return Err(Failure("saved_report_binding_mismatch"));
            }
        }
        Kind::ReportIndex => {
            let (owner, id) = saved_pair(saved_parts(key)?.1)?;
            references.live_definition(&owner, id)?;
            for (run, score) in record.members()? {
                let report = references
                    .reports
                    .get(&report_key(&owner, id, saved_id(run)?))
                    .ok_or(Failure("saved_report_index_unbound"))?;
                if finite_score(score)? != number(&report["finished_at"])? {
                    return Err(Failure("saved_report_index_horizon"));
                }
            }
        }
        Kind::Baseline => {
            let (owner, id) = saved_pair(saved_parts(key)?.1)?;
            references.live_definition(&owner, id)?;
            let value = payload(record)?;
            let expiry = baseline_expiry(&value).map_err(|_| Failure("invalid_saved_baseline"))?;
            require_horizon(record, expiry)?;
        }
        Kind::ExpiryMarker => {
            saved_pair(saved_parts(key)?.1)?;
            if record.bytes()? != b"1" {
                return Err(Failure("invalid_saved_expiry_marker"));
            }
        }
        _ => unreachable!("saved index kind"),
    }
    Ok(())
}

fn validate_staged_index(
    connection: &mut Connection,
    census: &Census,
    references: &References,
    key: &str,
    record: &Record,
    kind: Kind,
) -> Result<()> {
    match kind {
        Kind::StagedReady => {
            for (target, score) in record.members()? {
                let staged = references
                    .staged
                    .get(target)
                    .ok_or(Failure("staged_ready_unbound"))?;
                if staged.value()["state"].as_str() != Some("queued") || finite_score(score)? < 0.0
                {
                    return Err(Failure("staged_ready_state_mismatch"));
                }
            }
        }
        Kind::StagedIndex => {
            let owner = references
                .staged_tenants
                .get(key)
                .ok_or(Failure("staged_tenant_index_unbound"))?;
            if record.members()?.len() > 32 {
                return Err(Failure("staged_index_quota_mismatch"));
            }
            for (id, score) in record.members()? {
                let key = staged_key("record", owner, Some(id));
                let staged = references
                    .staged
                    .get(&key)
                    .ok_or(Failure("staged_index_unbound"))?;
                let expiry = staged.expires_at();
                // A queued record with no attempts has no completed claim rewrite.
                let was_claimed = staged.state() != "queued"
                    || staged.value()["stages"].as_array().is_some_and(|stages| {
                        stages.iter().any(|stage| {
                            stage["attempts"]
                                .as_array()
                                .is_some_and(|attempts| !attempts.is_empty())
                        })
                    });
                if !expiry_score_is_safe(
                    finite_score(score)?,
                    expiry,
                    census.now_ms,
                    census.records[&key].expiry_ms,
                ) || !producer_score_matches(connection, score, expiry, was_claimed)?
                {
                    return Err(Failure("staged_index_score_mismatch"));
                }
            }
        }
        Kind::StagedTenant => {
            let (_, hash) = parts(key, STAGED).ok_or(Failure("staged_marker_invalid"))?;
            if !staged_hash(hash, 24)
                || record.bytes()? != b"1"
                || !references
                    .staged_tenants
                    .contains_key(&format!("{STAGED}index:{hash}"))
            {
                return Err(Failure("staged_marker_unbound"));
            }
        }
        Kind::StagedIdem => {
            let (_, suffix) = parts(key, STAGED).ok_or(Failure("staged_alias_invalid"))?;
            let (owner, digest) = suffix
                .split_once(':')
                .ok_or(Failure("staged_alias_invalid"))?;
            let value = payload(record)?;
            let target = value["record_key"]
                .as_str()
                .ok_or(Failure("staged_alias_invalid"))?;
            let staged = references
                .staged
                .get(target)
                .ok_or(Failure("staged_alias_unbound"))?;
            let index_key = staged_key("index", &staged.tenant(), None);
            if !staged_hash(owner, 24)
                || !staged_hash(digest, 64)
                || value.as_object().is_none_or(|fields| fields.len() != 1)
                || index_key.strip_prefix("mcp:staged:v1:index:") != Some(owner)
            {
                return Err(Failure("staged_alias_binding_mismatch"));
            }
            if census.records[target].expiry_ms < record.expiry_ms {
                return Err(Failure("staged_alias_outlives_target"));
            }
        }
        _ => unreachable!("staged index kind"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::expiry_score_is_safe;

    #[test]
    fn workflow_expiry_scores_preserve_live_classification_and_physical_deadline() {
        let boundary = 1_797_733_413_124;
        let score = 1_797_733_413.124_029_9;
        let stored = 1_797_733_413.124;
        assert!(expiry_score_is_safe(
            score,
            stored,
            boundary - 1,
            boundary + 1
        ));
        assert!(!expiry_score_is_safe(score, stored, boundary, boundary + 1));
        assert!(!expiry_score_is_safe(stored, score, boundary, boundary + 1));
        assert!(!expiry_score_is_safe(score, stored, boundary - 1, boundary));
        assert!(expiry_score_is_safe(
            score,
            stored,
            boundary + 1,
            boundary + 2
        ));
    }
}
