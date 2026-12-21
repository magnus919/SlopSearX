//! Private G04 saved-event persistence and acknowledgement rollback rehearsal.
#![cfg(unix)]

#[path = "support/g04_persistent_valkey.rs"]
mod persistence;
#[path = "support/g04_saved_projection.rs"]
mod projection;

use persistence::{Binary, Store, checkpoint_hex, server_ms, sha256};
use projection::{Inventory, Plan, Refusal, StreamRows};
use redis::Connection;
use ssx_application::{
    policy::{PolicyService, SearchPolicy},
    saved::{SavedLimits, SavedPolicy, prepare_create},
    scope::{CatalogSnapshot, EngineCapability, ScopeResolver},
};
use ssx_domain::{SavedSearchId, TenantId};
use ssx_infra::{
    saved_events::codec::{ConsumerId, Cursor},
    valkey::saved::{
        SavedStore,
        events::{AckStatus, EventError, EventLimits, acknowledgement_key},
    },
};
use ssx_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

const TENANT: &str = "g04-workspace";
const CONSUMER: &str = "g04-reader";
const SECOND: &str = "second-reader";
const LEGACY_KEY: &str = "mcp:saved:v1:event-ack:g04-workspace:g04-reader";
const SECOND_LEGACY_KEY: &str = "mcp:saved:v1:event-ack:g04-workspace:second-reader";
const STREAM: &str = "mcp:saved:v1:events:g04-workspace";
const CONSUMERS: &str = "mcp:saved:v1:event-consumers:g04-workspace";
const RETENTION_SECONDS: u32 = 604_800;
const LEGACY_ACK: &str = include_str!("../../../docs/rust-rewrite/g04/saved-legacy-ack.lua");
const LEGACY_READ: &str = include_str!("../../../docs/rust-rewrite/g04/saved-legacy-read.lua");

fn tenant() -> TenantId {
    TenantId::new(TENANT).unwrap()
}

fn consumer(value: &str) -> ConsumerId {
    ConsumerId::new(value).unwrap()
}

fn key(consumer: &str) -> String {
    acknowledgement_key(&tenant(), &ConsumerId::new(consumer).unwrap())
}

fn limits() -> EventLimits {
    EventLimits::new(10, RETENTION_SECONDS, 8).unwrap()
}

fn saved(server: &Store<'_>) -> SavedStore {
    SavedStore::new(server.native(), tenant())
}

async fn native_events(server: &Store<'_>) -> [Cursor; 3] {
    let store = saved(server);
    let search = PolicyService {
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
    };
    let saved_limits = SavedLimits::default();
    let auth = BTreeMap::from([("brave".into(), false)]);
    let policy = SavedPolicy {
        search: &search,
        saved_granted: true,
        auth_configured: &auth,
        limits: &saved_limits,
    };
    let mut cursors = Vec::new();
    for name in ["g04-first", "g04-second", "g04-third"] {
        let now = store.now().await.unwrap();
        let prepared = prepare_create(&policy, TENANT, name,
            &json!({"query":"offline fixture","engines":["brave"],"interval_seconds":60,"expires_in_seconds":600}),
            now).unwrap();
        assert!(store.create(&prepared).await.unwrap());
        let (_, cursor) = store
            .pause_event(&SavedSearchId::new(name).unwrap(), 1, &policy, limits())
            .await
            .unwrap();
        cursors.push(cursor);
    }
    cursors.try_into().unwrap()
}

fn get(connection: &mut Connection, key: &str) -> Option<String> {
    redis::cmd("GET").arg(key).query(connection).unwrap()
}

fn consumer_horizon(server: &Store<'_>) -> f64 {
    redis::cmd("ZSCORE")
        .arg(CONSUMERS)
        .arg(CONSUMER)
        .query(&mut server.connection())
        .unwrap()
}

fn inventory(server: &Store<'_>) -> Inventory {
    Inventory::capture(&mut server.connection()).unwrap()
}

fn legacy_cutoff(now_ms: i64) -> String {
    format!("{}-0", now_ms - i64::from(RETENTION_SECONDS) * 1000)
}

fn seed_legacy_ack(server: &Store<'_>, identity: &str, cursor: &Cursor) {
    let mut connection = server.connection();
    let now_ms = server_ms(&mut connection);
    let now = now_ms as f64 / 1000.0;
    let ttl = RETENTION_SECONDS + 300;
    let status: i64 = redis::cmd("EVAL")
        .arg(LEGACY_ACK)
        .arg(3)
        .arg(format!("mcp:saved:v1:event-ack:{TENANT}:{identity}"))
        .arg(CONSUMERS)
        .arg(STREAM)
        .arg(now)
        .arg(cursor.as_str())
        .arg(ttl)
        .arg(now + f64::from(ttl))
        .arg(identity)
        .arg(8)
        .arg(legacy_cutoff(now_ms))
        .query(&mut connection)
        .unwrap();
    assert_eq!(status, 1);
}

fn legacy_read(server: &Store<'_>, ack_key: &str, expected: &Cursor, next: &Cursor) -> String {
    let mut connection = server.connection();
    let acknowledged = get(&mut connection, ack_key).unwrap();
    assert_eq!(Cursor::new(acknowledged.as_str()).unwrap(), *expected);
    let cutoff = legacy_cutoff(server_ms(&mut connection));
    let (_, events): (String, StreamRows) = redis::cmd("EVAL")
        .arg(LEGACY_READ)
        .arg(1)
        .arg(STREAM)
        .arg(cutoff)
        .arg(acknowledged)
        .arg(10)
        .query(&mut connection)
        .unwrap();
    let [(cursor, fields)] = events.as_slice() else {
        panic!("legacy resume expected one event");
    };
    assert_eq!(cursor, next.as_str());
    let [field, payload] = fields.as_slice() else {
        panic!("legacy event payload shape");
    };
    assert_eq!(field, b"payload");
    let event: Value = ssx_json::from_slice(payload).unwrap();
    assert_eq!(event["saved_search_id"], "g04-third");
    assert_eq!(event["event_type"], "definition_paused");
    sha256(payload)
}

async fn native_read(server: &Store<'_>, expected: &Cursor, next: &Cursor) {
    let batch = saved(server)
        .read_events(&consumer(CONSUMER), None, 10, limits())
        .await
        .unwrap();
    assert_eq!(&batch.acknowledged, expected);
    assert_eq!(&batch.requested, expected);
    assert!(!batch.gap() && !batch.legacy_recovery);
    let [(cursor, event)] = batch.events.as_slice() else {
        panic!("native resume expected one event");
    };
    assert_eq!(cursor, next);
    assert_eq!(event.payload()["saved_search_id"], "g04-third");
}

fn elapsed_us(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_micros()).unwrap()
}

fn wait_for_expiry(remaining_ms: i64) {
    if remaining_ms > 0 {
        std::thread::sleep(Duration::from_millis(
            u64::try_from(remaining_ms).unwrap() + 1,
        ));
    }
}

fn expires_without_resurrecting(binary: &Binary) -> i64 {
    let mut store = Store::start(binary, None);
    let deadline = {
        let mut connection = store.connection();
        let deadline = server_ms(&mut connection) + 1500;
        let reply: String = redis::cmd("SET")
            .arg("fixture-expiry")
            .arg("expires")
            .arg("PXAT")
            .arg(deadline)
            .query(&mut connection)
            .unwrap();
        assert_eq!(reply, "OK");
        deadline
    };
    let checkpoint = store.checkpoint();
    assert_eq!(inventory(&store).expiry("fixture-expiry"), deadline);
    let remaining_ms = deadline - server_ms(&mut store.connection());
    store.stop();
    if remaining_ms > 0 {
        std::thread::sleep(Duration::from_millis(
            u64::try_from(remaining_ms).unwrap() + 1,
        ));
    }
    let restored = Store::start(binary, Some(&checkpoint));
    let mut connection = restored.connection();
    assert!(server_ms(&mut connection) >= deadline);
    assert!(get(&mut connection, "fixture-expiry").is_none());
    assert_eq!(inventory(&restored).len(), 0);
    deadline
}

#[tokio::test]
#[ignore = "run the G04 gate with pinned private Valkey"]
async fn g04_saved_event_checkpoint_restart_restore_and_rollback() {
    let binary = Binary::pinned();
    let mut source = Store::start(&binary, None);
    let [first, second, third] = native_events(&source).await;
    assert!(first < second && second < third);
    seed_legacy_ack(&source, CONSUMER, &first);
    let advanced = saved(&source)
        .acknowledge_event(&consumer(CONSUMER), &second, limits())
        .await
        .unwrap();
    assert_eq!(advanced.status, AckStatus::Advanced);
    let replay = saved(&source)
        .acknowledge_event(&consumer(CONSUMER), &first, limits())
        .await
        .unwrap();
    assert_eq!(replay.status, AckStatus::Idempotent);
    assert_eq!(replay.cursor, second);
    assert_eq!(
        get(&mut source.connection(), LEGACY_KEY).as_deref(),
        Some(first.as_str())
    );
    native_read(&source, &second, &third).await;

    let only_native = saved(&source)
        .acknowledge_event(&consumer(SECOND), &second, limits())
        .await
        .unwrap();
    assert_eq!(only_native.status, AckStatus::Advanced);
    assert!(get(&mut source.connection(), SECOND_LEGACY_KEY).is_none());

    let census = inventory(&source);
    let authority_expiry = census.expiry(&key(CONSUMER));
    let prior_expiry = census.expiry(LEGACY_KEY);
    assert!(authority_expiry >= prior_expiry);
    let start = Instant::now();
    let backup = source.checkpoint();
    let backup_us = elapsed_us(start);
    let backup_sha = sha256(&backup);
    let outside_checkpoint = saved(&source)
        .acknowledge_event(&consumer(CONSUMER), &third, limits())
        .await
        .unwrap();
    assert_eq!(outside_checkpoint.status, AckStatus::Advanced);
    assert_eq!(outside_checkpoint.cursor, third);
    let old_generation = source.run_id();
    source.stop();

    let start = Instant::now();
    source.launch();
    let restarted_generation = source.run_id();
    let restarted = inventory(&source);
    assert_eq!(restarted, census);
    native_read(&source, &second, &third).await;
    let restart_us = elapsed_us(start);
    assert_ne!(restarted_generation, old_generation);
    source.stop();

    let start = Instant::now();
    assert_eq!(sha256(&backup), backup_sha);
    let mut restored = Store::start(&binary, Some(&backup));
    let restored_generation = restored.run_id();
    assert_ne!(restored_generation, old_generation);
    assert_ne!(restored_generation, restarted_generation);
    let restored_inventory = inventory(&restored);
    assert_eq!(restored_inventory, census);
    native_read(&restored, &second, &third).await;
    let restore_us = elapsed_us(start);
    let plan = Plan::capture(&mut restored.connection()).unwrap();
    let writes = plan.apply(&mut restored.connection()).unwrap();
    assert_eq!(writes, 2);
    let projected = inventory(&restored);
    assert!(restored_inventory.unchanged_except(
        &projected,
        &BTreeSet::from([LEGACY_KEY.to_owned(), SECOND_LEGACY_KEY.to_owned()])
    ));
    assert_eq!(projected.expiry(LEGACY_KEY), authority_expiry);
    assert_eq!(
        projected.expiry(SECOND_LEGACY_KEY),
        census.expiry(&key(SECOND))
    );
    let event_sha = legacy_read(&restored, LEGACY_KEY, &second, &third);
    assert_eq!(
        legacy_read(&restored, SECOND_LEGACY_KEY, &second, &third),
        event_sha
    );
    assert_eq!(inventory(&restored), projected);
    let reader_checkpoint = restored.checkpoint();
    let projected_generation = restored.run_id();
    restored.stop();
    restored.launch();
    assert_ne!(restored.run_id(), projected_generation);
    assert_eq!(inventory(&restored), projected);
    let retry_writes = Plan::capture(&mut restored.connection())
        .unwrap()
        .apply(&mut restored.connection())
        .unwrap();
    assert_eq!(retry_writes, 0);
    assert_eq!(inventory(&restored), projected);
    assert_eq!(
        legacy_read(&restored, LEGACY_KEY, &second, &third),
        event_sha
    );
    let expired_deadline = expires_without_resurrecting(&binary);
    println!(
        "G04_SAVED_EVENTS {}",
        json!({
            "case":"checkpoint_restart_restore_and_rollback",
            "backup":{"elapsed_us":backup_us,"sha256":backup_sha,"bytes":backup.len()},
            "restart":{"elapsed_us":restart_us,"generation_changed":true},
            "restore":{"elapsed_us":restore_us,"generation_changed":true,"archive_bytes_verified":true},
            "inventory":{"keys":census.len(),"before_sha256":census.digest(),"restart_sha256":restarted.digest(),"restore_sha256":restored_inventory.digest()},
            "cursor":{"legacy_before":first.as_str(),"native_at_backup":second.as_str(),"native_after_backup":third.as_str(),
                      "native_replay_did_not_regress":true,"legacy_after":second.as_str(),"legacy_next":third.as_str()},
            "retention":{"ack_before_ms":authority_expiry,"legacy_after_ms":projected.expiry(LEGACY_KEY),
                         "native_only_ack_ms":census.expiry(&key(SECOND)),
                     "native_only_legacy_after_ms":projected.expiry(SECOND_LEGACY_KEY),
                     "stream_ms":projected.expiry(STREAM),"consumers_ms":projected.expiry(CONSUMERS),
                         "expired_control_deadline_ms":expired_deadline,"expired_control_restored":false},
            "post_checkpoint_ack_writes_excluded":1,"projection_writes":writes,"retry_writes":retry_writes,
            "legacy_reader":{"checkpoint_hex":checkpoint_hex(&reader_checkpoint),"checkpoint_sha256":sha256(&reader_checkpoint),
                             "resumed_payload_sha256":event_sha,"tenant":TENANT,"consumer":CONSUMER,
                         "native_only_consumer":SECOND,"native_only_cursor_preserved":true},
            "provider_calls":0
        })
    );
}

async fn two_consumers(server: &Store<'_>) -> [Cursor; 3] {
    let [first, second, third] = native_events(server).await;
    seed_legacy_ack(server, CONSUMER, &first);
    for identity in [CONSUMER, SECOND] {
        let ack = saved(server)
            .acknowledge_event(&consumer(identity), &second, limits())
            .await
            .unwrap();
        assert_eq!(ack.status, AckStatus::Advanced);
    }
    [first, second, third]
}

fn assert_refusal(server: &Store<'_>, expected: Refusal) {
    let before = inventory(server);
    assert_eq!(
        Plan::capture(&mut server.connection()).unwrap_err(),
        expected
    );
    assert_eq!(inventory(server), before);
}

fn assert_stale_plan(plan: &Plan, connection: &mut Connection) {
    let before = Inventory::capture(connection).unwrap();
    assert_eq!(plan.apply(connection), Err(Refusal::ChangedAuthority));
    assert_eq!(Inventory::capture(connection).unwrap(), before);
}

#[tokio::test]
#[ignore = "run the G04 gate with pinned private Valkey"]
async fn g04_saved_event_projection_refuses_unrepresentable_or_changed_authority() {
    let binary = Binary::pinned();
    {
        let server = Store::start(&binary, None);
        let [_, second, _] = two_consumers(&server).await;
        let ack = saved(&server)
            .acknowledge_event(&consumer("split:reader"), &second, limits())
            .await
            .unwrap();
        assert_eq!(ack.status, AckStatus::Advanced);
        assert_refusal(&server, Refusal::AmbiguousLegacyKey);
    }
    {
        let server = Store::start(&binary, None);
        let [_, _, third] = two_consumers(&server).await;
        redis::cmd("SET")
            .arg(LEGACY_KEY)
            .arg(third.as_str())
            .arg("KEEPTTL")
            .query::<()>(&mut server.connection())
            .unwrap();
        assert_refusal(&server, Refusal::LegacyConflict);
    }
    {
        let server = Store::start(&binary, None);
        two_consumers(&server).await;
        redis::cmd("ZREM")
            .arg(CONSUMERS)
            .arg(SECOND)
            .query::<()>(&mut server.connection())
            .unwrap();
        assert_refusal(&server, Refusal::IncompleteAuthority);
    }
    {
        let server = Store::start(&binary, None);
        two_consumers(&server).await;
        redis::cmd("SET")
            .arg(key(SECOND))
            .arg("9007199254740992-0")
            .arg("KEEPTTL")
            .query::<()>(&mut server.connection())
            .unwrap();
        assert_refusal(&server, Refusal::UnsupportedCursor);
    }
    {
        let server = Store::start(&binary, None);
        let [first, _, third] = two_consumers(&server).await;
        let plan = Plan::capture(&mut server.connection()).unwrap();
        let advanced = saved(&server)
            .acknowledge_event(&consumer(SECOND), &third, limits())
            .await
            .unwrap();
        assert_eq!(advanced.status, AckStatus::Advanced);
        let before = inventory(&server);
        assert_eq!(
            plan.apply(&mut server.connection()),
            Err(Refusal::ChangedAuthority)
        );
        assert_eq!(inventory(&server), before);
        assert_eq!(
            get(&mut server.connection(), LEGACY_KEY).as_deref(),
            Some(first.as_str())
        );
    }
    {
        let server = Store::start(&binary, None);
        two_consumers(&server).await;
        let deadline = inventory(&server).expiry(&key(CONSUMER)) + 30_000;
        let changed: bool = redis::cmd("PEXPIREAT")
            .arg(LEGACY_KEY)
            .arg(deadline)
            .query(&mut server.connection())
            .unwrap();
        assert!(changed);
        assert_refusal(&server, Refusal::LegacyConflict);
    }
    {
        let server = Store::start(&binary, None);
        two_consumers(&server).await;
        let mut connection = server.connection();
        redis::cmd("SET")
            .arg("fixture:before")
            .arg("present")
            .query::<()>(&mut connection)
            .unwrap();
        let plan = Plan::capture(&mut connection).unwrap();
        redis::cmd("RENAME")
            .arg("fixture:before")
            .arg("fixture:after")
            .query::<()>(&mut connection)
            .unwrap();
        let before = Inventory::capture(&mut connection).unwrap();
        assert_eq!(plan.apply(&mut connection), Err(Refusal::ChangedAuthority));
        assert_eq!(Inventory::capture(&mut connection).unwrap(), before);
    }
    {
        let server = Store::start(&binary, None);
        two_consumers(&server).await;
        let mut connection = server.connection();
        let deadline_ms = server_ms(&mut connection) + 1500;
        redis::cmd("ZADD")
            .arg(CONSUMERS)
            .arg(deadline_ms as f64 / 1000.0)
            .arg(SECOND)
            .query::<()>(&mut connection)
            .unwrap();
        let plan = Plan::capture(&mut connection).unwrap();
        let before = Inventory::capture(&mut connection).unwrap();
        wait_for_expiry(deadline_ms - server_ms(&mut connection));
        assert!(server_ms(&mut connection) >= deadline_ms);
        assert_eq!(plan.apply(&mut connection), Err(Refusal::ChangedAuthority));
        assert_eq!(Inventory::capture(&mut connection).unwrap(), before);
    }
    {
        let server = Store::start(&binary, None);
        let [first, _, _] = two_consumers(&server).await;
        seed_legacy_ack(&server, "orphan-reader", &first);
        assert_refusal(&server, Refusal::IncompleteAuthority);
    }
    {
        let server = Store::start(&binary, None);
        two_consumers(&server).await;
        let mut connection = server.connection();
        redis::cmd("SET")
            .arg("fixture:other")
            .arg("original")
            .query::<()>(&mut connection)
            .unwrap();
        let plan = Plan::capture(&mut connection).unwrap();
        redis::cmd("SET")
            .arg("fixture:other")
            .arg("changed")
            .arg("KEEPTTL")
            .query::<()>(&mut connection)
            .unwrap();
        assert_stale_plan(&plan, &mut connection);
    }
    {
        let server = Store::start(&binary, None);
        two_consumers(&server).await;
        let mut connection = server.connection();
        let deadline = server_ms(&mut connection) + 60_000;
        redis::cmd("SET")
            .arg("fixture:other")
            .arg("unchanged")
            .arg("PXAT")
            .arg(deadline)
            .query::<()>(&mut connection)
            .unwrap();
        let plan = Plan::capture(&mut connection).unwrap();
        let extended: bool = redis::cmd("PEXPIREAT")
            .arg("fixture:other")
            .arg(deadline + 30_000)
            .query(&mut connection)
            .unwrap();
        assert!(extended);
        assert_stale_plan(&plan, &mut connection);
    }
    println!(
        "G04_SAVED_EVENTS {}",
        json!({
            "case":"projection_refuses_unrepresentable_or_changed_authority",
            "controls":["ambiguous_legacy_key","legacy_cursor_ahead","missing_consumer_authority",
                        "legacy_numeric_precision","authority_changed_after_plan","legacy_horizon_ahead",
                        "inventory_changed_without_changing_count","consumer_expired_after_plan",
                        "orphan_legacy_acknowledgement","other_key_bytes_changed","other_key_deadline_changed"],
            "legacy_publications":0,"provider_calls":0
        })
    );
}

fn original_event_peer(server: &Store<'_>, tenant: &str, action: &str, cursor: &str) -> Value {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let peer = std::env::var_os("G04_ORIGINAL_EVENT_PEER").expect("pinned original peer path");
    let expected =
        std::env::var("G04_ORIGINAL_EVENT_PEER_SHA256").expect("pinned original peer SHA");
    assert_eq!(sha256(&std::fs::read(&peer).unwrap()), expected);
    let output = std::process::Command::new(
        std::env::var_os("G04_ORIGINAL_PYTHON").expect("pinned original Python path"),
    )
    .args(["-I", "-B"])
    .arg(peer)
    .arg(root.canonicalize().unwrap())
    .arg(server.socket())
    .args([tenant, CONSUMER, action, cursor])
    .output()
    .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    ssx_json::from_slice(&output.stdout).unwrap()
}

#[tokio::test]
#[ignore = "run the original event peer against pinned private Valkey"]
async fn saved_event_original_handover() {
    let binary = Binary::pinned();
    let mut source = Store::start(&binary, None);
    let [first, second, third] = native_events(&source).await;
    assert_eq!(
        original_event_peer(&source, TENANT, "ack", first.as_str()),
        json!({"acknowledged":first.as_str()})
    );
    assert_eq!(
        saved(&source)
            .acknowledge_event(&consumer(CONSUMER), &second, limits())
            .await
            .unwrap()
            .status,
        AckStatus::Advanced
    );
    let before = inventory(&source);
    let before_original = original_event_peer(&source, TENANT, "read", "");
    assert_eq!(before_original["acknowledged_cursor"], first.as_str());
    assert_eq!(before_original["events"].as_array().unwrap().len(), 2);
    assert_eq!(before_original["events"][0][0], second.as_str());
    assert_eq!(before_original["events"][1][0], third.as_str());
    assert_eq!(before_original["gap"]["detected"], false);
    assert_eq!(inventory(&source), before);
    let checkpoint = source.checkpoint();
    let source_generation = source.run_id();
    source.stop();
    source.launch();
    let restarted_generation = source.run_id();
    assert_ne!(source_generation, restarted_generation);
    assert_eq!(inventory(&source), before);
    assert_eq!(
        original_event_peer(&source, TENANT, "read", ""),
        before_original
    );
    native_read(&source, &second, &third).await;
    source.stop();

    let mut rollback = Store::start(&binary, Some(&checkpoint));
    let rollback_generation = rollback.run_id();
    assert_ne!(rollback_generation, restarted_generation);
    assert_eq!(inventory(&rollback), before);
    let writes = Plan::capture(&mut rollback.connection())
        .unwrap()
        .apply(&mut rollback.connection())
        .unwrap();
    assert_eq!(writes, 1);
    let projected = inventory(&rollback);
    assert!(before.unchanged_except(&projected, &BTreeSet::from([LEGACY_KEY.to_owned()])));
    assert_eq!(projected.expiry(LEGACY_KEY), before.expiry(&key(CONSUMER)));
    let resumed = original_event_peer(&rollback, TENANT, "read", "");
    assert_eq!(resumed["acknowledged_cursor"], second.as_str());
    assert_eq!(
        resumed["events"],
        json!([before_original["events"][1].clone()])
    );
    let batch = saved(&rollback)
        .read_events(&consumer(CONSUMER), None, 10, limits())
        .await
        .unwrap();
    let [(cursor, event)] = batch.events.as_slice() else {
        panic!("expected one resumed native event");
    };
    assert_eq!(cursor, &third);
    assert_eq!(event.payload()["_policy_engines"], json!(["brave"]));
    let public = event.public(cursor, false);
    let redacted = event.public(cursor, true);
    assert_eq!(resumed["public"], json!([public]));
    assert_eq!(resumed["redacted"], json!([redacted]));
    assert!(redacted.get("_policy_engines").is_none());
    assert_eq!(redacted["policy_state"], "redacted");
    assert_eq!(redacted["coverage_state"], "redacted");
    assert_eq!(redacted["reason_code"], "policy_redacted");
    assert!(redacted["summary"].is_null());

    let rollback_checkpoint = rollback.checkpoint();
    rollback.stop();
    rollback.launch();
    let projected_generation = rollback.run_id();
    assert_ne!(projected_generation, rollback_generation);
    assert_eq!(inventory(&rollback), projected);
    assert_eq!(original_event_peer(&rollback, TENANT, "read", ""), resumed);
    assert_eq!(
        Plan::capture(&mut rollback.connection())
            .unwrap()
            .apply(&mut rollback.connection())
            .unwrap(),
        0
    );

    let horizon_before = consumer_horizon(&rollback);
    assert_eq!(
        original_event_peer(&rollback, TENANT, "ack", first.as_str()),
        json!({"acknowledged":second.as_str()})
    );
    let after_stale_ack = inventory(&rollback);
    assert!(projected.unchanged_except(
        &after_stale_ack,
        &BTreeSet::from([LEGACY_KEY.to_owned(), CONSUMERS.to_owned()])
    ));
    let refreshed_deadline = after_stale_ack.expiry(LEGACY_KEY);
    let horizon_after = consumer_horizon(&rollback);
    assert!(refreshed_deadline > projected.expiry(LEGACY_KEY));
    assert!(horizon_after > horizon_before);
    assert!(after_stale_ack.expiry(CONSUMERS) > projected.expiry(CONSUMERS));
    assert_eq!(
        after_stale_ack.expiry(&key(CONSUMER)),
        projected.expiry(&key(CONSUMER))
    );
    native_read(&rollback, &second, &third).await;

    // Trim the oldest entry to reproduce the observable boundary of retention.
    let removed: u64 = redis::cmd("XTRIM")
        .arg(STREAM)
        .arg("MINID")
        .arg(second.as_str())
        .query(&mut rollback.connection())
        .unwrap();
    assert_eq!(removed, 1);
    let trimmed = inventory(&rollback);
    let gap = original_event_peer(&rollback, TENANT, "read", first.as_str());
    let native_gap = saved(&rollback)
        .read_events(&consumer(CONSUMER), Some(&first), 10, limits())
        .await
        .unwrap();
    let native_metadata = native_gap.metadata();
    for field in [
        "requested_cursor",
        "acknowledged_cursor",
        "next_cursor",
        "gap",
    ] {
        assert_eq!(
            native_metadata[field], gap[field],
            "native gap metadata {field}"
        );
    }
    let native_gap_events: Vec<_> = native_gap
        .events
        .iter()
        .map(|(cursor, event)| json!([cursor.as_str(), event.payload()]))
        .collect();
    assert_eq!(json!(native_gap_events), gap["events"]);
    assert_eq!(
        gap["gap"],
        json!({"detected":true,"reason":"retention_expired","first_available_cursor":second.as_str()})
    );
    assert_eq!(gap["acknowledged_cursor"], second.as_str());
    assert_eq!(gap["events"], before_original["events"]);
    assert_eq!(
        original_event_peer(&rollback, TENANT, "ack", first.as_str()),
        json!({"refused":"event cursor expired from the tenant stream"})
    );
    assert!(matches!(
        saved(&rollback)
            .acknowledge_event(&consumer(CONSUMER), &first, limits())
            .await,
        Err(EventError::CursorExpired)
    ));
    let foreign_tenant = "g04-foreign";
    let foreign_store = SavedStore::new(rollback.native(), TenantId::new(foreign_tenant).unwrap());
    let foreign = original_event_peer(&rollback, foreign_tenant, "read", "");
    let native_foreign = foreign_store
        .read_events(&consumer(CONSUMER), None, 10, limits())
        .await
        .unwrap();
    assert_eq!(foreign["acknowledged_cursor"], "0-0");
    assert_eq!(native_foreign.acknowledged, Cursor::zero());
    assert_eq!(foreign["events"], json!([]));
    assert!(native_foreign.events.is_empty());
    assert_eq!(
        original_event_peer(&rollback, foreign_tenant, "ack", third.as_str()),
        json!({"refused":"event stream is unavailable or expired"})
    );
    assert!(matches!(
        foreign_store
            .acknowledge_event(&consumer(CONSUMER), &third, limits())
            .await,
        Err(EventError::CursorExpired)
    ));
    assert_eq!(inventory(&rollback), trimmed);

    println!(
        "G04_ORIGINAL_EVENT_HANDOVER {}",
        json!({
            "schema":"g04-original-event-handover/1",
            "tenant":TENANT,"consumer":CONSUMER,
            "generations":[source_generation,restarted_generation,rollback_generation,projected_generation],
            "checkpoint_sha256":sha256(&checkpoint),
            "rollback_checkpoint_sha256":sha256(&rollback_checkpoint),
            "cursor":[first.as_str(),second.as_str(),third.as_str()],
            "ack_deadline_ms":projected.expiry(LEGACY_KEY),
            "refreshed_ack_deadline_ms":refreshed_deadline,
            "consumer_horizon_before":horizon_before,
            "consumer_horizon_after":horizon_after,
            "original_native_replay":true,"original_native_redaction":true,
            "original_native_gap":true,"lagging_ack_monotonic":true,
            "expired_ack_refused":true,"foreign_tenant_empty":true,"foreign_ack_refused":true,
            "projection_writes":writes,"projection_retry_writes":0,
            "external_provider_calls":0,"production_promotion":false
        })
    );
}
