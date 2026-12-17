//! Bounded research rollback rehearsal over the test-owned private Valkey.
use redis::Connection;
use serde::Deserialize;
use ssx_domain::{JobId, TenantId, research::ResearchJob};
use ssx_infra::valkey::keys;
use std::collections::{BTreeMap, BTreeSet};

const MAX_KEYS: usize = 64;
const MAX_VALUE: usize = 1_048_576;
const V2_PREFIX: &str = "mcp:idem-v2:";
const LEGACY_PREFIX: &str = "mcp:idem:";

// One reply distinguishes no record from a record that is empty, malformed or
// lacked a positive lifetime. PEXPIRETIME is the stored wall-clock deadline.
const READ: &str = "
local raw = redis.call('GETRANGE', KEYS[1], 0, ARGV[1])
return {raw, redis.call('PEXPIRETIME', KEYS[1])}";

// Preflight every row before any write. Apply only after the test owner has
// joined all writer processes. This is not a substitute for draining writers.
const APPLY: &str = r#"
if #KEYS ~= #ARGV or #KEYS == 0 or #KEYS % 4 ~= 0 then return -1 end
local now = redis.call('TIME')
local now_ms = tonumber(now[1]) * 1000 + math.floor(tonumber(now[2]) / 1000)
for i = 1, #KEYS, 4 do
  local expiry = tonumber(ARGV[i + 1])
  local job_expiry = tonumber(ARGV[i + 3])
  if not expiry or not job_expiry or expiry <= now_ms or job_expiry < expiry
    or redis.call('GET', KEYS[i]) ~= ARGV[i]
    or redis.call('PEXPIRETIME', KEYS[i]) ~= expiry
    or redis.call('GET', KEYS[i + 1]) ~= ARGV[i + 2]
    or redis.call('PEXPIRETIME', KEYS[i + 1]) ~= job_expiry
    or redis.call('EXISTS', KEYS[i + 3]) ~= 0 then
      return -1
  end
  local old = redis.call('GET', KEYS[i + 2])
  if old then
    local ok, parsed = pcall(cjson.decode, old)
    local incoming = cjson.decode(ARGV[i])
    if not ok or type(parsed) ~= 'table' or parsed.job_id ~= incoming.job_id
      or redis.call('PEXPIRETIME', KEYS[i + 2]) ~= expiry then
        return -2
    end
  end
end
local inserted = 0
for i = 1, #KEYS, 4 do
  if redis.call('SET', KEYS[i + 2], ARGV[i], 'PXAT', ARGV[i + 1], 'NX') then
    inserted = inserted + 1
  end
end
return inserted
"#;

#[derive(Debug, Eq, PartialEq)]
pub enum Stop {
    Changed,
    Conflict,
    Incomplete,
    Unavailable,
    Unrepresentable,
}

impl From<redis::RedisError> for Stop {
    fn from(_: redis::RedisError) -> Self {
        // A failed mutation may have committed. Before retry or legacy
        // admission, the next owner must reconcile all observed rows again.
        Self::Unavailable
    }
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct Retained {
    pub bytes: Vec<u8>,
    pub expiry_ms: i64,
}

pub fn retained(connection: &mut Connection, key: &str) -> Result<Option<Retained>, Stop> {
    let (bytes, expiry_ms): (Vec<u8>, i64) = redis::cmd("EVAL")
        .arg(READ)
        .arg(1)
        .arg(key)
        .arg(MAX_VALUE)
        .query(connection)?;
    match expiry_ms {
        -2 if bytes.is_empty() => Ok(None),
        1.. if !bytes.is_empty() && bytes.len() <= MAX_VALUE => {
            Ok(Some(Retained { bytes, expiry_ms }))
        }
        _ => Err(Stop::Incomplete),
    }
}

fn scan(connection: &mut Connection, prefix: &str) -> Result<BTreeSet<String>, Stop> {
    let mut cursor = 0_u64;
    let mut keys = BTreeSet::new();
    for _ in 0..MAX_KEYS {
        let (next, page): (u64, Vec<String>) = redis::cmd("SCAN")
            .arg(cursor)
            .arg("MATCH")
            .arg(format!("{prefix}*"))
            .arg("COUNT")
            .arg(32)
            .query(connection)?;
        if page.len() > MAX_KEYS
            || page
                .iter()
                .any(|key| key.len() > 2048 || !key.starts_with(prefix))
        {
            return Err(Stop::Incomplete);
        }
        keys.extend(page);
        if keys.len() > MAX_KEYS {
            return Err(Stop::Incomplete);
        }
        if next == 0 {
            return Ok(keys);
        }
        cursor = next;
    }
    Err(Stop::Incomplete)
}

fn identities(key: &str) -> Result<(TenantId, &str), Stop> {
    let (length, components) = key
        .strip_prefix(V2_PREFIX)
        .and_then(|s| s.split_once(':'))
        .ok_or(Stop::Incomplete)?;
    let length: usize = length.parse().map_err(|_| Stop::Incomplete)?;
    let (tenant, idempotency) = components
        .split_at_checked(length)
        .ok_or(Stop::Incomplete)?;
    let tenant = TenantId::new(tenant).map_err(|_| Stop::Incomplete)?;
    let idempotency = idempotency
        .strip_prefix(':')
        .filter(|value| !value.is_empty())
        .ok_or(Stop::Incomplete)?;
    if keys::research_idempotency_v2(&tenant, idempotency) != key {
        return Err(Stop::Incomplete);
    }
    // With colons in either component an old caller in a different tenant
    // could resolve the same v1 bytes, even when no collision is visible now.
    if tenant.as_str().contains(':') || idempotency.contains(':') {
        return Err(Stop::Unrepresentable);
    }
    Ok((tenant, idempotency))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mapping {
    job_id: String,
}

#[derive(Debug)]
struct Row {
    native_key: String,
    old_key: String,
    job_key: String,
    lease_key: String,
    mapping: Retained,
    job: Retained,
}

#[derive(Debug)]
pub struct Plan {
    rows: Vec<Row>,
    jobs: BTreeMap<String, Retained>,
}

impl Plan {
    pub fn capture(connection: &mut Connection) -> Result<Self, Stop> {
        let mut rows = Vec::new();
        let mut jobs = BTreeMap::new();
        for key in scan(connection, "mcp:job:")? {
            jobs.insert(
                key.clone(),
                retained(connection, &key)?.ok_or(Stop::Incomplete)?,
            );
        }
        for native_key in scan(connection, V2_PREFIX)? {
            let (tenant, idempotency) = identities(&native_key)?;
            let mapping = retained(connection, &native_key)?.ok_or(Stop::Incomplete)?;
            let parsed: Mapping =
                ssx_json::from_slice(&mapping.bytes).map_err(|_| Stop::Incomplete)?;
            let job_id = JobId::new(parsed.job_id.clone()).map_err(|_| Stop::Incomplete)?;
            if job_id.as_str().contains(':') {
                return Err(Stop::Incomplete);
            }
            let job_key = keys::research("job", &tenant, job_id.as_str()).unwrap();
            let job = jobs.get(&job_key).ok_or(Stop::Incomplete)?.clone();
            let decoded = decode_job(&job)?;
            if decoded.tenant != tenant.as_str()
                || decoded.job_id != job_id.as_str()
                || decoded.idempotency_key.as_deref() != Some(idempotency)
                || job.expiry_ms < mapping.expiry_ms
            {
                return Err(Stop::Incomplete);
            }
            rows.push(Row {
                old_key: keys::research("idem", &tenant, idempotency).unwrap(),
                lease_key: keys::research("lease", &tenant, job_id.as_str()).unwrap(),
                native_key,
                job_key,
                mapping,
                job,
            });
        }
        // Require every idempotent job in this fixture to contribute an exact
        // v2 row. Missing/expired/unadopted aliases are residual authority.
        let bound: BTreeSet<_> = rows.iter().map(|row| row.job_key.as_str()).collect();
        if rows.is_empty() || bound.len() != rows.len() {
            return Err(Stop::Incomplete);
        }
        for (key, raw) in &jobs {
            let job = decode_job(raw)?;
            let tenant = TenantId::new(job.tenant).map_err(|_| Stop::Incomplete)?;
            let id = JobId::new(job.job_id).map_err(|_| Stop::Incomplete)?;
            if id.as_str().contains(':')
                || keys::research("job", &tenant, id.as_str()).as_ref() != Some(key)
                || job.state == "running"
                || job.owner_id.is_some()
                || job.lease_token.is_some()
                || job
                    .idempotency_key
                    .as_ref()
                    .is_some_and(|id| !id.is_empty())
                    && !bound.contains(key.as_str())
            {
                return Err(Stop::Incomplete);
            }
        }
        Ok(Self { rows, jobs })
    }

    pub fn reverse(&self, connection: &mut Connection) -> Result<usize, Stop> {
        let legacy_keys = self.rows.iter().map(|row| row.old_key.clone()).collect();
        if !scan(connection, LEGACY_PREFIX)?.is_subset(&legacy_keys) {
            return Err(Stop::Incomplete);
        }
        if !scan(connection, "mcp:joblease:")?.is_empty()
            || !scan(connection, "mcp:jobcancel:")?.is_empty()
            || scan(connection, "mcp:job:")? != self.jobs.keys().cloned().collect()
            || scan(connection, V2_PREFIX)?
                != self.rows.iter().map(|row| row.native_key.clone()).collect()
        {
            return Err(Stop::Changed);
        }
        for (key, record) in &self.jobs {
            if retained(connection, key)?.as_ref() != Some(record) {
                return Err(Stop::Changed);
            }
        }
        let mut command = redis::cmd("EVAL");
        command.arg(APPLY).arg(self.rows.len() * 4);
        for row in &self.rows {
            command
                .arg(&row.native_key)
                .arg(&row.job_key)
                .arg(&row.old_key)
                .arg(&row.lease_key);
        }
        for row in &self.rows {
            command
                .arg(&row.mapping.bytes)
                .arg(row.mapping.expiry_ms)
                .arg(&row.job.bytes)
                .arg(row.job.expiry_ms);
        }
        match command.query::<i64>(connection)? {
            -1 => Err(Stop::Changed),
            -2 => Err(Stop::Conflict),
            written if (0..=self.rows.len() as i64).contains(&written) => Ok(written as usize),
            _ => Err(Stop::Unavailable),
        }
    }
}

fn decode_job(raw: &Retained) -> Result<ResearchJob, Stop> {
    let payload = ssx_json::from_slice(&raw.bytes).map_err(|_| Stop::Incomplete)?;
    ResearchJob::from_payload(payload).map_err(|_| Stop::Incomplete)
}
