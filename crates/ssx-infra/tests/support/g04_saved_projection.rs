//! Bounded acknowledgement rollback preparation on the owned fixture only.
use crate::persistence::{server_ms, sha256};
use redis::Connection;
use serde::Serialize;
use ssx_domain::TenantId;
use ssx_infra::{
    saved_events::codec::{ConsumerId, Cursor},
    valkey::saved::events::{acknowledgement_key, legacy_acknowledgement_unambiguous},
};
use std::collections::{BTreeMap, BTreeSet};

const V1: &str = "mcp:saved:v1:event-ack:";
const V2: &str = "mcp:saved:v2:event-ack:";
const MAX_KEYS: usize = 64;
const MAX_DUMP: usize = 65_536;
const LEGACY_EXACT_INTEGER: u64 = (1 << 53) - 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    AmbiguousLegacyKey,
    ChangedAuthority,
    IncompleteAuthority,
    LegacyConflict,
    Unavailable,
    UnsupportedCursor,
}

impl From<redis::RedisError> for Refusal {
    fn from(_: redis::RedisError) -> Self {
        Self::Unavailable
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Image {
    kind: String,
    dump: Vec<u8>,
    deadline_ms: i64,
}

#[derive(Serialize)]
struct Record<'a> {
    key: &'a str,
    kind: &'a str,
    deadline_ms: i64,
    dump_sha256: String,
}

/// The fixture's entire database is bounded and has no writers during capture.
#[derive(Debug, PartialEq, Eq)]
pub struct Inventory(BTreeMap<String, Image>);

impl Inventory {
    pub fn capture(connection: &mut Connection) -> Result<Self, Refusal> {
        let size: usize = redis::cmd("DBSIZE").query(connection)?;
        if size > MAX_KEYS {
            return Err(Refusal::IncompleteAuthority);
        }
        let mut rows = BTreeMap::new();
        let mut cursor = 0_u64;
        for _ in 0..MAX_KEYS {
            let (next, keys): (u64, Vec<String>) = redis::cmd("SCAN")
                .arg(cursor)
                .arg("COUNT")
                .arg(32)
                .query(connection)?;
            if keys.len() > MAX_KEYS {
                return Err(Refusal::IncompleteAuthority);
            }
            for key in keys {
                if key.len() > 512 {
                    return Err(Refusal::IncompleteAuthority);
                }
                let (kind, dump, deadline_ms): (String, Option<Vec<u8>>, i64) = redis::cmd("EVAL_RO")
                    .arg("return {redis.call('TYPE',KEYS[1]).ok,redis.call('DUMP',KEYS[1]),redis.call('PEXPIRETIME',KEYS[1])}")
                    .arg(1).arg(&key).query(connection)?;
                let dump = dump
                    .filter(|d| !d.is_empty() && d.len() <= MAX_DUMP)
                    .ok_or(Refusal::IncompleteAuthority)?;
                if !matches!(kind.as_str(), "string" | "stream" | "zset" | "set")
                    || deadline_ms == -2
                    || deadline_ms == 0
                {
                    return Err(Refusal::IncompleteAuthority);
                }
                let image = Image {
                    kind,
                    dump,
                    deadline_ms,
                };
                if rows
                    .insert(key, image.clone())
                    .is_some_and(|old| old != image)
                {
                    return Err(Refusal::ChangedAuthority);
                }
            }
            if rows.len() > size {
                return Err(Refusal::ChangedAuthority);
            }
            if next == 0 {
                if rows.len() != size {
                    return Err(Refusal::IncompleteAuthority);
                }
                return Ok(Self(rows));
            }
            cursor = next;
        }
        Err(Refusal::IncompleteAuthority)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn digest(&self) -> String {
        let inventory: Vec<_> = self
            .0
            .iter()
            .map(|(key, image)| Record {
                key,
                kind: &image.kind,
                deadline_ms: image.deadline_ms,
                dump_sha256: sha256(&image.dump),
            })
            .collect();
        sha256(&serde_json::to_vec(&inventory).unwrap())
    }

    pub fn expiry(&self, key: &str) -> i64 {
        self.0[key].deadline_ms
    }

    pub fn unchanged_except(&self, next: &Self, expected: &BTreeSet<String>) -> bool {
        let keys: BTreeSet<_> = self.0.keys().chain(next.0.keys()).cloned().collect();
        keys.into_iter()
            .filter(|key| self.0.get(key) != next.0.get(key))
            .collect::<BTreeSet<_>>()
            == *expected
    }

    fn active(&self, key: &str, kind: &str, now_ms: i64) -> Result<&Image, Refusal> {
        self.0
            .get(key)
            .filter(|row| row.kind == kind && row.deadline_ms > now_ms)
            .ok_or(Refusal::IncompleteAuthority)
    }
}

#[derive(Clone, Debug)]
struct Row {
    native: String,
    legacy: String,
    index: String,
    stream: String,
    images: [Option<Image>; 4],
    consumer: ConsumerId,
    cursor: Cursor,
    action: bool,
}

#[derive(Debug)]
pub struct Plan {
    rows: Vec<Row>,
    captured_keys: Vec<String>,
}

fn native_identity(key: &str) -> Result<(TenantId, ConsumerId), Refusal> {
    let (length, suffix) = key
        .strip_prefix(V2)
        .and_then(|s| s.split_once(':'))
        .ok_or(Refusal::IncompleteAuthority)?;
    let length = length
        .parse::<usize>()
        .map_err(|_| Refusal::IncompleteAuthority)?;
    let (tenant, consumer) = suffix
        .split_at_checked(length)
        .ok_or(Refusal::IncompleteAuthority)?;
    let tenant = TenantId::new(tenant).map_err(|_| Refusal::IncompleteAuthority)?;
    let consumer = consumer
        .strip_prefix(':')
        .and_then(|s| ConsumerId::new(s).ok())
        .ok_or(Refusal::IncompleteAuthority)?;
    if acknowledgement_key(&tenant, &consumer) != key {
        return Err(Refusal::IncompleteAuthority);
    }
    if !legacy_acknowledgement_unambiguous(&tenant, &consumer) {
        return Err(Refusal::AmbiguousLegacyKey);
    }
    Ok((tenant, consumer))
}

fn legacy_identity(suffix: &str) -> Result<(), Refusal> {
    let viable = suffix
        .match_indices(':')
        .filter(|(at, _)| {
            TenantId::new(&suffix[..*at]).is_ok() && ConsumerId::new(&suffix[*at + 1..]).is_ok()
        })
        .take(2)
        .count();
    match viable {
        0 => Err(Refusal::IncompleteAuthority),
        1 => Ok(()),
        _ => Err(Refusal::AmbiguousLegacyKey),
    }
}

fn safe_cursor(raw: String) -> Result<Cursor, Refusal> {
    let cursor = Cursor::new(raw).map_err(|_| Refusal::UnsupportedCursor)?;
    if cursor
        .as_str()
        .split('-')
        .any(|p| !p.parse::<u64>().is_ok_and(|n| n <= LEGACY_EXACT_INTEGER))
    {
        // The original Lua compares numeric cursor components as doubles.
        return Err(Refusal::UnsupportedCursor);
    }
    Ok(cursor)
}

pub type StreamRows = Vec<(String, Vec<Vec<u8>>)>;

impl Plan {
    pub fn capture(connection: &mut Connection) -> Result<Self, Refusal> {
        let state = Inventory::capture(connection)?;
        let now_ms = server_ms(connection);
        for key in state.0.keys().filter_map(|k| k.strip_prefix(V1)) {
            legacy_identity(key)?;
        }
        let mut rows = Vec::new();
        for native in state.0.keys().filter(|k| k.starts_with(V2)) {
            let (tenant, consumer) = native_identity(native)?;
            let legacy = format!("{V1}{}:{}", tenant.as_str(), consumer.as_str());
            let index = format!("mcp:saved:v1:event-consumers:{}", tenant.as_str());
            let stream = format!("mcp:saved:v1:events:{}", tenant.as_str());
            let native_image = state.active(native, "string", now_ms)?;
            let index_image = state.active(&index, "zset", now_ms)?;
            let stream_image = state.active(&stream, "stream", now_ms)?;
            let score: Option<f64> = redis::cmd("ZSCORE")
                .arg(&index)
                .arg(consumer.as_str())
                .query(connection)?;
            if !score.is_some_and(|s| s.is_finite() && s * 1000.0 > now_ms as f64) {
                return Err(Refusal::IncompleteAuthority);
            }
            let cursor = safe_cursor(redis::cmd("GET").arg(native).query(connection)?)?;
            let tail: StreamRows = redis::cmd("XREVRANGE")
                .arg(&stream)
                .arg("+")
                .arg("-")
                .arg("COUNT")
                .arg(1)
                .query(connection)?;
            let [(tail, _)] = tail.as_slice() else {
                return Err(Refusal::IncompleteAuthority);
            };
            if cursor == Cursor::zero() || cursor > safe_cursor(tail.clone())? {
                return Err(Refusal::IncompleteAuthority);
            }
            let previous = state.0.get(&legacy);
            let action = if let Some(previous) = previous {
                state.active(&legacy, "string", now_ms)?;
                let old = safe_cursor(redis::cmd("GET").arg(&legacy).query(connection)?)?;
                if old > cursor || previous.deadline_ms > native_image.deadline_ms {
                    return Err(Refusal::LegacyConflict);
                }
                old != cursor || previous.deadline_ms != native_image.deadline_ms
            } else {
                true
            };
            rows.push(Row {
                native: native.clone(),
                legacy,
                index,
                stream,
                images: [
                    Some(native_image.clone()),
                    previous.cloned(),
                    Some(index_image.clone()),
                    Some(stream_image.clone()),
                ],
                consumer,
                cursor,
                action,
            });
        }
        if rows.is_empty() || rows.len() > 8 {
            return Err(Refusal::IncompleteAuthority);
        }
        Ok(Self {
            rows,
            captured_keys: state.0.into_keys().collect(),
        })
    }

    pub fn apply(&self, connection: &mut Connection) -> Result<usize, Refusal> {
        let mut command = redis::cmd("EVAL");
        let row_keys = self.rows.len() * 4;
        command.arg(APPLY).arg(row_keys + self.captured_keys.len());
        for row in &self.rows {
            command
                .arg(&row.native)
                .arg(&row.legacy)
                .arg(&row.index)
                .arg(&row.stream);
        }
        command.arg(&self.captured_keys).arg(row_keys);
        for row in &self.rows {
            for image in &row.images {
                if let Some(image) = image {
                    command.arg(image.dump.as_slice()).arg(image.deadline_ms);
                } else {
                    command.arg("").arg(-2);
                }
            }
            command
                .arg(row.cursor.as_str())
                .arg(u8::from(row.action))
                .arg(row.consumer.as_str());
        }
        let written: i64 = command.query(connection)?;
        usize::try_from(written).map_err(|_| Refusal::ChangedAuthority)
    }
}

// Validate each retained record and horizon before publishing any legacy key.
// This is an offline rehearsal fence, not permission to run mixed writers.
const APPLY: &str = r#"
local row_keys = tonumber(ARGV[1])
if not row_keys or row_keys < 4 or row_keys > 32 or row_keys % 4 ~= 0
  or #ARGV ~= 1 + (row_keys / 4) * 11 or #KEYS <= row_keys
  or redis.call('DBSIZE') ~= #KEYS - row_keys then return -1 end
for k = row_keys + 1, #KEYS do
  if redis.call('EXISTS', KEYS[k]) ~= 1 then return -1 end
end
local time = redis.call('TIME')
local now = tonumber(time[1]) * 1000 + math.floor(tonumber(time[2]) / 1000)
for k = 1, row_keys, 4 do
  local base = 1 + ((k - 1) / 4) * 11
  for i = 0, 3 do
    local dump = redis.call('DUMP', KEYS[k + i]) or ''
    local deadline = tonumber(ARGV[base + i * 2 + 2])
    if not deadline or (deadline ~= -2 and deadline <= now)
      or dump ~= ARGV[base + i * 2 + 1]
      or redis.call('PEXPIRETIME', KEYS[k + i]) ~= deadline then
      return -1
    end
  end
  local score = tonumber(redis.call('ZSCORE', KEYS[k + 2], ARGV[base + 11]))
  if not score or score * 1000 <= now then return -1 end
end
local written = 0
for k = 1, row_keys, 4 do
  local base = 1 + ((k - 1) / 4) * 11
  if ARGV[base + 10] == '1' then
    redis.call('SET', KEYS[k + 1], ARGV[base + 9], 'PXAT', ARGV[base + 2])
    written = written + 1
  end
end
return written
"#;
