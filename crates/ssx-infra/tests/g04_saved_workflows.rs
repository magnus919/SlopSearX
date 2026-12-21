//! G04 saved workflow recovery on disposable, private Valkey.
#![cfg(unix)]

#[path = "support/g04_saved_lease_handover.rs"]
mod lease_handover;
#[path = "support/g04_persistent_valkey.rs"]
mod persistence;

use persistence::{Binary, Store, checkpoint_hex, server_ms, sha256};
use serde_json::json;
use ssx_application::{
    policy::{PolicyService, SearchPolicy},
    saved::{
        PreparedDefinition, SavedLimits, SavedPolicy, compare_observations, observe, prepare_create,
    },
    scope::{CatalogSnapshot, EngineCapability, ScopeResolver},
};
use ssx_domain::{SavedSearchId, TenantId};
use ssx_infra::{
    saved_events::codec::{Event, event_id},
    valkey::{
        keys,
        saved::{
            Claim, Error, SavedStore,
            events::{EventLimits, Publication},
        },
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

const TENANT: &str = "g04:saved";
const ACTIVE: &str = "saved-g04-active";
const DELETED: &str = "saved-g04-deleted";
const TOMBSTONES: &str = "mcp:saved:v1:deleted:";

fn tenant() -> TenantId {
    TenantId::new(TENANT).unwrap()
}

fn id(name: &str) -> SavedSearchId {
    SavedSearchId::new(name).unwrap()
}

fn key(kind: &str, name: Option<&str>) -> String {
    keys::saved(kind, &tenant(), name).unwrap()
}

fn policy() -> PolicyService {
    PolicyService {
        policy: SearchPolicy::default(),
        resolver: ScopeResolver::default(),
        catalog: CatalogSnapshot::new(vec![EngineCapability {
            name: "brave".into(),
            enabled: true,
            active: true,
            available: false,
            categories: vec!["general".into()],
            media_types: vec![],
            auth_ready: true,
            circuit_open: false,
            cost_class: "free".into(),
            health_status: "ok".into(),
            health_stale: false,
            enforced_filters: BTreeMap::new(),
        }])
        .unwrap(),
    }
}

fn prepare(policy: &SavedPolicy<'_>, name: &str, now: f64) -> PreparedDefinition {
    prepare_create(
        policy,
        TENANT,
        name,
        &ssx_json::json!({
            "query":"fixture query", "engines":["brave"], "interval_seconds":3600,
            "start_immediately":true, "expires_in_seconds":7200, "retention_seconds":600
        }),
        now,
    )
    .unwrap()
}

fn proposal(claim: &Claim, now: f64) -> (ssx_json::Value, ssx_json::Value, f64) {
    let definition = claim.definition();
    let slot = definition.slot(now).unwrap();
    let observation = observe(
        definition,
        &ssx_domain::SearchResponse {
            scope: ssx_domain::ScopeDecision {
                selected_engines: definition.engines.clone(),
                ..Default::default()
            },
            engine_outcomes: vec![ssx_domain::EngineOutcome {
                engine: "brave".into(),
                status: "ok".into(),
                ..Default::default()
            }],
            ..Default::default()
        },
        now,
    )
    .unwrap();
    let (mut report, baseline) = compare_observations(
        definition,
        observation,
        &slot.run_id,
        slot.scheduled_at.get(),
        now,
        now,
        slot.missed_slots,
    )
    .unwrap();
    report["slot"] = ssx_json::json!(slot.slot);
    (report, baseline.unwrap(), slot.following_due.get())
}

type Inventory = BTreeMap<String, (Vec<u8>, i64)>;

fn fixture_keys() -> BTreeSet<String> {
    let mut allowed = BTreeSet::from(["mcp:saved:v1:tenants".into()]);
    for kind in ["definitions", "definition-count", "recent", "due", "events"] {
        allowed.insert(key(kind, None));
    }
    // The post-checkpoint definition is deliberately excluded from all inventories.
    for name in [ACTIVE, DELETED] {
        for kind in ["definition", "lease", "deleted", "baseline", "reports"] {
            allowed.insert(key(kind, Some(name)));
        }
    }
    allowed
}

// Atomically observe all keys, including persistent tombstones, in the bounded
// fixture database. The allowlist includes only fixture IDs and derived run keys.
fn inventory(runtime: &Store<'_>, allowed: &BTreeSet<String>) -> redis::RedisResult<Inventory> {
    let rows: Vec<(String, Vec<u8>, i64)> = redis::cmd("EVAL_RO")
        .arg(
            r#"
local count = redis.call('DBSIZE')
if count < 1 or count > #KEYS then return redis.error_reply('saved fixture inventory limit') end
local cursor = '0'
local rows, seen, allowed = {}, {}, {}
for _, key in ipairs(KEYS) do allowed[key] = true end
for page = 1, 32 do
  local scan = redis.call('SCAN', cursor, 'COUNT', 32)
  for _, key in ipairs(scan[2]) do
    if not seen[key] then
      if not allowed[key] then return redis.error_reply('ERR unexpected saved fixture key') end
      local bytes = redis.call('DUMP', key)
      if not bytes or #bytes > 8192 then return redis.error_reply('saved fixture image limit') end
      rows[#rows+1] = {key, bytes, redis.call('PEXPIRETIME', key)}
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
"#,
        )
        .arg(allowed.len())
        .arg(allowed.iter().collect::<Vec<_>>())
        .query(&mut runtime.connection())?;
    Ok(rows
        .into_iter()
        .map(|(key, raw, expiry)| (key, (raw, expiry)))
        .collect())
}

fn legacy_writer_tombstone_check(
    runtime: &Store<'_>,
    allowed: &BTreeSet<String>,
) -> Result<(), &'static str> {
    let rows = inventory(runtime, allowed).map_err(|_| "unverified fixture inventory")?;
    if rows.keys().any(|key| key.starts_with(TOMBSTONES)) {
        return Err("retained tombstones require an exclusive writer hold");
    }
    // Passing this one check conveys no permission to start a writer.
    Ok(())
}

fn inventory_sha(rows: &Inventory) -> String {
    sha256(&serde_json::to_vec(rows).unwrap())
}

fn elapsed(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_micros()).unwrap().max(1)
}

fn assert_margin(deadline: i64, expires_at: f64) {
    let margin = deadline - (expires_at * 1000.0) as i64;
    assert!(
        (298_000..=301_000).contains(&margin),
        "retention margin {margin}ms"
    );
}

fn raw(runtime: &Store<'_>, key: &str) -> Vec<u8> {
    redis::cmd("GET")
        .arg(key)
        .query(&mut runtime.connection())
        .unwrap()
}

fn fingerprint(claim: &Claim) -> &str {
    &claim.definition().policy_fingerprint
}

#[tokio::test]
#[ignore = "run the G04 gate with pinned private Valkey"]
async fn g04_saved_workflows_checkpoint_restart_restore() {
    let binary = Binary::pinned();
    let mut primary = Store::start(&binary, None);
    let search = policy();
    let limits = SavedLimits::default();
    let auth = BTreeMap::from([("brave".into(), false)]);
    let policy = SavedPolicy {
        search: &search,
        saved_granted: true,
        auth_configured: &auth,
        limits: &limits,
    };
    let store = SavedStore::new(primary.native(), tenant());
    let mut allowed = fixture_keys();
    let active = id(ACTIVE);
    let deleted = id(DELETED);
    let create_time = store.now().await.unwrap().floor();
    let active_input = prepare(&policy, ACTIVE, create_time);
    assert!(store.create(&active_input).await.unwrap());
    assert!(
        store
            .create(&prepare(&policy, DELETED, create_time))
            .await
            .unwrap()
    );
    assert_eq!(legacy_writer_tombstone_check(&primary, &allowed), Ok(()));
    // Change the retained report count without moving the due observation window.
    let revised = store
        .update(&deleted, 1, &ssx_json::json!({"max_reports": 1}), &policy)
        .await
        .unwrap();
    assert_eq!(revised.revision, 2);
    assert_eq!(revised.max_reports, 1);
    assert_eq!(revised.next_due.get(), create_time);
    let old = store.claim_fresh(&deleted).await.unwrap().unwrap();
    let (old_report, old_baseline, old_next) = proposal(&old, store.now().await.unwrap());
    let old_run = old_report["run_id"].as_str().unwrap();
    let old_report_key = key("report", Some(&format!("{DELETED}:{old_run}")));
    assert!(allowed.insert(old_report_key.clone()));
    assert!(
        store
            .commit(
                &old,
                &old_report,
                Some(&old_baseline),
                old_next,
                fingerprint(&old)
            )
            .await
            .unwrap()
    );
    let before_stale = inventory(&primary, &allowed).unwrap();
    assert!(matches!(
        store.delete(&deleted, 1).await,
        Err(Error::Conflict)
    ));
    assert_eq!(inventory(&primary, &allowed).unwrap(), before_stale);
    store.delete(&deleted, 2).await.unwrap();
    let tombstone = key("deleted", Some(DELETED));
    assert_eq!(raw(&primary, &tombstone), b"2");
    assert_margin(
        inventory(&primary, &allowed).unwrap()[&tombstone].1,
        old.definition().expires_at.get(),
    );
    let removed = [
        key("definition", Some(DELETED)),
        key("baseline", Some(DELETED)),
        key("reports", Some(DELETED)),
        old_report_key,
    ];
    for name in &removed {
        assert!(!inventory(&primary, &allowed).unwrap().contains_key(name));
    }
    assert!(allowed.remove(&removed[3]));
    assert_eq!(
        legacy_writer_tombstone_check(&primary, &allowed),
        Err("retained tombstones require an exclusive writer hold")
    );
    assert_eq!(
        redis::cmd("DEL")
            .arg([key("definitions", None), key("due", None)].as_slice())
            .query::<usize>(&mut primary.connection())
            .unwrap(),
        2
    );
    assert_eq!(store.repair_indexes().await.unwrap(), 1);
    assert_eq!(
        store.due_ids(20).await.unwrap().as_slice(),
        std::slice::from_ref(&active)
    );
    let recent: Vec<String> = redis::cmd("ZRANGE")
        .arg(key("recent", None))
        .arg(0)
        .arg(-1)
        .query(&mut primary.connection())
        .unwrap();
    assert_eq!(recent, [ACTIVE]);
    assert!(store.load(&deleted).await.unwrap().is_none());

    let original = store.claim_fresh(&active).await.unwrap().unwrap();
    assert!(original.definition().baseline.is_none());
    let lease = key("lease", Some(ACTIVE));
    let original_token = raw(&primary, &lease);
    let initial = inventory(&primary, &allowed).unwrap();
    assert!(initial[&lease].1 > server_ms(&mut primary.connection()));
    let first_generation = primary.run_id();
    let start = Instant::now();
    let first_backup = primary.checkpoint();
    let initial_backup = json!({"sha256": sha256(&first_backup), "bytes": first_backup.len(),
        "elapsed_us": elapsed(start)});
    let start = Instant::now();
    primary.stop();
    primary.launch();
    let restart_us = elapsed(start);
    assert_ne!(primary.run_id(), first_generation);
    let restarted = inventory(&primary, &allowed).unwrap();
    assert_eq!(restarted, initial);
    let store = SavedStore::new(primary.native(), tenant());
    let peer = SavedStore::new(primary.native(), tenant());
    assert!(peer.claim_fresh(&active).await.unwrap().is_none());
    assert_eq!(inventory(&primary, &allowed).unwrap(), restarted);

    // Shorten only the synthetic lease, then let the private server expire it
    // under its own clock. Neither definition nor baseline has been rewritten.
    let expiry = server_ms(&mut primary.connection()) + 100;
    assert!(
        redis::cmd("PEXPIREAT")
            .arg(&lease)
            .arg(expiry)
            .query::<bool>(&mut primary.connection())
            .unwrap()
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        while redis::cmd("EXISTS")
            .arg(&lease)
            .query::<bool>(&mut primary.connection())
            .unwrap()
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let (left, right) = tokio::join!(store.claim_fresh(&active), peer.claim_fresh(&active));
    let (left, right) = (left.unwrap(), right.unwrap());
    assert_eq!(
        usize::from(left.is_some()) + usize::from(right.is_some()),
        1
    );
    let winner = left.or(right).unwrap();
    assert_ne!(raw(&primary, &lease), original_token);
    assert_eq!(winner.definition().revision, original.definition().revision);
    assert!(matches!(store.renew(&original).await, Err(Error::Conflict)));
    let (report, baseline, next) = proposal(&winner, store.now().await.unwrap());
    assert_eq!(report["status"], ssx_json::json!("baseline_initialized"));
    assert!(report["events"].as_array().unwrap().is_empty());
    assert!(baseline["records"].as_object().unwrap().is_empty());
    let (stale_report, stale_baseline, stale_next) =
        proposal(&original, store.now().await.unwrap());
    assert_eq!(report["run_id"], stale_report["run_id"]);
    assert_eq!(next, stale_next);
    let owned = inventory(&primary, &allowed).unwrap();
    assert!(
        !store
            .commit(
                &original,
                &stale_report,
                Some(&stale_baseline),
                stale_next,
                fingerprint(&original)
            )
            .await
            .unwrap()
    );
    assert!(
        !store
            .commit(&winner, &report, Some(&baseline), next, "withdrawn-policy")
            .await
            .unwrap()
    );
    assert_eq!(inventory(&primary, &allowed).unwrap(), owned);
    let event = Event::report(winner.definition(), &report, &event_id().unwrap()).unwrap();
    let publish = || Publication {
        event: &event,
        limits: EventLimits::default(),
    };
    let (a, b) = tokio::join!(
        store.commit_event(
            &winner,
            &report,
            Some(&baseline),
            next,
            fingerprint(&winner),
            publish()
        ),
        peer.commit_event(
            &winner,
            &report,
            Some(&baseline),
            next,
            fingerprint(&winner),
            publish()
        )
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_eq!(usize::from(a.committed) + usize::from(b.committed), 1);
    let event_cursor = a.cursor.or(b.cursor).unwrap();
    let run = report["run_id"].as_str().unwrap().to_owned();
    let report_key = key("report", Some(&format!("{ACTIVE}:{run}")));
    assert!(allowed.insert(report_key.clone()));
    let baseline_key = key("baseline", Some(ACTIVE));
    let definition_key = key("definition", Some(ACTIVE));
    let completed = inventory(&primary, &allowed).unwrap();
    assert!(!completed.contains_key(&lease));
    let stream: Vec<(String, Vec<String>)> = redis::cmd("XRANGE")
        .arg(key("events", None))
        .arg("-")
        .arg("+")
        .query(&mut primary.connection())
        .unwrap();
    assert_eq!(
        stream,
        [(
            event_cursor.as_str().to_owned(),
            vec![
                "payload".into(),
                String::from_utf8(event.bytes().unwrap()).unwrap(),
            ]
        )]
    );
    let report_ids: Vec<String> = redis::cmd("ZRANGE")
        .arg(key("reports", Some(ACTIVE)))
        .arg(0)
        .arg(-1)
        .query(&mut primary.connection())
        .unwrap();
    assert_eq!(report_ids, [run.as_str()]);
    for name in &removed {
        assert!(!completed.contains_key(name));
    }
    assert_eq!(completed[&tombstone], restarted[&tombstone]);
    assert_margin(
        completed[&definition_key].1,
        winner.definition().expires_at.get(),
    );
    assert_margin(
        completed[&report_key].1,
        report["expires_at"].as_f64().unwrap(),
    );
    assert_margin(
        completed[&baseline_key].1,
        baseline["expires_at"].as_f64().unwrap(),
    );
    assert!(completed[&report_key].1 < completed[&definition_key].1);
    assert_eq!(
        raw(&primary, &baseline_key),
        ssx_json::to_vec(&baseline).unwrap()
    );
    assert_eq!(
        raw(&primary, &report_key),
        ssx_json::to_vec(&report).unwrap()
    );
    assert!(store.due_ids(20).await.unwrap().is_empty());

    let start = Instant::now();
    let checkpoint = primary.checkpoint();
    let backup = json!({"sha256": sha256(&checkpoint), "bytes": checkpoint.len(),
        "elapsed_us": elapsed(start)});
    let post = id("saved-g04-after-checkpoint");
    assert!(
        store
            .create(&prepare(&policy, post.as_str(), create_time))
            .await
            .unwrap()
    );
    assert!(store.load(&post).await.unwrap().is_some());
    let generation = primary.run_id();
    primary.stop();
    let start = Instant::now();
    let restored = Store::start(&binary, Some(&checkpoint));
    let restore_us = elapsed(start);
    assert_ne!(restored.run_id(), generation);
    let recovered = inventory(&restored, &allowed).unwrap();
    assert_eq!(recovered, completed);
    let reverse = SavedStore::new(restored.native(), tenant());
    assert!(reverse.load(&post).await.unwrap().is_none());
    assert!(reverse.load(&deleted).await.unwrap().is_none());
    let definition = reverse.load(&active).await.unwrap().unwrap();
    assert_eq!(definition.baseline, Some(baseline));
    assert_eq!(definition.latest_run_id.as_deref(), Some(run.as_str()));
    assert_eq!(definition.next_due.get(), next);
    assert_eq!(
        reverse.report(&active, &run, &policy).await.unwrap(),
        Some(report)
    );
    assert!(
        reverse
            .for_tenant(TenantId::new("g04:other").unwrap())
            .report(&active, &run, &policy)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        legacy_writer_tombstone_check(&restored, &allowed),
        Err("retained tombstones require an exclusive writer hold")
    );
    assert_eq!(inventory(&restored, &allowed).unwrap(), recovered);
    let reader = json!({
        "checkpoint_hex": checkpoint_hex(&checkpoint),
        "checkpoint_sha256": backup["sha256"],
        "keys": [
            {"name": definition_key, "sha256":sha256(&raw(&restored, &definition_key)),
             "deadline_ms":recovered[&definition_key].1},
            {"name": report_key, "sha256":sha256(&raw(&restored, &report_key)),
             "deadline_ms":recovered[&report_key].1},
            {"name": baseline_key, "sha256":sha256(&raw(&restored, &baseline_key)),
             "deadline_ms":recovered[&baseline_key].1},
            {"name": tombstone, "sha256":sha256(&raw(&restored, &tombstone)),
             "deadline_ms":recovered[&tombstone].1}
        ],
        "read_at": reverse.now().await.unwrap(),
        "next_due": next,
        "run_id":run,
        "event_cursor":event_cursor.as_str()
    });
    assert!(
        redis::cmd("PERSIST")
            .arg(&tombstone)
            .query::<bool>(&mut restored.connection())
            .unwrap()
    );
    assert_eq!(inventory(&restored, &allowed).unwrap()[&tombstone].1, -1);
    assert_eq!(
        legacy_writer_tombstone_check(&restored, &allowed),
        Err("retained tombstones require an exclusive writer hold")
    );
    let persistent = inventory(&restored, &allowed).unwrap();
    let unexpected = [
        "outside-saved-fixture".into(),
        key("definition", Some("saved-g04-unexpected")),
        key("report", Some(&format!("{ACTIVE}:{run}-unexpected"))),
    ];
    for name in unexpected {
        redis::cmd("SET")
            .arg(&name)
            .arg("synthetic")
            .query::<()>(&mut restored.connection())
            .unwrap();
        let error = inventory(&restored, &allowed).unwrap_err();
        assert_eq!(error.detail(), Some("unexpected saved fixture key"));
        assert_eq!(
            legacy_writer_tombstone_check(&restored, &allowed),
            Err("unverified fixture inventory")
        );
        assert_eq!(
            redis::cmd("DEL")
                .arg(&name)
                .query::<usize>(&mut restored.connection())
                .unwrap(),
            1
        );
        assert_eq!(inventory(&restored, &allowed).unwrap(), persistent);
    }
    println!(
        "G04_SAVED_WORKFLOWS {}",
        json!({
            "case":"checkpoint_restart_restore", "initial_backup":initial_backup, "backup":backup,
            "restart_us":restart_us, "restore_us":restore_us,
            "initial_inventory_sha256":inventory_sha(&initial),
            "restarted_inventory_sha256":inventory_sha(&restarted),
            "completed_inventory_sha256":inventory_sha(&completed),
            "restored_inventory_sha256":inventory_sha(&recovered),
            "lease_deadline_ms":initial[&lease].1, "restarted_lease_deadline_ms":restarted[&lease].1,
            "tombstone_deadline_ms":initial[&tombstone].1,
            "restored_tombstone_deadline_ms":recovered[&tombstone].1,
            "tombstone_preflight":{
                "scope":"disposable_saved_fixture",
                "state":"hold_required",
                "legacy_writer_attempted":false
            },
            "controls":[
                "stale_revision_without_write", "deleted_children_removed", "repaired_due_and_definitions",
                "live_owner_blocks_contender", "one_recovered_owner", "stale_and_policy_publish_without_write",
                "one_report_baseline_event", "post_checkpoint_definition_missing",
                "cross_tenant_report_missing", "persistent_tombstone_refused", "unexpected_namespace_refused",
                "unexpected_saved_id_refused", "unexpected_report_run_refused"
            ],
            "legacy_reader_input":reader, "provider_calls":0
        })
    );
}
