//! Additional bounded compatibility census for the mixed checkpoint profile.
use super::{
    Census, Failure, MAX_VALUE, Record, Result, Value, finite_score, hash, tenant, workflows,
};
use redis::Connection;
use serde::{Deserialize, Serialize};
use ssx_application::receipts::{CONTRACT, MAX_RECEIPTS_PER_RESULT};
use ssx_domain::{ResultId, SnapshotId, TenantId};
use ssx_json::Value as Json;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Instant,
};

const RECEIPTS: &str = "mcp:retrieval-receipt:v1:";
const NATIVE_PORTAL: &str = "portal:native:v1:";

#[derive(Debug, Clone, Copy, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Kind {
    RetrievalHorizon,
    RetrievalIndex,
    RetrievalReceipt,
    RetrievalIdempotency,
    CanonicalCache,
    AnswerCache,
    SuggestionCache,
    Cooldown,
    PortalMutation,
    NativePortalMutation,
    SavedControlReceipt,
    PortalAudit,
    QueryAudit,
    EngineStats,
}

fn hex(value: &str, width: usize) -> bool {
    value.len() == width
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn day(value: &str) -> bool {
    if !value
        .bytes()
        .all(|byte| byte.is_ascii_digit() || byte == b'-')
    {
        return false;
    }
    let parts: Vec<_> = value.split('-').collect();
    match parts.as_slice() {
        [year, month, day] if year.len() == 4 && month.len() == 2 && day.len() == 2 => {
            let month = month
                .parse::<u8>()
                .ok()
                .and_then(|n| time::Month::try_from(n).ok());
            year.parse::<i32>()
                .ok()
                .zip(month)
                .zip(day.parse::<u8>().ok())
                .is_some_and(|((year, month), day)| {
                    year >= 1970 && time::Date::from_calendar_date(year, month, day).is_ok()
                })
        }
        _ => false,
    }
}

impl Kind {
    pub(super) fn of(key: &str) -> Result<Option<Self>> {
        if let Some(tail) = key.strip_prefix(RECEIPTS) {
            let record = match tail.split(':').collect::<Vec<_>>().as_slice() {
                ["horizon", scope, digest] if tenant(scope).is_ok() && hex(digest, 64) => {
                    Self::RetrievalHorizon
                }
                ["index", scope, digest] if tenant(scope).is_ok() && hex(digest, 64) => {
                    Self::RetrievalIndex
                }
                ["receipt", scope, digest, id]
                    if tenant(scope).is_ok() && hex(digest, 64) && receipt_id(id) =>
                {
                    Self::RetrievalReceipt
                }
                ["idem", scope, digest, idem]
                    if tenant(scope).is_ok() && hex(digest, 64) && hex(idem, 64) =>
                {
                    Self::RetrievalIdempotency
                }
                _ => return Err(Failure("mixed_retrieval_key_invalid")),
            };
            return Ok(Some(record));
        }
        if let Some(tail) = key.strip_prefix(NATIVE_PORTAL)
            && let [scope, "mutation", id] = tail.split(':').collect::<Vec<_>>().as_slice()
            && hex(scope, 64)
            && hex(id, 64)
        {
            return Ok(Some(Self::NativePortalMutation));
        }
        if [
            "mcp:oauth:",
            "portal:oidc:v1:",
            "portal:session:v1:",
            NATIVE_PORTAL,
        ]
        .iter()
        .any(|prefix| key.starts_with(prefix))
        {
            return Err(Failure("mixed_undrained_identity_authority"));
        }
        if let Some(engine) = key.strip_prefix("ratelimit:upstream-cooldown:") {
            ssx_domain::rate::EngineKey::new(engine)
                .map_err(|_| Failure("mixed_cooldown_key_invalid"))?;
            return Ok(Some(Self::Cooldown));
        }
        if key.starts_with("ratelimit:") || key.starts_with("portal:limit:v1:") {
            return Err(Failure("mixed_undrained_quota_window"));
        }
        for (prefix, kind) in [
            ("search:v2:subreddit:", Self::CanonicalCache),
            ("search:v2:", Self::CanonicalCache),
            ("search:native:v1:", Self::CanonicalCache),
            ("answer:v2:", Self::AnswerCache),
            ("suggest:", Self::SuggestionCache),
            ("portal:mutation:v1:", Self::PortalMutation),
            ("portal:saved-control:v1:", Self::SavedControlReceipt),
        ] {
            if let Some(digest) = key.strip_prefix(prefix) {
                return hex(digest, 64)
                    .then_some(Some(kind))
                    .ok_or(Failure("mixed_key_invalid"));
            }
        }
        for (prefix, kind) in [
            ("portal:audit:v1:", Self::PortalAudit),
            ("query_audit:", Self::QueryAudit),
        ] {
            if let Some(date) = key.strip_prefix(prefix) {
                return day(date)
                    .then_some(Some(kind))
                    .ok_or(Failure("mixed_audit_date_invalid"));
            }
        }
        if let Some(tail) = key.strip_prefix("engine_stats:") {
            tail.split_once(':')
                .filter(|(engine, date)| {
                    ssx_domain::rate::EngineKey::new(engine).is_ok() && day(date)
                })
                .ok_or(Failure("mixed_stats_key_invalid"))?;
            return Ok(Some(Self::EngineStats));
        }
        Ok(None)
    }
}

pub(super) fn read(
    connection: &mut Connection,
    key: &str,
    kind: Kind,
) -> Result<Option<(Value, i64)>> {
    match kind {
        Kind::PortalAudit | Kind::QueryAudit => workflows::stream(connection, key)
            .map(Some)
            .map_err(|_| Failure("mixed_audit_stream_invalid")),
        Kind::EngineStats => {
            let (fields, expiry): (BTreeMap<String, String>, i64) = redis::cmd("EVAL_RO")
                .arg("if redis.call('HLEN',KEYS[1]) == 6 then return {redis.call('HGETALL',KEYS[1]),redis.call('PEXPIRETIME',KEYS[1])} end return {}")
                .arg(1)
                .arg(key)
                .query(connection)
                .map_err(|_| Failure("mixed_stats_hash_invalid"))?;
            for field in [
                "queries",
                "results_returned",
                "errors",
                "rate_limited",
                "total_latency_ms",
                "total_score",
            ] {
                if !fields.get(field).is_some_and(|value| {
                    value.parse::<i64>().is_ok_and(|n| n.to_string() == *value)
                }) {
                    return Err(Failure("mixed_stats_hash_invalid"));
                }
            }
            Ok(Some((Value::Hash(fields), expiry)))
        }
        _ => Ok(None),
    }
}

#[derive(Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Summary {
    pub kinds: BTreeMap<Kind, usize>,
    pub observation_sha256: String,
    pub pending_mutations: usize,
    #[serde(default)]
    pub retained_receipts_without_snapshot: usize,
}

fn parse(record: &Record) -> Result<Json> {
    ssx_json::from_slice(record.bytes()?).map_err(|_| Failure("mixed_payload_invalid"))
}

fn present(value: &Json) -> Option<&str> {
    value.as_str().filter(|text| !text.is_empty())
}

fn receipt_id(id: &str) -> bool {
    id.strip_prefix("receipt-").is_some_and(|tail| {
        !tail.is_empty()
            && tail.len() <= 128
            && tail
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    })
}

fn receipt_horizon(record: &Record, value: &Json) -> Result<f64> {
    value["expires_at"]
        .as_f64()
        .filter(|expiry| {
            expiry.is_finite() && *expiry > 0.0 && expiry * 1_000.0 <= record.expiry_ms as f64
        })
        .ok_or(Failure("mixed_retrieval_horizon_invalid"))
}

fn retained_snapshot(census: &Census, owner: &TenantId, result: &ResultId) -> Result<bool> {
    let snapshot = result.snapshot().as_str();
    let key = ssx_infra::valkey::keys::snapshot(owner, snapshot);
    if let Some((_, count)) = census.snapshots.get(&key) {
        if usize::try_from(result.index()).is_ok_and(|index| index < *count) {
            return Ok(true);
        }
        return Err(Failure("mixed_retrieval_snapshot_ordinal_invalid"));
    }
    if census.snapshots.keys().any(|key| {
        key.strip_prefix("mcp:snapshot:")
            .and_then(|suffix| suffix.split_once(':'))
            .is_some_and(|(_, id)| id == snapshot)
    }) {
        return Err(Failure("mixed_retrieval_snapshot_foreign"));
    }
    // The original receipt horizon can outlast the physical snapshot.
    // This records historical retention only. No source is reconstructed.
    Ok(false)
}

fn retrieval(
    connection: &mut Connection,
    census: &Census,
    prefix: &str,
    scope: &str,
    token: &str,
    keys: &[&str],
    deadline: Instant,
) -> Result<usize> {
    let find = |kind| {
        census
            .records
            .get(&format!("{RECEIPTS}{kind}:{prefix}"))
            .ok_or(Failure("mixed_retrieval_group_incomplete"))
    };
    let horizon = find("horizon")?;
    let horizon_time = receipt_horizon(horizon, &parse(horizon)?)?;
    let index = find("index")?;
    let members = index.members()?;
    if members.len() > MAX_RECEIPTS_PER_RESULT || horizon_time * 1_000.0 > index.expiry_ms as f64 {
        return Err(Failure("mixed_retrieval_index_invalid"));
    }
    let mut seen_receipts = BTreeMap::new();
    let mut retained_without_snapshot = 0;
    let bound = tenant(scope)?;
    for (id, score) in members {
        if Instant::now() >= deadline {
            return Err(Failure("inventory_deadline"));
        }
        let key = format!("{RECEIPTS}receipt:{prefix}:{id}");
        let record = census
            .records
            .get(&key)
            .ok_or(Failure("mixed_retrieval_receipt_missing"))?;
        if !receipt_id(id)
            || seen_receipts
                .insert(id.as_str(), record.expiry_ms)
                .is_some()
        {
            return Err(Failure("mixed_retrieval_index_invalid"));
        }
        let value = parse(record)?;
        let result =
            present(&value["result_id"]).ok_or(Failure("mixed_retrieval_result_missing"))?;
        let (snapshot, ordinal) = result
            .rsplit_once(':')
            .ok_or(Failure("mixed_retrieval_result_invalid"))?;
        let result_id = SnapshotId::new(snapshot)
            .ok()
            .zip(ordinal.parse::<u64>().ok())
            .map(|(snapshot, ordinal)| ResultId::new(snapshot, ordinal))
            .filter(|id| id.to_string() == result)
            .ok_or(Failure("mixed_retrieval_result_invalid"))?;
        let submitted = value["submitted_at"]
            .as_f64()
            .filter(|submitted| {
                submitted.is_finite() && *submitted > 0.0 && *submitted < horizon_time
            })
            .ok_or(Failure("mixed_retrieval_binding_mismatch"))?;
        let captured_score = finite_score(score)?;
        if hash(result.as_bytes()) != token
            || value["contract"] != CONTRACT
            || value["version"].as_u64() != Some(1)
            || value["receipt_id"].as_str() != Some(id.as_str())
            || value["attribution"]["authenticated_tenant"].as_str() != Some(scope)
            || value["discovery"]["result_id"].as_str() != Some(result)
            || captured_score <= 0.0
            || captured_score >= horizon_time
            // Both original and native insert scripts cjson-encode the
            // receipt body and supply the unrounded timestamp to ZADD.
            || !workflows::producer_score_matches(connection, score, submitted, true)
                .map_err(|_| Failure("mixed_retrieval_score_encoding_failed"))?
            || receipt_horizon(record, &value)? != horizon_time
        {
            return Err(Failure("mixed_retrieval_binding_mismatch"));
        }
        retained_without_snapshot += usize::from(!retained_snapshot(census, &bound, &result_id)?);
    }
    let mut aliased = BTreeSet::new();
    for key in keys {
        let (kind, _) = key.strip_prefix(RECEIPTS).unwrap().split_once(':').unwrap();
        if kind == "receipt" {
            let id = key.rsplit_once(':').unwrap().1;
            if !seen_receipts.contains_key(id) {
                return Err(Failure("mixed_retrieval_unindexed_receipt"));
            }
        }
        if kind == "idem" {
            let record = &census.records[*key];
            let value = parse(record)?;
            let id =
                present(&value["receipt_id"]).ok_or(Failure("mixed_retrieval_alias_invalid"))?;
            if present(&value["digest"]).is_none()
                || seen_receipts.get(id) != Some(&record.expiry_ms)
                || !aliased.insert(id.to_owned())
                || receipt_horizon(record, &value)? != horizon_time
            {
                return Err(Failure("mixed_retrieval_alias_invalid"));
            }
        }
    }
    if aliased.len() != seen_receipts.len() {
        return Err(Failure("mixed_retrieval_alias_missing"));
    }
    Ok(retained_without_snapshot)
}

fn audit(value: &Value, kind: Kind) -> bool {
    const QUERY: &[&[u8]] = &[
        b"query",
        b"client_ip",
        b"timestamp",
        b"engines",
        b"engines_ok",
        b"engines_error",
        b"engines_timeout",
        b"total_results",
        b"latency_ms",
    ];
    const PORTAL: &[&[u8]] = &[
        b"timestamp",
        b"request_id",
        b"action",
        b"outcome",
        b"reason",
        b"principal",
        b"tenant",
        b"session_generation",
        b"object_kind",
        b"object",
    ];
    let Value::Stream { entries, .. } = value else {
        return false;
    };
    let required = if kind == Kind::QueryAudit {
        QUERY
    } else {
        PORTAL
    };
    !entries.is_empty()
        && entries.iter().all(|(_, fields)| {
            let (pairs, []) = fields.as_chunks::<2>() else {
                return false;
            };
            let names: BTreeSet<_> = pairs.iter().map(|pair| pair[0].as_slice()).collect();
            fields.len() == required.len() * 2 && required.iter().all(|name| names.contains(name))
        })
}

pub(super) fn validate(
    connection: &mut Connection,
    census: &Census,
    deadline: Instant,
) -> Result<Summary> {
    let mut kinds = BTreeMap::new();
    let mut observations = Vec::new();
    let mut pending_mutations = 0;
    let mut receipts: BTreeMap<_, Vec<&str>> = BTreeMap::new();
    for (key, record) in &census.records {
        if Instant::now() >= deadline {
            return Err(Failure("inventory_deadline"));
        }
        let super::Kind::Mixed(kind) = record.kind else {
            continue;
        };
        *kinds.entry(kind).or_default() += 1;
        observations.push(record.observation(key));
        match kind {
            Kind::RetrievalHorizon
            | Kind::RetrievalIndex
            | Kind::RetrievalReceipt
            | Kind::RetrievalIdempotency => {
                let mut parts = key.strip_prefix(RECEIPTS).unwrap().split(':').skip(1);
                let (scope, token) = (parts.next().unwrap(), parts.next().unwrap());
                receipts.entry((scope, token)).or_default().push(key);
            }
            Kind::CanonicalCache | Kind::AnswerCache | Kind::SuggestionCache => {
                let value = parse(record)?;
                if !match kind {
                    Kind::SuggestionCache => {
                        value
                            .as_array()
                            .is_some_and(|items| items.iter().all(Json::is_string))
                            || value["suggestions"]
                                .as_array()
                                .is_some_and(|items| items.iter().all(Json::is_string))
                    }
                    Kind::CanonicalCache if value["_error"].as_bool() == Some(true) => {
                        value["timestamp"].as_f64().is_some_and(f64::is_finite)
                    }
                    Kind::CanonicalCache => ssx_domain::storage::decode_response(value).is_ok(),
                    _ => value.is_object(),
                } {
                    return Err(Failure("mixed_cache_payload_invalid"));
                }
            }
            Kind::Cooldown => {
                if record.bytes()? != b"1" {
                    return Err(Failure("mixed_cooldown_payload_invalid"));
                }
            }
            Kind::PortalMutation | Kind::NativePortalMutation => {
                let value = parse(record)?;
                let state = value["state"].as_str();
                if !matches!(state, Some("pending" | "done"))
                    || present(&value["claim_id"]).is_none()
                    || present(&value["request_digest"]).is_none_or(|digest| !hex(digest, 64))
                    || kind == Kind::NativePortalMutation
                        && (value["schema"].as_u64() != Some(1)
                            || value["expires_ms"].as_i64() != Some(record.expiry_ms))
                    || kind == Kind::PortalMutation
                        && state == Some("done")
                        && !value["result"].is_object()
                {
                    return Err(Failure("mixed_mutation_payload_invalid"));
                }
                pending_mutations += usize::from(state == Some("pending"));
            }
            Kind::SavedControlReceipt => {
                if !std::str::from_utf8(record.bytes()?).is_ok_and(|value| hex(value, 64)) {
                    return Err(Failure("mixed_saved_control_receipt_invalid"));
                }
            }
            Kind::PortalAudit | Kind::QueryAudit => {
                if !audit(&record.value, kind) {
                    return Err(Failure("mixed_audit_fields_invalid"));
                }
            }
            Kind::EngineStats => (),
        }
    }
    let mut retained_receipts_without_snapshot = 0;
    for ((scope, token), keys) in receipts {
        if Instant::now() >= deadline {
            return Err(Failure("inventory_deadline"));
        }
        retained_receipts_without_snapshot += retrieval(
            connection,
            census,
            &format!("{scope}:{token}"),
            scope,
            token,
            &keys,
            deadline,
        )?;
    }
    let bytes =
        serde_json::to_vec(&observations).map_err(|_| Failure("inventory_digest_failed"))?;
    if bytes.len() > MAX_VALUE {
        return Err(Failure("inventory_bound"));
    }
    Ok(Summary {
        kinds,
        observation_sha256: hash(&bytes),
        pending_mutations,
        retained_receipts_without_snapshot,
    })
}
