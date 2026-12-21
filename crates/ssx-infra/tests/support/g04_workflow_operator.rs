//! Real exclusive disposable generations using the normal saved/staged stores.
#[path = "g04_saved_tombstone.rs"]
mod tombstone;
use super::{
    Binary, LATEST, ROLLBACK, SOURCE_CAPSULE, Store, Workspace, hash, interrupt_after_publish,
};
use crate::{LeaseToken, TenantId, WallClockTimestamp};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ssx_application::{
    policy::{PolicyService, SearchPolicy},
    saved::{SavedLimits, SavedPolicy, compare_observations, observe, prepare_create},
    scope::{CatalogSnapshot, EngineCapability, ScopeResolver},
    staged::{Input, Limits, Plan},
};
use ssx_domain::{
    ArtifactKind, ArtifactRef, SavedSearchId, ScopeDecision, SearchResponse, StagedSearchId,
    canonical::{JsonProfile, canonical_json, composite_artifact_id},
    staged::Record,
};
use ssx_infra::{
    saved_events::codec::{ConsumerId, Cursor, Event, event_id},
    valkey::{
        keys,
        saved::{
            SavedStore,
            events::{EventLimits, Publication, acknowledgement_key},
        },
        scripts::Script,
        staged::{OwnedStage, RecordRead, StagedStore},
    },
};
use ssx_json::{Value, json};
use std::{collections::BTreeMap, time::Instant};

const TENANT: &str = "g04-workflow";
const SAVED: &str = "g04-source";
const NATIVE_SAVED: &str = "g04-native-publication";
const STAGED: &str = "staged-g04-workflow";
const IDEM: &str = "g04-workflow-admission";
const CONSUMER: &str = "g04-rollback-reader";
const FORWARD: &str = "forward.capsule";
// Both fractions are inside an earlier whole second, farther apart than
// cjson rounds at current epoch magnitudes, and independent of socket latency.
const FRACTION_UP: f64 = 0.123_456_7;
const FRACTION_DOWN: f64 = 0.123_443_3;

pub(super) fn tenant() -> TenantId {
    TenantId::new(TENANT).unwrap()
}

pub(super) fn search_policy() -> PolicyService {
    PolicyService {
        policy: SearchPolicy::default(),
        resolver: ScopeResolver::default(),
        catalog: CatalogSnapshot::new(vec![EngineCapability {
            name: "wikipedia".into(),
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
        }])
        .unwrap(),
    }
}

pub(super) async fn publish(
    store: &SavedStore,
    policy: &SavedPolicy<'_>,
    name: &str,
) -> (Value, Cursor) {
    let start = store.now().await.unwrap().floor() - 2.0 + FRACTION_UP;
    let prepared = prepare_create(
        policy,
        TENANT,
        name,
        &json!({"query":"deterministic private observation","engines":["wikipedia"],
            "interval_seconds":3600,"start_immediately":true,"expires_in_seconds":14400,
            "retention_seconds":7200}),
        start,
    )
    .unwrap();
    assert!(store.create(&prepared).await.unwrap());
    let id = SavedSearchId::new(name).unwrap();
    let claim = store.claim_fresh(&id).await.unwrap().unwrap();
    let now = store.now().await.unwrap();
    let definition = claim.definition();
    let slot = definition.slot(now).unwrap();
    let observed = observe(
        definition,
        &SearchResponse {
            scope: ScopeDecision {
                selected_engines: definition.engines.clone(),
                ..Default::default()
            },
            engine_outcomes: vec![ssx_domain::EngineOutcome {
                engine: "wikipedia".into(),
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
        observed,
        &slot.run_id,
        slot.scheduled_at.get(),
        now,
        now,
        slot.missed_slots,
    )
    .unwrap();
    report["slot"] = json!(slot.slot);
    let event = Event::report(definition, &report, &event_id().unwrap()).unwrap();
    let publication = || Publication {
        event: &event,
        limits: EventLimits::default(),
    };
    let first = store
        .commit_event(
            &claim,
            &report,
            baseline.as_ref(),
            slot.following_due.get(),
            &definition.policy_fingerprint,
            publication(),
        )
        .await
        .unwrap();
    assert!(first.committed);
    let replay = store
        .commit_event(
            &claim,
            &report,
            baseline.as_ref(),
            slot.following_due.get(),
            &definition.policy_fingerprint,
            publication(),
        )
        .await
        .unwrap();
    assert!(!replay.committed && replay.cursor.is_none());
    (report, first.cursor.unwrap())
}

pub(super) fn staged_record(
    report: &Value,
    policy: &PolicyService,
    epoch: f64,
    id: &str,
) -> Record {
    let search_id = report["search_id"].as_str().unwrap();
    let query = report["observation"]["window"]["query"].as_str().unwrap();
    let stage = Plan::build(
        policy,
        &Limits {
            granted: true,
            ..Limits::default()
        },
        &Input {
            query: query.to_owned(),
            objectives: json!({"deadline_ms":30000,"max_engine_calls":1}),
            initial_scope: json!({"engines":["wikipedia"]}),
            fallback_scope: None,
            allow_scope_expansion: false,
            filters: None,
        },
    )
    .unwrap();
    let id = StagedSearchId::new(id).unwrap();
    let source = ArtifactRef::new(
        ArtifactKind::SavedReport,
        composite_artifact_id(&[search_id, report["run_id"].as_str().unwrap()]).unwrap(),
    )
    .unwrap()
    .to_value();
    let mut raw = stage.record(&tenant(), &id, epoch).unwrap().value().clone();
    raw["composition"] = json!({"source":{"artifact":source,"status":"live","result_ids":[],"query":query,
        "details":{"search_id":search_id,"run_id":report["run_id"],
        "revision":report["revision"],"report_status":report["status"]}}});
    raw["lineage"] = json!([{"from": ArtifactRef::new(ArtifactKind::StagedSearch, id.as_str()).unwrap().to_value(),
        "relation":"derived_from","to":source}]);
    Record::from_value(raw).unwrap()
}

fn set(store: &Store<'_>, key: &str, bytes: &[u8]) {
    let _: String = redis::cmd("SET")
        .arg(key)
        .arg(bytes)
        .query(&mut store.connection())
        .unwrap();
}

pub(super) fn legacy_stage(store: &Store<'_>, record: &Record, time: f64, idem: &str) -> String {
    let owner = tenant();
    let id = record.id();
    let key = keys::staged("record", &owner, Some(id.as_str())).unwrap();
    let idem = keys::staged("idem", &owner, Some(idem)).unwrap();
    let index = keys::staged("index", &owner, None).unwrap();
    let marker = keys::staged("tenant", &owner, None).unwrap();
    let prefix = keys::staged("record", &owner, None).unwrap();
    let payload = canonical_json(record.value(), JsonProfile::AsciiCompact).unwrap();
    let (status, body): (String, Vec<u8>) = redis::cmd("EVAL")
        .arg(Script::StagedAdmit.source())
        .arg(5)
        .arg(&[
            key.as_str(),
            idem.as_str(),
            index.as_str(),
            keys::STAGED_READY,
            marker.as_str(),
        ])
        .arg(record.value()["plan_digest"].as_str().unwrap())
        .arg(time)
        .arg(32)
        .arg(3900)
        .arg(payload.as_slice())
        .arg(record.expires_at())
        .arg(format!("{prefix}:*"))
        .arg(id.as_str())
        .query(&mut store.connection())
        .unwrap();
    assert_eq!(status, "created");
    assert_eq!(Record::decode(&body).unwrap(), *record);
    key
}

pub(super) fn legacy_ack(store: &Store<'_>, cursor: &Cursor, legacy: &str, stream: &str) {
    let consumers = keys::saved("event-consumers", &tenant(), None).unwrap();
    let wall = super::persistent::server_ms(&mut store.connection());
    let when = wall as f64 / 1000.0;
    let limits = 604_800;
    let status: i64 = redis::cmd("EVAL")
        .arg(include_str!(
            "../../../../docs/rust-rewrite/g04/saved-legacy-ack.lua"
        ))
        .arg(3)
        .arg(&[legacy, &consumers, stream])
        .arg(when)
        .arg(cursor.as_str())
        .arg(limits + 300)
        .arg(when + f64::from(limits + 300))
        .arg(CONSUMER)
        .arg(100)
        .arg(format!("{}-0", wall - i64::from(limits) * 1000))
        .query(&mut store.connection())
        .unwrap();
    assert_eq!(status, 1);
}

pub(super) fn payload_and_deadline(store: &Store<'_>, key: &str) -> (Vec<u8>, i64) {
    redis::cmd("EVAL_RO")
        .arg("return {redis.call('GET', KEYS[1]), redis.call('PEXPIRETIME', KEYS[1])}")
        .arg(1)
        .arg(key)
        .query(&mut store.connection())
        .unwrap()
}

pub(super) fn completed_stage(owned: &OwnedStage) -> Record {
    let mut complete = owned.record().value().clone();
    complete["state"] = json!("completed");
    complete["owner_token"] = Value::Null;
    complete["stop_reason"] = Value::Null;
    let stage = &mut complete["stages"].as_array_mut().unwrap()[0];
    stage["state"] = json!("done");
    let attempt = stage["attempts"]
        .as_array_mut()
        .unwrap()
        .last_mut()
        .unwrap();
    attempt["state"] = json!("done");
    attempt["finished_at"] = attempt["started_at"].clone();
    attempt["observed_engine_calls"] = json!(0);
    Record::from_value(complete).unwrap()
}

fn score(store: &Store<'_>, index: &str, member: &str) -> String {
    redis::cmd("ZSCORE")
        .arg(index)
        .arg(member)
        .query(&mut store.connection())
        .unwrap()
}

fn set_score(store: &Store<'_>, index: &str, member: &str, value: &str) {
    let _: i64 = redis::cmd("ZADD")
        .arg(index)
        .arg(value)
        .arg(member)
        .query(&mut store.connection())
        .unwrap();
}

fn cjson_score(store: &Store<'_>, score: &str) -> f64 {
    let value: String = redis::cmd("EVAL_RO")
        .arg("return cjson.encode(tonumber(ARGV[1]))")
        .arg(0)
        .arg(score)
        .query(&mut store.connection())
        .unwrap();
    value.parse().unwrap()
}

fn refused_score(
    workspace: &Workspace,
    store: &Store<'_>,
    index: &str,
    member: &str,
    replacement: f64,
    checkpoint: &str,
    reason: &str,
) {
    let original = score(store, index, member);
    set_score(store, index, member, &replacement.to_string());
    workspace.write(checkpoint, &store.checkpoint());
    workspace.refused(
        "workflows:export",
        checkpoint,
        &["forbidden.capsule"],
        reason,
    );
    assert!(!workspace.0.join("forbidden.capsule").exists());
    set_score(store, index, member, &original);
    assert_eq!(score(store, index, member), original);
}

#[tokio::test]
#[ignore = "run the explicit G04 private workflows operator checkpoint gate"]
async fn workflow_checkpoint_operator_keeps_latest_writes() {
    let binary = Binary::pinned();
    let workspace = Workspace::new();
    let policy = search_policy();
    let auth = BTreeMap::from([("wikipedia".into(), false)]);
    let limits = SavedLimits::default();
    let saved_policy = SavedPolicy {
        search: &policy,
        saved_granted: true,
        auth_configured: &auth,
        limits: &limits,
    };
    let consumer = ConsumerId::new(CONSUMER).unwrap();
    let stream = keys::saved("events", &tenant(), None).unwrap();
    let old_ack = keys::saved("event-ack", &tenant(), Some(CONSUMER)).unwrap();
    let new_ack = acknowledgement_key(&tenant(), &consumer);
    let mut old = Store::start(&binary, None);
    let old_generation = old.run_id();
    let mut stale = old.connection();
    let (report, first) = publish(
        &SavedStore::new(old.native(), tenant()),
        &saved_policy,
        SAVED,
    )
    .await;
    let definition_key = keys::saved("definition", &tenant(), Some(SAVED)).unwrap();
    let definitions = keys::saved("definitions", &tenant(), None).unwrap();
    let recent = keys::saved("recent", &tenant(), None).unwrap();
    let durable: Value =
        ssx_json::from_slice(&payload_and_deadline(&old, &definition_key).0).unwrap();
    for (index, field) in [(&definitions, "expires_at"), (&recent, "created_at")] {
        let exact = score(&old, index, SAVED);
        let rounded = durable[field].as_f64().unwrap();
        assert!(exact.parse::<f64>().unwrap() < rounded);
        assert_eq!(cjson_score(&old, &exact), rounded);
        assert_eq!(
            cjson_score(&old, &exact.parse::<f64>().unwrap().next_up().to_string()),
            rounded
        );
    }

    let epoch =
        (super::persistent::server_ms(&mut old.connection()) / 1000 - 2) as f64 + FRACTION_UP;
    let record = staged_record(&report, &policy, epoch, STAGED);
    let staged_key = legacy_stage(&old, &record, epoch, IDEM);
    legacy_ack(&old, &first, &old_ack, &stream);
    let initial_deadline = payload_and_deadline(&old, &old_ack).1;
    assert!(initial_deadline > 0);
    let start = Instant::now();
    workspace.write("legacy.rdb", &old.checkpoint());
    let legacy_checkpoint_us = elapsed_us(start);
    old.stop();
    let stale_result: redis::RedisResult<String> =
        redis::cmd("SET").arg(&old_ack).arg("0-0").query(&mut stale);
    assert!(stale_result.is_err());

    let before = workspace.run("workflows:inspect", "legacy.rdb", &[]);
    assert_eq!(
        before["observations"]["workflows"]["saved_to_staged_links"],
        1
    );
    assert_eq!(before["observations"]["workflows"]["saved_reports"], 1);
    workspace.refused("inspect", "legacy.rdb", &[], "unsupported_state_family");
    workspace.run("workflows:export", "legacy.rdb", &["legacy.capsule"]);
    workspace.run("workflows:validate", "legacy.capsule", &[]);
    workspace.refused("validate", "legacy.capsule", &[], "invalid_capsule");
    let start = Instant::now();
    let forward = workspace.run("workflows:migrate", "legacy.capsule", &["forward", FORWARD]);
    assert_eq!(forward["acknowledgement_aliases_projected"], 1);
    workspace.run(
        "workflows:reconcile",
        "legacy.capsule",
        &[FORWARD, &workspace.sha(FORWARD)],
    );
    let mut native = workspace.reopen(&binary, FORWARD);
    assert_ne!(native.run_id(), old_generation);
    assert_ne!(native.socket(), old.socket());
    let forward_us = elapsed_us(start);
    assert_eq!(
        payload_and_deadline(&native, &new_ack),
        (first.as_str().as_bytes().to_vec(), initial_deadline)
    );

    let read_time = WallClockTimestamp::new(epoch).unwrap();
    let stage_peer = native.native();
    let staged = StagedStore::new(&stage_peer);
    let RecordRead::Found(replayed) = staged
        .find_by_idempotency(&tenant(), IDEM, read_time)
        .await
        .unwrap()
    else {
        panic!("legacy operation must remain readable through the native admission index");
    };
    assert_eq!(replayed, record);
    let id = StagedSearchId::new(STAGED).unwrap();
    let owned = staged
        .claim(
            &tenant(),
            &id,
            LeaseToken::new("new-generation-owner").unwrap(),
            "g04-one-reserved-attempt",
            read_time,
        )
        .await
        .unwrap()
        .unwrap();
    workspace.write("undrained.rdb", &native.checkpoint());
    workspace.refused(
        "workflows:export",
        "undrained.rdb",
        &["undrained.capsule"],
        "undrained_workflow_authority",
    );
    assert!(!workspace.0.join("undrained.capsule").exists());
    let active_image = workspace.read("undrained.rdb");
    let mut altered: serde_json::Value = serde_json::from_slice(&workspace.read(FORWARD)).unwrap();
    altered["checkpoint_base64"] = serde_json::json!(STANDARD.encode(&active_image));
    altered["checkpoint_sha256"] = serde_json::json!(hash(&active_image));
    workspace.write("undrained.capsule", &serde_json::to_vec(&altered).unwrap());
    workspace.refused(
        "workflows:migrate",
        "undrained.capsule",
        &["rollback", "forbidden.capsule"],
        "undrained_workflow_authority",
    );
    assert!(!workspace.0.join("forbidden.capsule").exists());

    let complete = completed_stage(&owned);
    assert!(
        staged
            .save_owned(&owned, &complete, read_time)
            .await
            .unwrap()
    );
    assert!(
        !staged
            .save_owned(&owned, &complete, read_time)
            .await
            .unwrap()
    );

    let staged_index = keys::staged("index", &tenant(), None).unwrap();
    let staged_score = score(&native, &staged_index, STAGED);
    assert_eq!(staged_score.parse::<f64>().unwrap(), record.expires_at());
    assert!(complete.expires_at() > record.expires_at());
    assert_eq!(cjson_score(&native, &staged_score), complete.expires_at());

    let saved = SavedStore::new(native.native(), tenant());
    let (native_report, second) = publish(&saved, &saved_policy, NATIVE_SAVED).await;
    assert!(second > first);
    assert_eq!(
        saved
            .acknowledge_event(&consumer, &second, EventLimits::default())
            .await
            .unwrap()
            .cursor,
        second
    );
    assert_eq!(
        payload_and_deadline(&native, &old_ack).0,
        first.as_str().as_bytes()
    );
    let qualified_wall_seconds = saved.now().await.unwrap();
    let native_deadline = payload_and_deadline(&native, &new_ack).1;
    let native_stage_image = payload_and_deadline(&native, &staged_key);
    let run = native_report["run_id"].as_str().unwrap();
    let report_key =
        keys::saved("report", &tenant(), Some(&format!("{NATIVE_SAVED}:{run}"))).unwrap();
    let native_report_image = payload_and_deadline(&native, &report_key);

    let start = Instant::now();
    workspace.write(LATEST, &native.checkpoint());
    let native_checkpoint_us = elapsed_us(start);
    let native_generation = native.run_id();
    native.stop();
    workspace.run("workflows:export", LATEST, &[SOURCE_CAPSULE]);
    workspace.refused(
        "workflows:reconcile",
        SOURCE_CAPSULE,
        &[FORWARD, &workspace.sha(FORWARD)],
        "checkpoint_lineage_mismatch",
    );
    let start = Instant::now();
    interrupt_after_publish(&workspace, "workflows:migrate");
    let retry = workspace.run("workflows:migrate", SOURCE_CAPSULE, &["rollback", ROLLBACK]);
    assert_eq!(retry["status"], "already_reconciled");
    assert_eq!(retry["acknowledgement_aliases_projected"], 1);
    workspace.run(
        "workflows:reconcile",
        SOURCE_CAPSULE,
        &[ROLLBACK, &workspace.sha(ROLLBACK)],
    );
    let mut reverse = workspace.reopen(&binary, ROLLBACK);
    let rollback_us = elapsed_us(start);
    assert_ne!(reverse.run_id(), native_generation);
    assert_ne!(reverse.socket(), native.socket());
    assert_eq!(
        payload_and_deadline(&reverse, &staged_key),
        native_stage_image
    );
    assert_eq!(
        payload_and_deadline(&reverse, &report_key),
        native_report_image
    );
    assert_eq!(
        payload_and_deadline(&reverse, &old_ack),
        (second.as_str().as_bytes().to_vec(), native_deadline)
    );
    let reverse_checkpoint = reverse.checkpoint();
    let reverse_generation = reverse.run_id();
    let start = Instant::now();
    reverse.stop();
    reverse.launch();
    assert_ne!(reverse.run_id(), reverse_generation);
    assert_eq!(
        payload_and_deadline(&reverse, &staged_key),
        native_stage_image
    );
    assert_eq!(
        payload_and_deadline(&reverse, &report_key),
        native_report_image
    );
    let restart_us = elapsed_us(start);

    let due_index = keys::saved("due", &tenant(), None).unwrap();
    let report_index = keys::saved("reports", &tenant(), Some(NATIVE_SAVED)).unwrap();
    for (index, member, checkpoint, reason) in [
        (
            &due_index,
            NATIVE_SAVED,
            "adjacent-due.rdb",
            "saved_index_score_mismatch",
        ),
        (
            &report_index,
            run,
            "adjacent-report.rdb",
            "saved_report_binding_mismatch",
        ),
    ] {
        let exact = score(&reverse, index, member).parse::<f64>().unwrap();
        refused_score(
            &workspace,
            &reverse,
            index,
            member,
            exact.next_up(),
            checkpoint,
            reason,
        );
    }
    for (index, member, checkpoint, reason) in [
        (
            &definitions,
            SAVED,
            "bad-definition-score.rdb",
            "saved_index_score_mismatch",
        ),
        (
            &staged_index,
            STAGED,
            "bad-staged-score.rdb",
            "staged_index_score_mismatch",
        ),
    ] {
        let exact = score(&reverse, index, member);
        let outside = exact.parse::<f64>().unwrap() + 0.001;
        assert_ne!(
            cjson_score(&reverse, &outside.to_string()),
            cjson_score(&reverse, &exact)
        );
        refused_score(
            &workspace, &reverse, index, member, outside, checkpoint, reason,
        );
    }

    let tombstone = keys::saved("deleted", &tenant(), Some("g04-retired")).unwrap();
    set(&reverse, &tombstone, b"1");
    workspace.write("tombstone.rdb", &reverse.checkpoint());
    workspace.run("workflows:export", "tombstone.rdb", &["tombstone.capsule"]);
    workspace.refused(
        "workflows:migrate",
        "tombstone.capsule",
        &["rollback", "forbidden.capsule"],
        "legacy_writer_hold_saved_tombstone",
    );
    assert!(!workspace.0.join("forbidden.capsule").exists());
    let _: i64 = redis::cmd("DEL")
        .arg(&tombstone)
        .query(&mut reverse.connection())
        .unwrap();

    let mut mismatch = complete.value().clone();
    mismatch["composition"]["source"]["details"]["revision"] = json!(900);
    let mut missing = complete.value().clone();
    let wrong = ArtifactRef::new(
        ArtifactKind::SavedReport,
        composite_artifact_id(&[SAVED, "absent-run"]).unwrap(),
    )
    .unwrap()
    .to_value();
    missing["composition"]["source"]["artifact"] = wrong.clone();
    missing["composition"]["source"]["details"]["run_id"] = json!("absent-run");
    missing["lineage"].as_array_mut().unwrap()[0]["to"] = wrong;
    let mut malformed = complete.value().clone();
    malformed["lineage"].as_array_mut().unwrap()[0]["relation"] = json!("observed");
    assert_eq!(
        payload_and_deadline(&reverse, &staged_key),
        native_stage_image
    );
    for (name, body, reason) in [
        (
            "wrong-report.rdb",
            mismatch,
            "linked_saved_report_identity_mismatch",
        ),
        ("missing-report.rdb", missing, "linked_saved_report_missing"),
        (
            "invalid-lineage.rdb",
            malformed,
            "workflow_lineage_mismatch",
        ),
    ] {
        let changed = ssx_json::to_vec(&body).unwrap();
        let _: String = redis::cmd("SET")
            .arg(&staged_key)
            .arg(&changed)
            .arg("PXAT")
            .arg(native_stage_image.1)
            .query(&mut reverse.connection())
            .unwrap();
        workspace.write(name, &reverse.checkpoint());
        workspace.refused("workflows:export", name, &["forbidden.capsule"], reason);
        assert!(!workspace.0.join("forbidden.capsule").exists());
    }
    let source_run = report["run_id"].as_str().unwrap();
    let source_report_key =
        keys::saved("report", &tenant(), Some(&format!("{SAVED}:{source_run}"))).unwrap();
    let source_deadline = payload_and_deadline(&reverse, &source_report_key).1;
    for (name, field, store_field, reason) in [
        (
            "null-status.rdb",
            "status",
            "report_status",
            "linked_saved_report_identity_mismatch",
        ),
        (
            "missing-query.rdb",
            "query",
            "query",
            "linked_saved_report_identity_mismatch",
        ),
        (
            "null-revision.rdb",
            "revision",
            "revision",
            "saved_report_identity_mismatch",
        ),
    ] {
        let mut report = report.clone();
        let mut operation = complete.value().clone();
        if field == "query" {
            report["observation"]["window"]
                .as_object_mut()
                .unwrap()
                .shift_remove(field);
            operation["composition"]["source"]
                .as_object_mut()
                .unwrap()
                .shift_remove(store_field);
        } else {
            report[field] = Value::Null;
            operation["composition"]["source"]["details"][store_field] = Value::Null;
        }
        for (key, bytes, expires) in [
            (
                &source_report_key,
                ssx_json::to_vec(&report).unwrap(),
                source_deadline,
            ),
            (
                &staged_key,
                ssx_json::to_vec(&operation).unwrap(),
                native_stage_image.1,
            ),
        ] {
            let _: String = redis::cmd("SET")
                .arg(key)
                .arg(bytes)
                .arg("PXAT")
                .arg(expires)
                .query(&mut reverse.connection())
                .unwrap();
        }
        workspace.write(name, &reverse.checkpoint());
        workspace.refused("workflows:export", name, &["forbidden.capsule"], reason);
        assert!(!workspace.0.join("forbidden.capsule").exists());
    }
    assert_eq!(workspace.sha(ROLLBACK), retry["sha256"].as_str().unwrap());
    reverse.stop();

    // Repeat with a down-rounding admission. Preserve a producer-observed
    // one-second physical deadline difference without relying on scheduler time.
    let mut down = workspace.reopen(&binary, ROLLBACK);
    let down_epoch =
        (super::persistent::server_ms(&mut down.connection()) / 1000 - 2) as f64 + FRACTION_DOWN;
    let down_id = "staged-g04-down";
    let down_idem = "g04-down-admission";
    let down_stage = staged_record(&report, &policy, down_epoch, down_id);
    let down_key = legacy_stage(&down, &down_stage, down_epoch, down_idem);
    let down_peer = down.native();
    let down_staged = StagedStore::new(&down_peer);
    let down_time = WallClockTimestamp::new(down_epoch).unwrap();
    let owned = down_staged
        .claim(
            &tenant(),
            &StagedSearchId::new(down_id).unwrap(),
            LeaseToken::new("g04-down-owner").unwrap(),
            "g04-down-attempt",
            down_time,
        )
        .await
        .unwrap()
        .unwrap();
    let completed = completed_stage(&owned);
    assert!(completed.expires_at() < down_stage.expires_at());
    assert_eq!(
        cjson_score(&down, &score(&down, &staged_index, down_id)),
        completed.expires_at()
    );
    assert!(
        down_staged
            .save_owned(&owned, &completed, down_time)
            .await
            .unwrap()
    );
    let target_deadline = payload_and_deadline(&down, &down_key).1;
    let down_alias = keys::staged("idem", &tenant(), Some(down_idem)).unwrap();
    let changed: i64 = redis::cmd("PEXPIREAT")
        .arg(&down_alias)
        .arg(target_deadline + 1000)
        .query(&mut down.connection())
        .unwrap();
    assert_eq!(changed, 1);
    workspace.write("alias-outlives-target.rdb", &down.checkpoint());
    workspace.refused(
        "workflows:export",
        "alias-outlives-target.rdb",
        &["forbidden.capsule"],
        "staged_alias_outlives_target",
    );
    assert!(!workspace.0.join("forbidden.capsule").exists());
    down.stop();

    println!(
        "G04_WORKFLOW_OPERATOR {}",
        serde_json::json!({
            "schema":"g04-workflow-operator/1","scope":"private-saved-staged-workflows",
            "operator_sha256":hash(&std::fs::read(env!("CARGO_BIN_EXE_ssx-state-migrate")).unwrap()),
            "controls":["exclusive_generation_reap","stale_disconnected_writer_denied",
                "saved_report_to_staged_links","duplicate_saved_publish_denied","duplicate_staged_save_denied",
                "active_staged_owner_refused","rollback_with_active_owner_refused","discard_older_checkpoint_refused",
                "lost_response_retry","preserved_absolute_deadlines",
                "persistent_tombstone_holds_legacy_writer","wrong_saved_report_revision_refused",
            "missing_saved_report_refused","malformed_lineage_refused","null_source_status_refused",
            "missing_source_query_refused","null_source_revision_refused",
                "saved_fractional_producer_projection","staged_fractional_producer_projection",
                "irreversible_adjacent_claim_precision","strict_adjacent_due_refused",
                "strict_adjacent_report_refused","wrong_saved_projection_refused",
                "wrong_staged_projection_refused","down_rounded_alias_outlives_target_refused"],
            "forward_acknowledgements":forward["acknowledgement_aliases_projected"],
            "rollback_acknowledgements":retry["acknowledgement_aliases_projected"],
            "latest_inventory_sha256":retry["observations"]["inventory_sha256"],
            "rollback_checkpoint_sha256":hash(&reverse_checkpoint),
            "legacy_checkpoint_us":legacy_checkpoint_us,"forward_restore_us":forward_us,
            "native_checkpoint_us":native_checkpoint_us,"rollback_restore_us":rollback_us,"restart_us":restart_us,
            "external_provider_calls":0,"production_promotion":false,"legacy_writer_started_on_rollback":false,
            "legacy_reader_input":{
                "checkpoint_hex":super::persistent::checkpoint_hex(&reverse_checkpoint),
                "tenant":TENANT,"saved_id":SAVED,"native_saved_id":NATIVE_SAVED,"run_id":run,
                "staged_id":STAGED,"staged_idempotency":IDEM,"consumer_id":CONSUMER,
                "acknowledged":second.as_str(),"ack_absolute_expiry_ms":native_deadline,
                "staged_absolute_expiry_ms":native_stage_image.1,"staged_payload_sha256":hash(&native_stage_image.0),
                "report_absolute_expiry_ms":native_report_image.1,"report_payload_sha256":hash(&native_report_image.0),
                "observed_wall_seconds":qualified_wall_seconds
            }
        })
    );
}

fn elapsed_us(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_micros()).unwrap().max(1)
}
