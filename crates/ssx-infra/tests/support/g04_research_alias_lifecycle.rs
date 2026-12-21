//! Paired storage transitions, with successful synthetic evidence and no execution.
use super::{
    AttemptId, Binary, Case, FORBIDDEN, JobId, JobRead, NATIVE, ORIGINAL, Ownership, ResearchJob,
    Store, Tokens, Workspace, authority, describe, hash, json, original, original_raw, server_time,
};
use serde_json::Value;
use ssx_application::snapshot::{SnapshotRepository, SnapshotWrite};
use ssx_domain::{
    QueryId, ScopeDecision, SearchResult, SearchSnapshot, SnapshotId, WallClockExpiry,
    WallClockTimestamp,
    research::{LeadId, ResearchQuery},
};
use ssx_infra::valkey::snapshot::ValkeySnapshots;
use std::num::NonZeroU64;

const CURSOR_ORIGINAL: &str = "snap-510024800001";
const CURSOR_NATIVE: &str = "snap-510024800002";
const QUERY_ORIGINAL: &str = "alias-prior-original";
const QUERY_NATIVE: &str = "alias-prior-native";

async fn read(server: &Store<'_>, case: Case) -> ResearchJob {
    let id = JobId::new(case.job).unwrap();
    let JobRead::Found(job) = case.store(server).load(&id).await else {
        panic!("expected retained lifecycle job");
    };
    *job
}

async fn snapshot(server: &Store<'_>, case: Case, cursor: &str, query: &str) {
    let time = server_time(&mut server.connection());
    let synthetic = SearchSnapshot::new(
        SnapshotId::new(cursor).unwrap(),
        "successful fixture evidence".into(),
        QueryId::new(query).unwrap(),
        vec![SearchResult {
            url: "https://fixture.invalid/success".into(),
            title: "synthetic successful prior result".into(),
            engine: "fixture".into(),
            ..Default::default()
        }],
        ScopeDecision {
            selected_engines: vec!["fixture".into()],
            ..Default::default()
        },
        case.tenant(),
        time,
        Some(WallClockExpiry::new(time.seconds() + 600.0).unwrap()),
    )
    .unwrap();
    assert_eq!(
        ValkeySnapshots::new(server.native())
            .create(&synthetic, NonZeroU64::new(900).unwrap())
            .await
            .unwrap(),
        SnapshotWrite::Stored
    );
}

async fn native_prepared(
    server: &Store<'_>,
    case: Case,
    now: WallClockTimestamp,
    change: impl FnOnce(&mut ResearchJob) -> Result<(), ssx_domain::DomainError>,
) -> ResearchJob {
    let store = case.store(server);
    let id = JobId::new(case.job).unwrap();
    let claimed = store
        .claim_prepared(
            &id,
            "lease-fixture-mutation",
            NonZeroU64::new(60).unwrap(),
            &mut Tokens("research-matrix-prepared-owner"),
            now,
            || AttemptId::new("fixture-unused-prepared-attempt").unwrap(),
            false,
            change,
        )
        .await
        .unwrap()
        .unwrap();
    let settled = store.clear_ownership(&id, &claimed.token).await.unwrap();
    assert_eq!(
        store.release(&id, &claimed.token).await.unwrap(),
        Ownership::Applied
    );
    settled
}

fn retained_history(before: &ResearchJob, after: &ResearchJob) {
    assert_eq!(after.budget_used, before.budget_used);
    assert_eq!(after.seen_lead_ids, before.seen_lead_ids);
    assert_eq!(after.queries[0].attempts, before.queries[0].attempts);
    assert_eq!(
        after.queries[1], before.queries[1],
        "successful query and cursor"
    );
    assert!(after.owner_id.is_none() && after.lease_token.is_none());
}

async fn native_retry_extend_expire(server: &Store<'_>, case: Case) -> ResearchJob {
    let now = server_time(&mut server.connection());
    let store = case.store(server);
    let id = JobId::new(case.job).unwrap();
    let live = store
        .claim_prepared(
            &id,
            "fixture-live-owner",
            NonZeroU64::new(60).unwrap(),
            &mut Tokens("research-matrix-live-owner"),
            now,
            || AttemptId::new("fixture-unused-live-attempt").unwrap(),
            false,
            |job| {
                job.state = "running".into();
                Ok(())
            },
        )
        .await
        .unwrap()
        .unwrap();
    assert!(live.job.queries[0].retryable());
    let owned_before = read(server, case).await;
    assert!(
        store
            .claim_prepared(
                &id,
                "fixture-contender",
                NonZeroU64::new(60).unwrap(),
                &mut Tokens("research-matrix-refused-owner"),
                now,
                || AttemptId::new("fixture-unused-contending-attempt").unwrap(),
                false,
                |_| panic!("a live-owner retry must not mutate"),
            )
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(read(server, case).await, owned_before);
    store.clear_ownership(&id, &live.token).await.unwrap();
    assert_eq!(
        store.release(&id, &live.token).await.unwrap(),
        Ownership::Applied
    );
    let retried = native_prepared(server, case, now, |job| {
        job.reset_retryable_queries();
        Ok(())
    })
    .await;
    assert_eq!(retried.state, "running");
    assert_eq!(retried.queries[0].state, "pending");
    let extended = native_prepared(server, case, now, |job| {
        assert!((job.queries.len() as u64) < job.budget_limits["queries"]);
        job.queries.push(ResearchQuery {
            index: job.queries.len() as u64,
            query: "fenced fixture follow-up".into(),
            intent: "general".into(),
            engines: vec!["fixture".into()],
            ..Default::default()
        });
        Ok(())
    })
    .await;
    assert_eq!(extended.queries[2].state, "pending");
    let deadline = WallClockTimestamp::new(extended.deadline.get()).unwrap();
    let expired = native_prepared(server, case, deadline, |_| {
        panic!("an expired job must not admit a follow-up")
    })
    .await;
    assert_eq!(expired.state, "expired");
    assert!(
        store
            .claim(
                &id,
                "fixture-terminal-retry",
                NonZeroU64::new(60).unwrap(),
                &mut Tokens("research-matrix-refused-terminal"),
                deadline,
                || AttemptId::new("fixture-unused-terminal-attempt").unwrap(),
            )
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(read(server, case).await, expired);
    let replayed = native_prepared(server, case, deadline, |_| {
        panic!("terminal retry must not reset an expired job")
    })
    .await;
    assert_eq!(replayed, expired);
    expired
}

fn prior_snapshots(server: &Store<'_>) -> [super::rollback::Retained; 2] {
    [(ORIGINAL[0], CURSOR_ORIGINAL), (NATIVE[0], CURSOR_NATIVE)].map(|(case, cursor)| {
        let key = ssx_infra::valkey::keys::snapshot(&case.tenant(), cursor);
        super::retained(&mut server.connection(), &key)
            .unwrap()
            .unwrap()
    })
}

pub(super) async fn rehearse(binary: &Binary, workspace: &Workspace, checkpoint: &[u8]) -> Value {
    let original_case = ORIGINAL[0];
    let native_case = NATIVE[0];
    let mut matrix = Store::start(binary, Some(checkpoint));
    snapshot(&matrix, original_case, CURSOR_ORIGINAL, QUERY_ORIGINAL).await;
    snapshot(&matrix, native_case, CURSOR_NATIVE, QUERY_NATIVE).await;
    let metadata = json!({"cursor":CURSOR_ORIGINAL,"query_id":QUERY_ORIGINAL}).to_string();
    assert_eq!(
        original_raw(&matrix, original_case, "seed-success", &metadata)["state"],
        "partial"
    );
    let now = server_time(&mut matrix.connection());
    native_prepared(&matrix, native_case, now, |job| {
        let index = job.queries.len();
        job.queries.push(ResearchQuery {
            index: index as u64,
            query: "successful fixture evidence".into(),
            intent: "general".into(),
            engines: vec!["fixture".into()],
            ..Default::default()
        });
        let attempt = AttemptId::new("fixture-successful-attempt")?;
        assert!(job.reserve_attempt(index, attempt.clone(), now)?);
        let query = &mut job.queries[index];
        query.state = "done".into();
        query.cursor = Some(CURSOR_NATIVE.into());
        query.query_id = Some(QUERY_NATIVE.into());
        query.result_count = 1;
        let lead = LeadId::new(format!(
            "lead-v1-{}",
            hash(b"https://fixture.invalid/success")
        ))?;
        job.finish_attempt(index, &attempt, Some(&[lead]), now)?;
        job.state = "partial".into();
        Ok(())
    })
    .await;
    let original_before = read(&matrix, original_case).await;
    let native_before = read(&matrix, native_case).await;
    for seed in [&original_before, &native_before] {
        assert_eq!(seed.state, "partial");
        assert_eq!(seed.queries[1].state, "done");
        assert_eq!(seed.budget_used["attempts"], 2);
        assert_eq!(seed.budget_used["results"], 1);
    }
    let seeded_checkpoint = matrix.checkpoint();
    let snapshot_images = prior_snapshots(&matrix);
    let original_steps = original(&matrix, original_case, "retry-extend-expire", None);
    assert_eq!(original_steps["retry_pending"], true);
    assert_eq!(original_steps["live_owner_retry_refused"], true);
    assert_eq!(original_steps["extension_pending"], true);
    assert_eq!(original_steps["terminal_replay_preserved"], true);
    let original_after = read(&matrix, original_case).await;
    let native_after = native_retry_extend_expire(&matrix, native_case).await;
    for (before, after) in [
        (&original_before, &original_after),
        (&native_before, &native_after),
    ] {
        retained_history(before, after);
        assert_eq!(after.state, "expired");
        assert_eq!(after.queries.len(), 3);
        assert_eq!(after.queries[0].state, "cancelled");
        assert_eq!(after.queries[2].state, "cancelled");
    }
    let latest = matrix.checkpoint();
    let before_rollback = authority(&matrix);
    let original_generation = matrix.run_id();
    matrix.stop();
    workspace.write("lifecycle-latest.rdb", &latest);
    workspace.run(
        "export",
        "lifecycle-latest.rdb",
        &["lifecycle-latest.capsule"],
    );
    workspace.run(
        "migrate",
        "lifecycle-latest.capsule",
        &["rollback", "lifecycle-reverse.capsule"],
    );
    let reconciled = workspace.sha("lifecycle-reverse.capsule");
    workspace.run(
        "reconcile",
        "lifecycle-latest.capsule",
        &["lifecycle-reverse.capsule", &reconciled],
    );
    let mut rolled = workspace.reopen(binary, "lifecycle-reverse.capsule");
    assert_ne!(rolled.run_id(), original_generation);
    assert_eq!(authority(&rolled), before_rollback);
    assert_eq!(prior_snapshots(&rolled), snapshot_images);
    for (case, prior) in [(original_case, original_after), (native_case, native_after)] {
        assert_eq!(read(&rolled, case).await, prior);
        let previous = describe(&prior);
        assert_eq!(
            original(&rolled, case, "read", None),
            json!({"by_id":previous,"by_alias":previous})
        );
    }
    rolled.stop();

    let mut cancellation = Vec::new();
    for (case, before, native) in [
        (original_case, &original_before, false),
        (native_case, &native_before, true),
    ] {
        let mut cancelled = Store::start(binary, Some(&seeded_checkpoint));
        let before_keys = authority(&cancelled);
        let job = JobId::new(case.job).unwrap();
        if native {
            let now = server_time(&mut cancelled.connection());
            native_prepared(&cancelled, case, now, |job| {
                job.reset_retryable_queries();
                Ok(())
            })
            .await;
            let store = case.store(&cancelled);
            for _ in 0..2 {
                assert_eq!(
                    store
                        .request_cancel(
                            &job,
                            now,
                            &mut Tokens("research-matrix-cancel-owner"),
                            || AttemptId::new("fixture-unused-cancel-attempt").unwrap()
                        )
                        .await
                        .unwrap(),
                    "cancelled"
                );
            }
            assert!(
                store
                    .claim(
                        &job,
                        "fixture-cancelled-retry",
                        NonZeroU64::new(60).unwrap(),
                        &mut Tokens("research-matrix-cancel-retry"),
                        now,
                        || AttemptId::new("fixture-unused-cancel-retry-attempt").unwrap()
                    )
                    .await
                    .unwrap()
                    .is_none()
            );
        } else {
            let result = original(&cancelled, case, "cancel-lifecycle", None);
            assert_eq!(result["terminal_replay_preserved"], true);
            assert_eq!(result["terminal"]["state"], "cancelled");
        }
        let terminal = read(&cancelled, case).await;
        retained_history(before, &terminal);
        assert_eq!(terminal.state, "cancelled");
        assert_eq!(terminal.queries[0].state, "cancelled");
        assert!(terminal.cancel_requested);
        let job_key = case.key("job", case.job);
        let after_keys = authority(&cancelled);
        assert_eq!(before_keys.len(), after_keys.len());
        assert!(
            before_keys
                .iter()
                .all(|(key, prior)| *key == job_key || after_keys[key] == *prior)
        );
        let marker_key = case.key("cancel", case.job);
        let marker = super::retained(&mut cancelled.connection(), &marker_key)
            .unwrap()
            .unwrap();
        let cancel_checkpoint = cancelled.checkpoint();
        let generation = cancelled.run_id();
        cancelled.stop();
        cancelled.launch();
        assert_ne!(cancelled.run_id(), generation);
        let resumed_marker = super::retained(&mut cancelled.connection(), &marker_key)
            .unwrap()
            .unwrap();
        assert_eq!(marker, resumed_marker);
        assert_eq!(read(&cancelled, case).await, terminal);
        assert_eq!(prior_snapshots(&cancelled), snapshot_images);
        let terminal_view = describe(&terminal);
        assert_eq!(
            original(&cancelled, case, "read", None),
            json!({"by_id":terminal_view,"by_alias":terminal_view})
        );
        cancelled.stop();
        let name = format!("cancel-{}.rdb", case.job);
        workspace.write(&name, &cancel_checkpoint);
        workspace.refused(
            "export",
            &name,
            &[FORBIDDEN],
            "undrained_research_authority",
        );
        assert!(!workspace.0.join(FORBIDDEN).exists());
        cancellation.push(json!({"job":case.job,"marker_sha256":hash(&marker.bytes),
            "marker_expiry_ms":marker.expiry_ms,"terminal_replay_preserved":true,
            "operator_hold":"undrained_research_authority"}));
    }

    let successful_snapshots: Vec<_> = [CURSOR_ORIGINAL, CURSOR_NATIVE]
        .iter()
        .zip(snapshot_images)
        .map(|(cursor, snapshot)| {
            json!({"cursor":cursor,"sha256":hash(&snapshot.bytes),"expiry_ms":snapshot.expiry_ms})
        })
        .collect();
    json!({
        "original_retry_and_extend_prepared":true,"native_retry_and_extend_prepared":true,
        "original_and_native_live_retry_refused":true,"original_and_native_expiry_preserved":true,
        "successful_snapshots":successful_snapshots,
        "charges_and_attempt_history_preserved":true,
        "terminal_non_resurrection":true,"reconciled_capsule_sha256":reconciled,
        "cancellations":cancellation,"provider_calls":0,
    })
}
