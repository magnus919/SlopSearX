//! Bounded offline census and exact forward and reverse projections.
#[path = "mixed.rs"]
mod mixed;
#[path = "old_writer.rs"]
mod old_writer;
pub(super) use old_writer::Witness;
#[path = "workflows.rs"]
mod workflows;

use super::{Failure, Profile, Result, hash};
use redis::Connection;
use serde::{Deserialize, Serialize};
use ssx_domain::{JobId, SnapshotId, TenantId, research::ResearchJob, storage};
use ssx_infra::valkey::keys;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

const MAX_KEYS: usize = 1024;
const MAX_PAGES: usize = 256;
const MAX_VALUE: usize = 1_048_576;
const MAX_MEMBERS: usize = 1024;
const MAX_RETAINED_BYTES: usize = 16 * 1024 * 1024;
const CENSUS_BUDGET: Duration = Duration::from_secs(20);
const MAX_EPOCH_MS: i64 = (1_i64 << 53) - 1;

const LEGACY: &str = "mcp:idem:";
const NATIVE: &str = "mcp:idem-v2:";
const RECENT: &str = "mcp:recent:v1:";
const READY: &str = "mcp:ready:v1:tenant:";
const READY_CURSOR: &str = "mcp:ready:v1:cursor";
const SCOPED_READY_CURSOR: &str = "mcp:ready:v1:scoped-cursor:";

const READ_STRING: &str = "
return {redis.call('GETRANGE', KEYS[1], 0, ARGV[1]), redis.call('PEXPIRETIME', KEYS[1])}";

// Lua can report an error after a write. Any unconfirmed reply discards this
// disposable candidate. Reconciliation and publication require a fresh readback.
const PROJECT: &str = r#"
if #KEYS == 0 or #KEYS % 5 ~= 0 or #ARGV * 5 ~= #KEYS * 4 then return 0 end
local time = redis.call('TIME')
local now = tonumber(time[1]) * 1000 + math.floor(tonumber(time[2]) / 1000)
for i = 1, #KEYS, 5 do
    local j = ((i - 1) / 5) * 4 + 1
    local alias_expiry = tonumber(ARGV[j + 1])
    local job_expiry = tonumber(ARGV[j + 3])
    if not alias_expiry or not job_expiry or alias_expiry <= now or job_expiry < alias_expiry
        or redis.call('GET', KEYS[i]) ~= ARGV[j]
        or redis.call('PEXPIRETIME', KEYS[i]) ~= alias_expiry
        or redis.call('GET', KEYS[i + 1]) ~= ARGV[j + 2]
        or redis.call('PEXPIRETIME', KEYS[i + 1]) ~= job_expiry
        or redis.call('EXISTS', KEYS[i + 2], KEYS[i + 3], KEYS[i + 4]) ~= 0
    then return 0 end
end
local count = 0
for i = 1, #KEYS, 5 do
    local j = ((i - 1) / 5) * 4 + 1
    if not redis.call('SET', KEYS[i + 2], ARGV[j], 'PXAT', ARGV[j + 1], 'NX') then
        return 0
    end
    count = count + 1
end
return count
"#;

#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Forward,
    Rollback,
}

#[derive(Debug, Clone, Copy, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Job,
    Snapshot,
    LegacyAlias,
    NativeAlias,
    Recent,
    Ready,
    ReadyTenants,
    ReadyTurn,
    ReadyCursor,
    Workflow(workflows::Kind),
    Mixed(mixed::Kind),
}

impl Kind {
    fn of(key: &str, profile: Profile) -> Result<Self> {
        if profile.workflows()
            && let Some(kind) = workflows::Kind::of(key)?
        {
            return Ok(Self::Workflow(kind));
        }
        if profile == Profile::Mixed
            && let Some(kind) = mixed::Kind::of(key)?
        {
            return Ok(Self::Mixed(kind));
        }
        if key.starts_with("mcp:joblease:")
            || key.starts_with("mcp:jobcancel:")
            || key == "mcp:ready:v1:reconcile-lock"
            || key.starts_with("mcp:ready:v1:scoped-reconcile-lock:")
        {
            return Err(Failure("undrained_research_authority"));
        }
        if key == keys::RESEARCH_READY_TENANTS {
            return Ok(Self::ReadyTenants);
        }
        if key == keys::RESEARCH_READY_SEQUENCE {
            return Ok(Self::ReadyTurn);
        }
        if key == READY_CURSOR {
            return Ok(Self::ReadyCursor);
        }
        if let Some(scope) = key.strip_prefix(SCOPED_READY_CURSOR) {
            if scope.len() != 64
                || !scope
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            {
                return Err(Failure("invalid_ready_cursor_identity"));
            }
            return Ok(Self::ReadyCursor);
        }
        [
            ("mcp:job:", Self::Job),
            ("mcp:snapshot:", Self::Snapshot),
            (LEGACY, Self::LegacyAlias),
            (NATIVE, Self::NativeAlias),
            (RECENT, Self::Recent),
            (READY, Self::Ready),
        ]
        .into_iter()
        .find_map(|(prefix, kind)| key.starts_with(prefix).then_some(kind))
        .ok_or(Failure("unsupported_state_family"))
    }

    fn sorted_set(self) -> bool {
        matches!(self, Self::Recent | Self::Ready | Self::ReadyTenants)
            || matches!(self, Self::Workflow(kind) if kind.sorted_set())
            || matches!(self, Self::Mixed(mixed::Kind::RetrievalIndex))
    }
}

#[derive(Debug, Clone, Eq, PartialEq, Serialize)]
struct Observation {
    kind: Kind,
    key_sha256: String,
    value_sha256: String,
    absolute_expiry_ms: i64,
}

#[derive(Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Summary {
    pub records: usize,
    pub jobs: usize,
    pub snapshots: usize,
    pub tenants: usize,
    pub legacy_aliases: usize,
    pub native_aliases: usize,
    pub index_members: usize,
    pub ready_cursors: usize,
    pub earliest_absolute_expiry_ms: Option<i64>,
    pub latest_absolute_expiry_ms: Option<i64>,
    pub inventory_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    workflows: Option<workflows::Summary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mixed: Option<mixed::Summary>,
}

#[derive(Clone, Eq, PartialEq)]
enum Value {
    String(Vec<u8>),
    SortedSet(Vec<(String, String)>),
    Hash(BTreeMap<String, String>),
    Stream {
        dump: Vec<u8>,
        entries: workflows::StreamEntries,
    },
}

#[derive(Clone, Eq, PartialEq)]
struct Record {
    kind: Kind,
    value: Value,
    expiry_ms: i64,
}

impl Record {
    fn bytes(&self) -> Result<&[u8]> {
        match &self.value {
            Value::String(bytes) => Ok(bytes),
            _ => Err(Failure("record_type_mismatch")),
        }
    }

    fn members(&self) -> Result<&[(String, String)]> {
        match &self.value {
            Value::SortedSet(members) => Ok(members),
            _ => Err(Failure("record_type_mismatch")),
        }
    }

    fn observation(&self, key: &str) -> Observation {
        let value_sha256 = match &self.value {
            Value::String(bytes) => hash(bytes),
            Value::SortedSet(members) => hash(&serde_json::to_vec(members).unwrap()),
            Value::Hash(fields) => hash(&serde_json::to_vec(fields).unwrap()),
            Value::Stream { dump, .. } => hash(dump),
        };
        Observation {
            kind: self.kind,
            key_sha256: hash(key.as_bytes()),
            value_sha256,
            absolute_expiry_ms: self.expiry_ms,
        }
    }
}

fn tenant(raw: &str) -> Result<TenantId> {
    if raw.contains(':') {
        return Err(Failure("ambiguous_legacy_identity"));
    }
    TenantId::new(raw).map_err(|_| Failure("invalid_tenant_identity"))
}

fn split_pair(raw: &str) -> Result<(TenantId, &str)> {
    let (tenant_name, id) = raw
        .split_once(':')
        .ok_or(Failure("invalid_record_identity"))?;
    if id.is_empty() || id.contains(':') {
        return Err(Failure("ambiguous_legacy_identity"));
    }
    Ok((tenant(tenant_name)?, id))
}

fn native_pair(raw: &str) -> Result<(TenantId, &str)> {
    let (length, remainder) = raw
        .split_once(':')
        .ok_or(Failure("invalid_alias_identity"))?;
    let width = length
        .parse::<usize>()
        .map_err(|_| Failure("invalid_alias_identity"))?;
    let (tenant_name, suffix) = remainder
        .split_at_checked(width)
        .ok_or(Failure("invalid_alias_identity"))?;
    let id = suffix
        .strip_prefix(':')
        .ok_or(Failure("invalid_alias_identity"))?;
    if id.is_empty() || id.contains(':') {
        return Err(Failure("ambiguous_legacy_identity"));
    }
    Ok((tenant(tenant_name)?, id))
}

fn wall_ms(connection: &mut Connection) -> Result<i64> {
    let (second, micros): (i64, i64) = redis::cmd("TIME")
        .query(connection)
        .map_err(|_| Failure("store_observation_failed"))?;
    let now = second
        .checked_mul(1000)
        .and_then(|value| value.checked_add(micros / 1000))
        .filter(|value| (1..=MAX_EPOCH_MS).contains(value))
        .ok_or(Failure("invalid_store_clock"))?;
    if !(0..1_000_000).contains(&micros) {
        return Err(Failure("invalid_store_clock"));
    }
    Ok(now)
}

fn names(connection: &mut Connection, deadline: Instant) -> Result<BTreeSet<String>> {
    let mut output = BTreeSet::new();
    let mut cursor = 0_u64;
    for _ in 0..MAX_PAGES {
        if Instant::now() >= deadline {
            return Err(Failure("inventory_deadline"));
        }
        let (next, page): (u64, Vec<String>) = redis::cmd("SCAN")
            .arg(cursor)
            .arg("COUNT")
            .arg(64)
            .query(connection)
            .map_err(|_| Failure("store_observation_failed"))?;
        if page.len() > MAX_KEYS || page.iter().any(|key| key.is_empty() || key.len() > 2048) {
            return Err(Failure("inventory_bound"));
        }
        output.extend(page);
        if output.len() > MAX_KEYS {
            return Err(Failure("inventory_bound"));
        }
        if next == 0 {
            let count: usize = redis::cmd("DBSIZE")
                .query(connection)
                .map_err(|_| Failure("store_observation_failed"))?;
            return if count == output.len() {
                Ok(output)
            } else {
                Err(Failure("inventory_changed"))
            };
        }
        cursor = next;
    }
    Err(Failure("inventory_bound"))
}

fn read(connection: &mut Connection, key: &str, now: i64, profile: Profile) -> Result<Record> {
    let kind = Kind::of(key, profile)?;
    let (value, expiry_ms) = if let Kind::Mixed(kind) = kind
        && let Some(observation) = mixed::read(connection, key, kind)?
    {
        observation
    } else if kind == Kind::Workflow(workflows::Kind::Events) {
        workflows::stream(connection, key)?
    } else if kind.sorted_set() {
        let members: Vec<(String, String)> = redis::cmd("ZRANGE")
            .arg(key)
            .arg(0)
            .arg(MAX_MEMBERS)
            .arg("WITHSCORES")
            .query(connection)
            .map_err(|_| Failure("record_type_mismatch"))?;
        if members.is_empty() || members.len() > MAX_MEMBERS {
            return Err(Failure("index_inventory_bound"));
        }
        let expiry = redis::cmd("PEXPIRETIME")
            .arg(key)
            .query(connection)
            .map_err(|_| Failure("store_observation_failed"))?;
        (Value::SortedSet(members), expiry)
    } else {
        let (raw, expiry): (Vec<u8>, i64) = redis::cmd("EVAL_RO")
            .arg(READ_STRING)
            .arg(1)
            .arg(key)
            .arg(MAX_VALUE)
            .query(connection)
            .map_err(|_| Failure("record_type_mismatch"))?;
        if raw.is_empty() || raw.len() > MAX_VALUE {
            return Err(Failure("record_size_or_expiry"));
        }
        (Value::String(raw), expiry)
    };
    let expected_persistent = matches!(
        kind,
        Kind::Ready | Kind::ReadyTenants | Kind::ReadyTurn | Kind::ReadyCursor
    );
    let expiry_valid = match kind {
        Kind::Workflow(kind) => kind.expiry_valid(expiry_ms, now),
        _ if expected_persistent => expiry_ms == -1,
        _ => (now + 1..=MAX_EPOCH_MS).contains(&expiry_ms),
    };
    if !expiry_valid {
        return Err(Failure("record_expiry_mismatch"));
    }
    Ok(Record {
        kind,
        value,
        expiry_ms,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Alias {
    job_id: String,
}

struct Job {
    tenant: TenantId,
    data: ResearchJob,
}

impl Job {
    fn key(&self, kind: &str, id: &str) -> String {
        keys::research(kind, &self.tenant, id).unwrap()
    }
}

pub struct Census {
    pub profile: Profile,
    now_ms: i64,
    workflow: Option<workflows::Summary>,
    mixed: Option<mixed::Summary>,
    records: BTreeMap<String, Record>,
    jobs: BTreeMap<String, Job>,
    snapshots: BTreeMap<String, (String, usize)>,
}

impl Census {
    pub fn capture(connection: &mut Connection, profile: Profile) -> Result<Self> {
        let deadline = Instant::now() + CENSUS_BUDGET;
        let now = wall_ms(connection)?;
        let mut records = BTreeMap::new();
        let mut jobs = BTreeMap::new();
        let mut snapshots = BTreeMap::new();
        let mut retained_bytes = 0;
        for key in names(connection, deadline)? {
            if Instant::now() >= deadline {
                return Err(Failure("inventory_deadline"));
            }
            let record = read(connection, &key, now, profile)?;
            let size = match &record.value {
                Value::String(bytes) => bytes.len(),
                Value::SortedSet(members) => members
                    .iter()
                    .map(|(member, score)| member.len() + score.len())
                    .sum(),
                Value::Hash(fields) => fields.iter().map(|(k, v)| k.len() + v.len()).sum(),
                Value::Stream { dump, entries } => {
                    dump.len()
                        + entries
                            .iter()
                            .map(|(id, fields)| {
                                id.len() + fields.iter().map(Vec::len).sum::<usize>()
                            })
                            .sum::<usize>()
                }
            };
            retained_bytes += key.len() + size;
            if retained_bytes > MAX_RETAINED_BYTES {
                return Err(Failure("inventory_bound"));
            }
            match record.kind {
                Kind::Job => {
                    let (tenant, id) = split_pair(key.strip_prefix("mcp:job:").unwrap())?;
                    let value = ssx_json::from_slice(record.bytes()?)
                        .map_err(|_| Failure("invalid_job_payload"))?;
                    let data = ResearchJob::from_payload(value)
                        .map_err(|_| Failure("invalid_job_payload"))?;
                    if JobId::new(id).is_err()
                        || data.job_id != id
                        || data.tenant != tenant.as_str()
                    {
                        return Err(Failure("job_identity_mismatch"));
                    }
                    if data.state == "running"
                        || data.lease_token.is_some()
                        || data.owner_id.is_some()
                    {
                        return Err(Failure("undrained_research_authority"));
                    }
                    // Initialized ledgers must cover their retained evidence. A
                    // zero-delta transition preserves legacy records and allows
                    // conservative charges above the evidence or a lowered ceiling.
                    if !data.budget_limits.is_empty() {
                        data.validate_transition(&data)
                            .map_err(|_| Failure("undercharged_research_budget"))?;
                    }
                    jobs.insert(key.clone(), Job { tenant, data });
                }
                Kind::Snapshot => {
                    let (tenant, id) = split_pair(key.strip_prefix("mcp:snapshot:").unwrap())?;
                    let value = ssx_json::from_slice(record.bytes()?)
                        .map_err(|_| Failure("invalid_snapshot_payload"))?;
                    let snapshot = storage::snapshot::decode(value)
                        .map_err(|_| Failure("invalid_snapshot_payload"))?;
                    if snapshot.id().as_str() != id || snapshot.tenant() != &tenant {
                        return Err(Failure("snapshot_identity_mismatch"));
                    }
                    let logical = snapshot
                        .expires_at()
                        .ok_or(Failure("snapshot_expiry_missing"))?;
                    if logical.timestamp().seconds() * 1000.0 > record.expiry_ms as f64 {
                        return Err(Failure("snapshot_expiry_mismatch"));
                    }
                    snapshots.insert(
                        key.clone(),
                        (snapshot.query_id().as_str().to_owned(), snapshot.total()),
                    );
                }
                Kind::ReadyTurn => {
                    let body = std::str::from_utf8(record.bytes()?)
                        .map_err(|_| Failure("invalid_ready_turn"))?;
                    body.parse::<u64>()
                        .map_err(|_| Failure("invalid_ready_turn"))?;
                }
                Kind::ReadyCursor => {
                    let body = std::str::from_utf8(record.bytes()?)
                        .map_err(|_| Failure("invalid_ready_cursor"))?;
                    let offset = body
                        .parse::<u64>()
                        .map_err(|_| Failure("invalid_ready_cursor"))?;
                    if body != offset.to_string() {
                        return Err(Failure("invalid_ready_cursor"));
                    }
                }
                _ => (),
            }
            records.insert(key, record);
        }
        if (profile == Profile::Research && jobs.is_empty())
            || names(connection, deadline)?
                .into_iter()
                .ne(records.keys().cloned())
        {
            return Err(Failure("inventory_empty_or_changed"));
        }
        let mut census = Self {
            profile,
            now_ms: now,
            workflow: None,
            mixed: None,
            records,
            jobs,
            snapshots,
        };
        census.validate_links()?;
        if profile.workflows() {
            census.workflow = Some(workflows::validate(connection, &census, deadline)?);
        }
        if profile == Profile::Mixed {
            census.mixed = Some(mixed::validate(connection, &census, deadline)?);
        }
        Ok(census)
    }

    fn validate_links(&self) -> Result<()> {
        let mut ready_tenants = BTreeSet::new();
        let mut rotation = BTreeSet::new();
        for (key, record) in &self.records {
            match record.kind {
                Kind::LegacyAlias | Kind::NativeAlias => {
                    let (tenant, idem) = if record.kind == Kind::LegacyAlias {
                        split_pair(key.strip_prefix(LEGACY).unwrap())?
                    } else {
                        native_pair(key.strip_prefix(NATIVE).unwrap())?
                    };
                    let expected_key = if record.kind == Kind::LegacyAlias {
                        keys::research("idem", &tenant, idem).unwrap()
                    } else {
                        keys::research_idempotency_v2(&tenant, idem)
                    };
                    let alias: Alias = ssx_json::from_slice(record.bytes()?)
                        .map_err(|_| Failure("invalid_alias_payload"))?;
                    if expected_key != *key
                        || alias.job_id.contains(':')
                        || JobId::new(alias.job_id.as_str()).is_err()
                    {
                        return Err(Failure("alias_identity_mismatch"));
                    }
                    let canonical = keys::research("job", &tenant, &alias.job_id).unwrap();
                    let job = self
                        .jobs
                        .get(&canonical)
                        .ok_or(Failure("alias_authority_missing"))?;
                    if job.data.idempotency_key.as_deref() != Some(idem)
                        || self.records[&canonical].expiry_ms < record.expiry_ms
                    {
                        return Err(Failure("alias_binding_or_expiry_mismatch"));
                    }
                }
                Kind::Ready | Kind::Recent => {
                    let prefix = if record.kind == Kind::Ready {
                        READY
                    } else {
                        RECENT
                    };
                    let tenant = tenant(key.strip_prefix(prefix).unwrap())?;
                    if record.kind == Kind::Ready {
                        ready_tenants.insert(tenant.as_str().to_owned());
                    }
                    for (id, score) in record.members()? {
                        let score = finite_score(score)?;
                        let job_key = keys::research("job", &tenant, id).unwrap();
                        let job = self
                            .jobs
                            .get(&job_key)
                            .ok_or(Failure("unbound_index_member"))?;
                        if record.kind == Kind::Ready && job.data.state != "queued"
                            || record.kind == Kind::Recent && score != job.data.created_at.get()
                        {
                            return Err(Failure("index_state_mismatch"));
                        }
                    }
                }
                Kind::ReadyTenants => {
                    for (name, score) in record.members()? {
                        tenant(name)?;
                        finite_score(score)?;
                        rotation.insert(name.to_owned());
                    }
                }
                _ => (),
            }
        }
        if ready_tenants != rotation {
            return Err(Failure("ready_rotation_mismatch"));
        }
        let mut job_aliases = BTreeSet::new();
        for job in self.jobs.values() {
            if let Some(idem) = job
                .data
                .idempotency_key
                .as_deref()
                .filter(|value| !value.is_empty())
            {
                if idem.contains(':') {
                    return Err(Failure("ambiguous_legacy_identity"));
                }
                if !job_aliases.insert((job.tenant.as_str(), idem)) {
                    return Err(Failure("duplicate_job_alias_authority"));
                }
                let legacy = self.records.get(&job.key("idem", idem));
                let native = self
                    .records
                    .get(&keys::research_idempotency_v2(&job.tenant, idem));
                match (legacy, native) {
                    (None, None) => return Err(Failure("job_alias_missing")),
                    (Some(left), Some(right)) if left.expiry_ms != right.expiry_ms => {
                        return Err(Failure("alias_binding_or_expiry_mismatch"));
                    }
                    _ => (),
                }
            }
            for query in &job.data.queries {
                self.validate_snapshot_link(
                    &job.tenant,
                    query.cursor.as_deref(),
                    query.query_id.as_deref(),
                )?;
                for attempt in &query.attempts {
                    self.validate_snapshot_link(
                        &job.tenant,
                        attempt.cursor.as_deref(),
                        attempt.query_id.as_deref(),
                    )?;
                }
            }
        }
        Ok(())
    }

    fn validate_snapshot_link(
        &self,
        tenant: &TenantId,
        cursor: Option<&str>,
        declared_query: Option<&str>,
    ) -> Result<()> {
        let Some(cursor) = cursor else { return Ok(()) };
        SnapshotId::new(cursor).map_err(|_| Failure("linked_snapshot_identity"))?;
        let (actual_query, _) = self
            .snapshots
            .get(&keys::snapshot(tenant, cursor))
            .ok_or(Failure("linked_snapshot_missing"))?;
        if declared_query.is_some_and(|declared| declared != actual_query.as_str()) {
            return Err(Failure("linked_snapshot_query_mismatch"));
        }
        Ok(())
    }

    pub fn summary(&self) -> Summary {
        let observations: Vec<_> = self
            .records
            .iter()
            .map(|(key, record)| record.observation(key))
            .collect();
        let count = |kind| {
            self.records
                .values()
                .filter(|record| record.kind == kind)
                .count()
        };
        Summary {
            records: observations.len(),
            jobs: self.jobs.len(),
            snapshots: self.snapshots.len(),
            tenants: self
                .jobs
                .values()
                .map(|job| job.tenant.as_str())
                .collect::<BTreeSet<_>>()
                .len(),
            legacy_aliases: count(Kind::LegacyAlias),
            native_aliases: count(Kind::NativeAlias),
            ready_cursors: count(Kind::ReadyCursor),
            index_members: self
                .records
                .values()
                .filter_map(|record| record.members().ok())
                .map(|members| members.len())
                .sum(),
            earliest_absolute_expiry_ms: self
                .records
                .values()
                .map(|record| record.expiry_ms)
                .filter(|expiry| *expiry > 0)
                .min(),
            latest_absolute_expiry_ms: self
                .records
                .values()
                .map(|record| record.expiry_ms)
                .filter(|expiry| *expiry > 0)
                .max(),
            inventory_sha256: hash(&serde_json::to_vec(&observations).unwrap()),
            workflows: self.workflow.clone(),
            mixed: self.mixed.clone(),
        }
    }

    pub fn migration(&self, direction: Direction) -> Result<Migration<'_>> {
        let acknowledgements = if self.profile.workflows() {
            workflows::acknowledgements(self, direction)?
        } else {
            Vec::new()
        };
        let rows = self
            .jobs
            .iter()
            .filter_map(|(job_key, job)| {
                let idem = job
                    .data
                    .idempotency_key
                    .as_deref()
                    .filter(|value| !value.is_empty())?;
                let legacy = job.key("idem", idem);
                let native = keys::research_idempotency_v2(&job.tenant, idem);
                let (from, to, kind) = match direction {
                    Direction::Forward => (legacy, native, Kind::NativeAlias),
                    Direction::Rollback => (native, legacy, Kind::LegacyAlias),
                };
                if self.records.contains_key(&to) {
                    return None;
                }
                let source = &self.records[&from];
                Some(Projection {
                    from,
                    to,
                    kind,
                    job_key,
                    job: &self.records[job_key],
                    source,
                    lease: job.key("lease", &job.data.job_id),
                    cancel: job.key("cancel", &job.data.job_id),
                })
            })
            .collect();
        Ok(Migration {
            original: self,
            rows,
            acknowledgements,
        })
    }
}

fn finite_score(score: &str) -> Result<f64> {
    let score: f64 = score.parse().map_err(|_| Failure("invalid_index_score"))?;
    if !score.is_finite() {
        return Err(Failure("invalid_index_score"));
    }
    Ok(score)
}

struct Projection<'a> {
    from: String,
    to: String,
    kind: Kind,
    job_key: &'a str,
    job: &'a Record,
    source: &'a Record,
    lease: String,
    cancel: String,
}

pub struct Migration<'a> {
    original: &'a Census,
    rows: Vec<Projection<'a>>,
    acknowledgements: Vec<workflows::Acknowledgement>,
}

impl Migration<'_> {
    pub fn count(&self) -> usize {
        self.rows.len()
    }

    pub fn acknowledgement_count(&self) -> usize {
        self.acknowledgements.len()
    }

    pub fn apply(&self, connection: &mut Connection) -> Result<()> {
        self.apply_research(connection)?;
        workflows::apply_acknowledgements(connection, &self.acknowledgements)
    }

    fn apply_research(&self, connection: &mut Connection) -> Result<()> {
        if self.rows.is_empty() {
            return Ok(());
        }
        let mut command = redis::cmd("EVAL");
        command.arg(PROJECT).arg(self.rows.len() * 5);
        for row in &self.rows {
            command
                .arg(&row.from)
                .arg(row.job_key)
                .arg(&row.to)
                .arg(&row.lease)
                .arg(&row.cancel);
        }
        for row in &self.rows {
            command
                .arg(row.source.bytes()?)
                .arg(row.source.expiry_ms)
                .arg(row.job.bytes()?)
                .arg(row.job.expiry_ms);
        }
        let count: usize = command
            .query(connection)
            .map_err(|_| Failure("projection_outcome_unknown"))?;
        if count != self.rows.len() {
            return Err(Failure("projection_precondition_failed"));
        }
        Ok(())
    }

    pub fn reconcile(&self, candidate: &Census) -> Result<()> {
        let acknowledgements = self
            .acknowledgements
            .iter()
            .map(|row| (row.destination.as_str(), &row.expected))
            .collect::<BTreeMap<_, _>>();
        let new_acknowledgements = acknowledgements
            .keys()
            .filter(|key| !self.original.records.contains_key(**key))
            .count();
        if self.original.profile != candidate.profile
            || candidate.records.len()
                != self.original.records.len() + self.rows.len() + new_acknowledgements
            || self.original.records.iter().any(|(key, record)| {
                let expected = acknowledgements
                    .get(key.as_str())
                    .copied()
                    .unwrap_or(record);
                candidate.records.get(key) != Some(expected)
            })
            || acknowledgements
                .iter()
                .any(|(key, expected)| candidate.records.get(*key) != Some(*expected))
        {
            return Err(Failure("retained_inventory_differs"));
        }
        for row in &self.rows {
            let expected = Record {
                kind: row.kind,
                ..row.source.clone()
            };
            if candidate.records.get(&row.to) != Some(&expected) {
                return Err(Failure("projected_alias_differs"));
            }
        }
        Ok(())
    }
}
