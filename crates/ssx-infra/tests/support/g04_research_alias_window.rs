//! Equal alias expiry in a valid handoff and refusal while a framed alias survives.
use super::{
    Binary, FORBIDDEN, JobRead, ORIGINAL, Store, Workspace, assert_candidate_absent, authority,
    json, original, persistence::server_ms,
};
use serde_json::Value;
use std::time::Duration;

fn require_noeviction(server: &Store<'_>) {
    let settings: Vec<String> = redis::cmd("CONFIG")
        .arg("GET")
        .arg("maxmemory-policy")
        .query(&mut server.connection())
        .unwrap();
    assert_eq!(settings, ["maxmemory-policy", "noeviction"]);
}

async fn observe_paired_expiry(binary: &Binary, workspace: &Workspace) -> Value {
    let case = ORIGINAL[0];
    let mut source = Store::start(binary, Some(&workspace.read("original.rdb")));
    require_noeviction(&source);
    let job_key = case.key("job", case.job);
    let legacy_key = case.alias_key(false);
    let framed_key = case.alias_key(true);
    let record = authority(&source)[&job_key].clone();
    assert!(!authority(&source).contains_key(&framed_key));
    // Shorten only this synthetic alias on the disposable original-only copy.
    // The actual forward operator must copy this exact wall-clock deadline.
    let deadline = server_ms(&mut source.connection()) + 8_000;
    assert!(deadline < record.1);
    assert!(
        redis::cmd("PEXPIREAT")
            .arg(&legacy_key)
            .arg(deadline)
            .query::<bool>(&mut source.connection())
            .unwrap()
    );
    workspace.write("expiring-original.rdb", &source.checkpoint());
    source.stop();
    workspace.run(
        "export",
        "expiring-original.rdb",
        &["expiring-original.capsule"],
    );
    workspace.run(
        "migrate",
        "expiring-original.capsule",
        &["forward", "expiring-forward.capsule"],
    );
    workspace.run(
        "reconcile",
        "expiring-original.capsule",
        &[
            "expiring-forward.capsule",
            &workspace.sha("expiring-forward.capsule"),
        ],
    );
    let mut forwarded = workspace.reopen(binary, "expiring-forward.capsule");
    require_noeviction(&forwarded);
    let projected = authority(&forwarded);
    assert_eq!(projected[&legacy_key], projected[&framed_key]);
    assert_eq!(projected[&legacy_key].1, deadline);
    assert_eq!(projected[&job_key], record);
    let observation = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            // One command observes both aliases against one server clock.
            let (now, present): (i64, u64) = redis::cmd("EVAL_RO")
                .arg("local t=redis.call('TIME'); return {tonumber(t[1])*1000+math.floor(tonumber(t[2])/1000),redis.call('EXISTS',KEYS[1],KEYS[2])}")
                .arg(2)
                .arg(&legacy_key)
                .arg(&framed_key)
                .query(&mut forwarded.connection())
                .unwrap();
            assert_ne!(present, 1, "equal deadlines must not leave one live alias");
            if present == 0 {
                break now;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("both short-lived aliases expire on the private Valkey clock");
    assert!(observation >= deadline);
    let after = authority(&forwarded);
    assert_eq!(after[&job_key], record);
    assert!(
        after
            .keys()
            .all(|key| key != &legacy_key && key != &framed_key)
    );
    assert_eq!(after.len() + 2, projected.len());
    assert_eq!(
        case.store(&forwarded).find_by_idempotency(case.alias).await,
        JobRead::Missing
    );
    let old_view = original(&forwarded, case, "read", None);
    assert_eq!(old_view["by_id"]["id"], case.job);
    assert!(old_view["by_alias"].is_null());
    workspace.write("post-expiry.rdb", &forwarded.checkpoint());
    workspace.refused(
        "export",
        "post-expiry.rdb",
        &[FORBIDDEN],
        "job_alias_missing",
    );
    assert!(!workspace.0.join(FORBIDDEN).exists());

    // Within the expired request window no alias is authoritative. Online
    // admission can accept a new ID outside that window, without altering
    // the retained historical job or its charges.
    let proposal = case.candidate(&forwarded, "post-window-new-job", case.alias);
    let (accepted, created) = case.store(&forwarded).create(&proposal).await.unwrap();
    assert!(created);
    assert_eq!(accepted.job_id, "post-window-new-job");
    let outside_window = authority(&forwarded);
    assert_eq!(outside_window.len(), after.len() + 2);
    assert!(
        after
            .iter()
            .all(|(key, before)| outside_window[key] == *before)
    );
    forwarded.stop();
    json!({
        "forward_capsule_sha256":workspace.sha("expiring-forward.capsule"),
        "paired_alias_deadline_ms":deadline,"observed_absent_ms":observation,
        "canonical_job_expiry_ms":record.1,"canonical_history_preserved":true,
        "post_expiry_operator_refusal":"job_alias_missing",
        "native_new_job_after_window":true,
    })
}

async fn refuse_missing_target(binary: &Binary, workspace: &Workspace, complete: &[u8]) -> Value {
    let case = ORIGINAL[0];
    let damaged = Store::start(binary, Some(complete));
    require_noeviction(&damaged);
    let mut expected = authority(&damaged);
    let legacy = case.alias_key(false);
    let framed = case.alias_key(true);
    assert_eq!(expected[&legacy], expected[&framed]);
    let pair_deadline = expected[&framed].1;
    assert!(pair_deadline > server_ms(&mut damaged.connection()));
    let job = case.key("job", case.job);
    assert!(expected.remove(&job).is_some());
    assert_eq!(
        redis::cmd("DEL")
            .arg(job)
            .query::<u64>(&mut damaged.connection())
            .unwrap(),
        1
    );
    assert_eq!(authority(&damaged), expected);

    let store = case.store(&damaged);
    let proposal = case.candidate(&damaged, "would-reissue-with-framed-alias", case.alias);
    assert_eq!(
        store.find_by_idempotency(case.alias).await,
        JobRead::Malformed
    );
    assert!(store.create(&proposal).await.is_err());
    assert_eq!(
        original(&damaged, case, "replay", Some(&proposal)),
        json!({"job":null,"created":false})
    );
    assert_candidate_absent(&damaged, case, &proposal.job_id);
    assert_eq!(authority(&damaged), expected);
    workspace.write("target-only-loss.rdb", &damaged.checkpoint());
    workspace.refused(
        "export",
        "target-only-loss.rdb",
        &[FORBIDDEN],
        "alias_authority_missing",
    );
    assert!(!workspace.0.join(FORBIDDEN).exists());
    assert_eq!(authority(&damaged), expected);

    json!({
        "alias_deadline_ms":pair_deadline,
        "paired_alias_images_preserved":true,
        "native_read_malformed":true,"native_create_refused":true,
        "original_no_job_no_create":true,"new_jobs":0,"remaining_authority_changed":false,
        "operator_refusal":"alias_authority_missing","rollback_output_created":false,
    })
}

pub(super) async fn rehearse(binary: &Binary, workspace: &Workspace, complete: &[u8]) -> Value {
    json!({
        "fixture_eviction_policy":"noeviction",
        "forward_pair_expiry":observe_paired_expiry(binary, workspace).await,
        "target_only_loss":refuse_missing_target(binary, workspace, complete).await,
        "production_fencing_verified":false,
    })
}
