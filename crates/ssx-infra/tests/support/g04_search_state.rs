//! Bounded inventory and RDB identity for the three search-state cases.
use crate::persistence::{Binary, Store, checkpoint_hex, sha256};
use serde_json::{Value, json};
use ssx_application::{
    cache::CanonicalResponse,
    snapshot::{SnapshotClock, SnapshotRepository, SnapshotService, SnapshotTtl, SnapshotWrite},
};
use ssx_domain::{
    QueryId, ScopeDecision, SearchResponse, SearchResult, SearchSnapshot, SnapshotId, TenantId,
    WallClockExpiry, WallClockTimestamp,
};
use ssx_infra::valkey::{
    Valkey, keys,
    snapshot::{RandomSnapshotIds, ValkeySnapshots},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroU64,
    sync::Arc,
    time::Instant,
};

pub const QUERY: &str = "g04 offline search";
pub const SNAPSHOT_TTL: u64 = 120;

pub fn ttl(seconds: u64) -> NonZeroU64 {
    NonZeroU64::new(seconds).unwrap()
}

pub fn now(seconds: f64) -> WallClockTimestamp {
    WallClockTimestamp::new(seconds).unwrap()
}

pub fn tenant() -> TenantId {
    TenantId::new("g04:search").unwrap()
}

pub fn canonical(query: &str, engine: &str, label: &str) -> CanonicalResponse {
    let results = (1..=2)
        .map(|offset| SearchResult {
            url: format!("https://example.invalid/g04-{offset}"),
            title: format!("{label} {offset}"),
            engine: engine.into(),
            engines: BTreeSet::from([engine.into()]),
            ..Default::default()
        })
        .collect();
    CanonicalResponse::new(SearchResponse {
        query: query.into(),
        query_id: "g04-query".into(),
        results,
        scope: ScopeDecision {
            selected_engines: vec![engine.into()],
            ..Default::default()
        },
        ..Default::default()
    })
}

pub async fn write_snapshot(
    store: &Arc<Valkey>,
    clock: WallClockTimestamp,
) -> (SnapshotId, String) {
    let response = canonical(QUERY, "fixture", "retained synthetic evidence");
    let response = response.response();
    let id = SnapshotId::new("snap-013579abcdef").unwrap();
    let snapshot = SearchSnapshot::new(
        id.clone(),
        response.query.clone(),
        QueryId::new(response.query_id.as_str()).unwrap(),
        response.results.clone(),
        response.scope.clone(),
        tenant(),
        clock,
        Some(WallClockExpiry::new(clock.seconds() + SNAPSHOT_TTL as f64).unwrap()),
    )
    .unwrap();
    let snapshots = ValkeySnapshots::new(store.clone());
    assert_eq!(
        snapshots
            .create(&snapshot, ttl(SNAPSHOT_TTL + 300))
            .await
            .unwrap(),
        SnapshotWrite::Stored
    );
    let key = keys::snapshot(&tenant(), id.as_str());
    (id, key)
}

struct Clock(WallClockTimestamp);
impl SnapshotClock for Clock {
    fn now(&self) -> WallClockTimestamp {
        self.0
    }
}

pub fn snapshots(runtime: &Store<'_>, instant: f64) -> SnapshotService {
    SnapshotService::new(
        Arc::new(ValkeySnapshots::new(runtime.native())),
        Arc::new(Clock(now(instant))),
        Arc::new(RandomSnapshotIds),
        tenant(),
        SnapshotTtl::new(SNAPSHOT_TTL).unwrap(),
    )
}

pub type Inventory = BTreeMap<String, (Vec<u8>, i64)>;

pub fn inventory(runtime: &Store<'_>, allowed: &BTreeSet<String>) -> redis::RedisResult<Inventory> {
    let rows: Vec<(String, Vec<u8>, i64)> = redis::cmd("EVAL_RO")
        .arg(r#"
local count = redis.call('DBSIZE')
if #KEYS > 64 or count > #KEYS then return redis.error_reply('ERR search fixture key count') end
local cursor, rows, allowed, seen = '0', {}, {}, {}
for _, key in ipairs(KEYS) do allowed[key] = true end
for page = 1, 64 do
  local scan = redis.call('SCAN', cursor, 'COUNT', 64)
  for _, key in ipairs(scan[2]) do
    if not seen[key] then
      if not allowed[key] then return redis.error_reply('ERR unexpected search fixture key') end
      local bytes = redis.call('DUMP', key)
      if not bytes or #bytes > 32768 then return redis.error_reply('ERR search fixture image limit') end
      rows[#rows+1] = {key, bytes, redis.call('PEXPIRETIME', key)}
      seen[key] = true
    end
  end
  cursor = scan[1]
  if cursor == '0' then
    if #rows ~= count then return redis.error_reply('ERR incomplete search fixture inventory') end
    return rows
  end
end
return redis.error_reply('ERR incomplete search fixture scan')
"#)
        .arg(allowed.len())
        .arg(allowed.iter().collect::<Vec<_>>())
        .query(&mut runtime.connection())?;
    Ok(rows
        .into_iter()
        .map(|(key, raw, expiry)| (key, (raw, expiry)))
        .collect())
}

pub fn raw(runtime: &Store<'_>, key: &str) -> Vec<u8> {
    redis::cmd("GET")
        .arg(key)
        .query(&mut runtime.connection())
        .unwrap()
}

pub fn assert_retention(deadline: i64, logical: f64) {
    let margin = deadline - (logical * 1000.0) as i64;
    assert!(
        (298_000..=302_000).contains(&margin),
        "retention margin {margin}ms"
    );
}

fn elapsed(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_micros()).unwrap().max(1)
}

/// The only source is an owned runtime, and restore starts a second independent
/// private process with byte-for-byte RDB data from this single checkpoint.
pub fn recover<'a>(
    binary: &'a Binary,
    primary: &mut Store<'_>,
    allowed: &BTreeSet<String>,
) -> (Store<'a>, Value) {
    let image = inventory(primary, allowed).unwrap();
    assert!(!image.is_empty());
    let old = primary.run_id();
    let start = Instant::now();
    let checkpoint = primary.checkpoint();
    let backup_us = elapsed(start);
    let start = Instant::now();
    primary.stop();
    primary.launch();
    let restart_us = elapsed(start);
    assert_ne!(primary.run_id(), old);
    let restart = inventory(primary, allowed).unwrap();
    assert_eq!(restart, image);
    let start = Instant::now();
    let restored = Store::start(binary, Some(&checkpoint));
    let restore_us = elapsed(start);
    assert_ne!(restored.run_id(), primary.run_id());
    let after = inventory(&restored, allowed).unwrap();
    assert_eq!(after, image);
    let checkpoint_sha = sha256(&checkpoint);
    let proof = json!({
        "backup":{"bytes":checkpoint.len(),"elapsed_us":backup_us,"sha256":checkpoint_sha},
        "restart_us":restart_us, "restore_us":restore_us,
        "initial_sha256":sha256(&serde_json::to_vec(&image).unwrap()),
        "restarted_sha256":sha256(&serde_json::to_vec(&restart).unwrap()),
        "restored_sha256":sha256(&serde_json::to_vec(&after).unwrap()),
        "legacy_reader_input":{"checkpoint_hex":checkpoint_hex(&checkpoint),"checkpoint_sha256":checkpoint_sha}
    });
    (restored, proof)
}

pub fn publish(case: &str, mut proof: Value, observation: Value) {
    proof["case"] = json!(case);
    proof["observation"] = observation;
    proof["external_provider_calls"] = json!(0);
    println!("G04_SEARCH_STATE {proof}");
}
