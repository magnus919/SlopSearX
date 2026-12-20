//! The only saved-state rewrite is projecting the authoritative acknowledgement.
use super::{Kind, LEGACY_ACK, NATIVE_ACK, index_score, saved_key};
use crate::research::{Census, Direction, Failure, Kind as WorkflowKind, Record, Result, Value};
use redis::Connection;
use ssx_domain::TenantId;
use ssx_infra::{
    saved_events::codec::{ConsumerId, Cursor},
    valkey::saved::events::{acknowledgement_key, legacy_acknowledgement_unambiguous},
};
use std::collections::BTreeMap;

const LEGACY_EXACT_INTEGER: u64 = (1 << 53) - 1;

fn identity(key: &str, kind: Kind) -> Result<(TenantId, ConsumerId)> {
    if kind == Kind::NativeAck {
        let (width, rest) = key
            .strip_prefix(NATIVE_ACK)
            .and_then(|suffix| suffix.split_once(':'))
            .ok_or(Failure("invalid_native_acknowledgement_key"))?;
        let width = width
            .parse::<usize>()
            .map_err(|_| Failure("invalid_native_acknowledgement_key"))?;
        let (tenant, consumer) = rest
            .split_at_checked(width)
            .ok_or(Failure("invalid_native_acknowledgement_key"))?;
        let tenant =
            TenantId::new(tenant).map_err(|_| Failure("invalid_native_acknowledgement_key"))?;
        let consumer = consumer
            .strip_prefix(':')
            .and_then(|part| ConsumerId::new(part).ok())
            .ok_or(Failure("invalid_native_acknowledgement_key"))?;
        if acknowledgement_key(&tenant, &consumer) != key {
            return Err(Failure("invalid_native_acknowledgement_key"));
        }
        if !legacy_acknowledgement_unambiguous(&tenant, &consumer) {
            return Err(Failure("ambiguous_legacy_acknowledgement"));
        }
        Ok((tenant, consumer))
    } else {
        let suffix = key
            .strip_prefix(LEGACY_ACK)
            .ok_or(Failure("invalid_legacy_acknowledgement_key"))?;
        let mut candidates = suffix.match_indices(':').filter_map(|(at, _)| {
            TenantId::new(&suffix[..at])
                .ok()
                .zip(ConsumerId::new(&suffix[at + 1..]).ok())
        });
        match (candidates.next(), candidates.next()) {
            (Some(pair), None) => Ok(pair),
            (None, _) => Err(Failure("invalid_legacy_acknowledgement_key")),
            _ => Err(Failure("ambiguous_legacy_acknowledgement")),
        }
    }
}

fn cursor(bytes: &[u8]) -> Result<Cursor> {
    let value = std::str::from_utf8(bytes)
        .map_err(|_| Failure("invalid_workflow_acknowledgement_cursor"))?;
    let cursor =
        Cursor::new(value).map_err(|_| Failure("invalid_workflow_acknowledgement_cursor"))?;
    if cursor.as_str().split('-').any(|part| {
        part.parse::<u64>()
            .map_or(true, |n| n > LEGACY_EXACT_INTEGER)
    }) {
        return Err(Failure("workflow_acknowledgement_cursor_out_of_range"));
    }
    Ok(cursor)
}

struct Pair<'a> {
    legacy: Option<(&'a str, &'a Record, Cursor)>,
    native: Option<(&'a str, &'a Record, Cursor)>,
    stream: String,
    stream_expiry_ms: i64,
    tail: Cursor,
    consumers: String,
    consumers_expiry_ms: i64,
    consumer: ConsumerId,
    consumer_score: f64,
    tenant: TenantId,
}

fn pairs(census: &Census) -> Result<BTreeMap<(String, String), Pair<'_>>> {
    let mut result = BTreeMap::<_, Pair<'_>>::new();
    for (key, record) in &census.records {
        let WorkflowKind::Workflow(kind @ (Kind::LegacyAck | Kind::NativeAck)) = record.kind else {
            continue;
        };
        let (tenant, consumer) = identity(key, kind)?;
        let stream = saved_key("events", &tenant, None);
        let consumers = saved_key("event-consumers", &tenant, None);
        let stream_row = census
            .records
            .get(&stream)
            .ok_or(Failure("workflow_acknowledgement_stream_missing"))?;
        let Value::Stream { entries, .. } = &stream_row.value else {
            return Err(Failure("workflow_acknowledgement_stream_missing"));
        };
        let tail = entries
            .last()
            .ok_or(Failure("workflow_acknowledgement_stream_missing"))?;
        let tail = cursor(tail.0.as_bytes())?;
        let consumers_row = census
            .records
            .get(&consumers)
            .ok_or(Failure("workflow_acknowledgement_consumer_missing"))?;
        let score = index_score(consumers_row, consumer.as_str())?
            .filter(|score| *score * 1000.0 > census.now_ms as f64)
            .ok_or(Failure("workflow_acknowledgement_consumer_missing"))?;
        let held = cursor(record.bytes()?)?;
        if held == Cursor::zero() || held > tail {
            return Err(Failure("workflow_acknowledgement_cursor_out_of_range"));
        }
        let pair = result
            .entry((tenant.as_str().to_owned(), consumer.as_str().to_owned()))
            .or_insert(Pair {
                legacy: None,
                native: None,
                stream,
                stream_expiry_ms: stream_row.expiry_ms,
                tail,
                consumers,
                consumers_expiry_ms: consumers_row.expiry_ms,
                consumer,
                consumer_score: score,
                tenant,
            });
        let slot = if kind == Kind::NativeAck {
            &mut pair.native
        } else {
            &mut pair.legacy
        };
        if slot.replace((key, record, held)).is_some() {
            return Err(Failure("duplicate_workflow_acknowledgement_authority"));
        }
    }
    Ok(result)
}

pub(in crate::research) fn validate(census: &Census) -> Result<()> {
    pairs(census)?;
    Ok(())
}

pub(in crate::research) struct Acknowledgement {
    pub(in crate::research) destination: String,
    pub(in crate::research) expected: Record,
    previous: Option<Record>,
    source: String,
    stream: String,
    stream_expiry_ms: i64,
    tail: Cursor,
    consumers: String,
    consumers_expiry_ms: i64,
    consumer: ConsumerId,
    consumer_score: f64,
}

pub(in crate::research) fn acknowledgements(
    census: &Census,
    direction: Direction,
) -> Result<Vec<Acknowledgement>> {
    if direction == Direction::Rollback
        && census
            .workflow
            .as_ref()
            .is_some_and(|summary| summary.saved_tombstones > 0)
    {
        return Err(Failure("legacy_writer_hold_saved_tombstone"));
    }
    let mut plan = Vec::new();
    for (_, pair) in pairs(census)? {
        let (source, prior, destination, kind) = match direction {
            Direction::Forward => (
                pair.legacy,
                pair.native,
                acknowledgement_key(&pair.tenant, &pair.consumer),
                Kind::NativeAck,
            ),
            Direction::Rollback => (
                pair.native,
                pair.legacy,
                format!(
                    "{LEGACY_ACK}{}:{}",
                    pair.tenant.as_str(),
                    pair.consumer.as_str()
                ),
                Kind::LegacyAck,
            ),
        };
        let (source_key, authority, cursor) =
            source.ok_or(Failure("workflow_acknowledgement_source_missing"))?;
        let previous = match prior {
            Some((_, previous, target)) => {
                if target > cursor || previous.expiry_ms > authority.expiry_ms {
                    return Err(Failure("workflow_acknowledgement_nonmonotonic"));
                }
                if cursor == target && previous.expiry_ms == authority.expiry_ms {
                    continue;
                }
                Some(previous.clone())
            }
            None => None,
        };
        plan.push(Acknowledgement {
            destination,
            expected: Record {
                kind: WorkflowKind::Workflow(kind),
                ..authority.clone()
            },
            previous,
            source: source_key.to_owned(),
            stream: pair.stream,
            stream_expiry_ms: pair.stream_expiry_ms,
            tail: pair.tail,
            consumers: pair.consumers,
            consumers_expiry_ms: pair.consumers_expiry_ms,
            consumer: pair.consumer,
            consumer_score: pair.consumer_score,
        });
    }
    Ok(plan)
}

const APPLY: &str = r#"
if #KEYS == 0 or #KEYS % 4 ~= 0 or #ARGV * 4 ~= #KEYS * 9 then return 0 end
local time = redis.call('TIME')
local now = tonumber(time[1]) * 1000 + math.floor(tonumber(time[2]) / 1000)
for i = 1, #KEYS, 4 do
    local j = ((i - 1) / 4) * 9 + 1
    local expiry = tonumber(ARGV[j + 1])
    local previous = tonumber(ARGV[j + 3])
    local stream_expiry = tonumber(ARGV[j + 4])
    local index_expiry = tonumber(ARGV[j + 6])
    if not expiry or expiry <= now or not previous or (previous ~= -2 and previous <= now)
        or not stream_expiry or stream_expiry <= now or not index_expiry or index_expiry <= now
        or redis.call('GET', KEYS[i]) ~= ARGV[j]
        or redis.call('PEXPIRETIME', KEYS[i]) ~= expiry
        or redis.call('PEXPIRETIME', KEYS[i + 1]) ~= previous then return 0 end
    if previous ~= -2 and redis.call('GET', KEYS[i + 1]) ~= ARGV[j + 2] then return 0 end
    if redis.call('PEXPIRETIME', KEYS[i + 2]) ~= stream_expiry
        or redis.call('PEXPIRETIME', KEYS[i + 3]) ~= index_expiry then return 0 end
    local tail = redis.call('XREVRANGE', KEYS[i + 2], '+', '-', 'COUNT', 1)
    local score = tonumber(redis.call('ZSCORE', KEYS[i + 3], ARGV[j + 7]))
    if #tail ~= 1 or tail[1][1] ~= ARGV[j + 5]
        or not score or score ~= tonumber(ARGV[j + 8])
        or score * 1000 <= now then return 0 end
end
local written = 0
for i = 1, #KEYS, 4 do
    local j = ((i - 1) / 4) * 9 + 1
    redis.call('SET', KEYS[i + 1], ARGV[j], 'PXAT', ARGV[j + 1])
    written = written + 1
end
return written
"#;

pub(in crate::research) fn apply_acknowledgements(
    connection: &mut Connection,
    rows: &[Acknowledgement],
) -> Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let mut command = redis::cmd("EVAL");
    command.arg(APPLY).arg(rows.len() * 4);
    for row in rows {
        command
            .arg(&row.source)
            .arg(&row.destination)
            .arg(&row.stream)
            .arg(&row.consumers);
    }
    for row in rows {
        let (bytes, deadline) = match &row.previous {
            Some(previous) => (previous.bytes()?, previous.expiry_ms),
            None => (b"".as_slice(), -2),
        };
        command
            .arg(row.expected.bytes()?)
            .arg(row.expected.expiry_ms)
            .arg(bytes)
            .arg(deadline)
            .arg(row.stream_expiry_ms)
            .arg(row.tail.as_str())
            .arg(row.consumers_expiry_ms)
            .arg(row.consumer.as_str())
            .arg(row.consumer_score);
    }
    let written: usize = command
        .query(connection)
        .map_err(|_| Failure("workflow_acknowledgement_outcome_unknown"))?;
    if written != rows.len() {
        return Err(Failure("workflow_acknowledgement_precondition_changed"));
    }
    Ok(())
}
