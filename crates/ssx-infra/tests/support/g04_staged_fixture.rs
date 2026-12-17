//! Synthetic staged data and bounded private-store observations for G04.
use super::persistence::{Store, sha256};
use ssx_application::{policy::*, scope::*};
use ssx_domain::{
    LeaseToken, SearchRequest, StagedSearchId, TenantId, WallClockTimestamp,
    canonical::{JsonProfile, canonical_json, plan_digest},
    staged::{Record, identity},
};
use ssx_infra::valkey::{
    keys,
    scripts::Staged,
    staged::{OwnedStage, RecordRead, StagedStore},
};
use ssx_json::{Value, json};
use std::{collections::BTreeMap, time::Instant};

pub const QUERY: &str = "private staged migration fixture 雪";
const LEGACY_ADMIT: &str = include_str!("../../src/valkey/scripts/staged_admit_script.lua");

pub fn tenant() -> TenantId {
    TenantId::new("g04:staged:tenant").unwrap()
}

pub fn now(seconds: f64) -> WallClockTimestamp {
    WallClockTimestamp::new(seconds).unwrap()
}

pub fn token(text: &str) -> LeaseToken<StagedSearchId> {
    LeaseToken::new(text).unwrap()
}

pub struct Draft {
    pub record: Record,
    policy: PolicyService,
    scope: ValidatedScope,
}

pub struct Keys {
    pub record: String,
    pub idem: String,
    pub index: String,
    pub lease: String,
    marker: String,
    record_pattern: String,
}

impl Draft {
    pub fn new(id: &str, query: &str, epoch: f64) -> Self {
        let engine = EngineCapability {
            name: "alpha".into(),
            enabled: true,
            active: true,
            available: true,
            categories: vec!["general".into()],
            media_types: vec![],
            auth_ready: true,
            circuit_open: false,
            cost_class: "free".into(),
            health_status: "ok".into(),
            health_stale: false,
            enforced_filters: BTreeMap::new(),
        };
        let policy = PolicyService {
            policy: SearchPolicy::default(),
            catalog: CatalogSnapshot::new(vec![engine]).unwrap(),
            resolver: ScopeResolver::default(),
        };
        let scope = policy
            .authorize(ScopeProposal::generic(SearchRequest {
                query: query.into(),
                engines: Some(vec!["alpha".into()]),
                ..Default::default()
            }))
            .unwrap();
        let template: Value =
            ssx_json::from_str(include_str!("../../../xtask/fixtures/w11/corpus.json")).unwrap();
        let mut data = template["record"].clone();
        data["operation_id"] = json!(id);
        data["tenant"] = json!(tenant().as_str());
        data["accepted_at"] = json!(epoch);
        data["execution_deadline_at"] = json!(epoch + 30.0);
        data["expires_at"] = json!(epoch + 3600.0);
        data["plan"]["query"] = json!(query);
        data["stages"].as_array_mut().unwrap()[0]["enforcement"] = Value::Object(
            scope
                .preview()
                .enforcement
                .iter()
                .map(|(name, value)| (name.clone(), value.to_value()))
                .collect(),
        );
        data["plan_digest"] = json!(plan_digest(&identity(&data)).unwrap());
        let record = Record::from_value(data).unwrap();
        Self {
            record,
            policy,
            scope,
        }
    }

    pub fn keys(&self, idem: &str) -> Keys {
        let tenant = tenant();
        let id = self.record.id();
        let record_prefix = keys::staged("record", &tenant, None).unwrap();
        Keys {
            record: keys::staged("record", &tenant, Some(id.as_str())).unwrap(),
            idem: keys::staged("idem", &tenant, Some(idem)).unwrap(),
            index: keys::staged("index", &tenant, None).unwrap(),
            lease: keys::staged("lease", &tenant, Some(id.as_str())).unwrap(),
            marker: keys::staged("tenant", &tenant, None).unwrap(),
            record_pattern: format!("{record_prefix}:*"),
        }
    }

    /// Execute the accepted original Lua with a Python-compatible ASCII JSON
    /// fixture. The actual Python reader is exercised against the final RDB.
    pub fn seed_legacy(&self, store: &Store<'_>, k: &Keys, epoch: f64) -> (String, Vec<u8>) {
        let bytes = canonical_json(self.record.value(), JsonProfile::AsciiCompact).unwrap();
        redis::cmd("EVAL")
            .arg(LEGACY_ADMIT)
            .arg(5)
            .arg(&[
                k.record.as_str(),
                k.idem.as_str(),
                k.index.as_str(),
                keys::STAGED_READY,
                k.marker.as_str(),
            ])
            .arg(self.record.value()["plan_digest"].as_str().unwrap())
            .arg(epoch)
            .arg(32)
            .arg(3900)
            .arg(bytes.as_slice())
            .arg(self.record.expires_at())
            .arg(&k.record_pattern)
            .arg(self.record.id().as_str())
            .query(&mut store.connection())
            .unwrap()
    }

    pub async fn admit(&self, store: &StagedStore<'_>, idem: &str, epoch: f64) -> Staged {
        store
            .admit(&self.policy, &self.record, idem, &[&self.scope], now(epoch))
            .await
            .unwrap()
            .status
    }
}

pub async fn read(store: &StagedStore<'_>, draft: &Draft, epoch: f64) -> Record {
    let RecordRead::Found(record) = store
        .read(&tenant(), &draft.record.id(), now(epoch))
        .await
        .unwrap()
    else {
        panic!("staged record missing before logical expiry")
    };
    record
}

pub fn complete(owner: &OwnedStage, epoch: f64) -> Record {
    let mut value = owner.record().value().clone();
    value["state"] = json!("completed");
    value["owner_token"] = Value::Null;
    value["stop_reason"] = Value::Null;
    let stage = &mut value["stages"].as_array_mut().unwrap()[0];
    stage["state"] = json!("done");
    let attempt = stage["attempts"]
        .as_array_mut()
        .unwrap()
        .last_mut()
        .unwrap();
    attempt["state"] = json!("done");
    attempt["finished_at"] = json!(epoch);
    attempt["observed_engine_calls"] = json!(0);
    Record::from_value(value).unwrap()
}

pub async fn reconcile(store: &StagedStore<'_>, epoch: f64, acknowledged: &mut Vec<Record>) {
    let mut cursor = 0;
    for _ in 0..64 {
        cursor = store
            .reconcile_indexes_acknowledged(cursor, now(epoch), |record| acknowledged.push(record))
            .await
            .unwrap();
        if cursor == 0 {
            return;
        }
    }
    panic!("bounded staged reconciliation did not finish");
}

pub fn score(store: &Store<'_>, index: &str, member: &str) -> Option<f64> {
    redis::cmd("ZSCORE")
        .arg(index)
        .arg(member)
        .query(&mut store.connection())
        .unwrap()
}

pub fn get(store: &Store<'_>, key: &str) -> Vec<u8> {
    redis::cmd("GET")
        .arg(key)
        .query(&mut store.connection())
        .unwrap()
}

pub type Inventory = BTreeMap<String, (Vec<u8>, i64)>;

/// This atomic read has no caller-supplied keys, and only sees the bounded
/// disposable database. DUMP covers Valkey type, exact bytes and ZSET scores.
pub fn inventory(store: &Store<'_>) -> Inventory {
    let observations: Vec<(String, Vec<u8>, i64)> = redis::cmd("EVAL_RO")
        .arg(r#"
local count = redis.call('DBSIZE')
if count < 1 or count > 96 then return redis.error_reply('fixture key inventory limit') end
local cursor = '0'
local rows = {}
local seen = {}
for page = 1, 96 do
  local scan = redis.call('SCAN', cursor, 'COUNT', 96)
  for _, key in ipairs(scan[2]) do
    if not seen[key] then
      if not string.match(key, '^mcp:staged:v1:') then return redis.error_reply('unexpected namespace') end
      local bytes = redis.call('DUMP', key)
      if not bytes or #bytes > 8192 then return redis.error_reply('fixture image limit') end
      rows[#rows + 1] = {key, bytes, redis.call('PEXPIRETIME', key)}
      seen[key] = true
    end
  end
  cursor = scan[1]
  if cursor == '0' then
    if #rows ~= count then return redis.error_reply('changed fixture inventory') end
    return rows
  end
end
return redis.error_reply('incomplete fixture inventory')
"#)
        .arg(0)
        .query(&mut store.connection())
        .unwrap();
    observations
        .into_iter()
        .map(|(key, bytes, deadline)| (key, (bytes, deadline)))
        .collect()
}

pub fn inventory_digest(inventory: &Inventory) -> String {
    sha256(&serde_json::to_vec(inventory).unwrap())
}

pub fn assert_retention(physical_deadline_ms: i64, logical_deadline_s: f64) {
    let margin_ms = physical_deadline_ms - (logical_deadline_s * 1000.0) as i64;
    assert!(
        (298_000..=302_000).contains(&margin_ms),
        "staged record physical retention margin {margin_ms}ms"
    );
}

pub fn elapsed_us(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_micros()).unwrap().max(1)
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
