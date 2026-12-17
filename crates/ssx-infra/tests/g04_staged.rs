//! G04 staged authority lifecycle on an owned, private Valkey only.
#![cfg(unix)]

#[path = "support/g04_staged_fixture.rs"]
mod fixture;
#[path = "support/g04_persistent_valkey.rs"]
mod persistence;

use fixture::*;
use persistence::{Binary, Store, checkpoint_hex, server_ms, sha256};
use serde_json::json;
use ssx_infra::valkey::{
    keys,
    scripts::Staged,
    staged::{RecordRead, StagedStore},
};
use ssx_json::{Value, json as value};
use std::time::{Duration, Instant};

#[tokio::test]
#[ignore = "run the G04 gate with pinned private Valkey"]
async fn g04_staged_restart_recover_and_replay_legacy_admission() {
    let binary = Binary::pinned();
    let mut primary = Store::start(&binary, None);
    let epoch = server_ms(&mut primary.connection()).div_euclid(1000) as f64;
    let legacy = Draft::new("legacy:queued:雪", QUERY, epoch);
    let native = Draft::new("native:running:雪", QUERY, epoch);
    let legacy_keys = legacy.keys("legacy-admission");
    let native_keys = native.keys("native-admission");
    let peer = primary.native();
    let store = StagedStore::new(&peer);
    let original_legacy = legacy.seed_legacy(&primary, &legacy_keys, epoch);
    assert_eq!(original_legacy.0, "created");
    assert_eq!(read(&store, &legacy, epoch).await, legacy.record);
    assert_eq!(
        native.admit(&store, "native-admission", epoch).await,
        Staged::Created
    );
    let original_generation = primary.run_id();
    let owner = store
        .claim(
            &tenant(),
            &native.record.id(),
            token("owner-before-restart"),
            "original-attempt",
            now(epoch),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(owner.record().value()["budget"]["reserved"], value!(1));
    assert_eq!(
        owner.record().value()["stages"][0]["attempts"][0]["observed_engine_calls"],
        Value::Null
    );
    assert_eq!(
        score(&primary, keys::STAGED_READY, &legacy_keys.record),
        Some(epoch)
    );
    assert_eq!(
        score(&primary, keys::STAGED_RUNNING, &native_keys.record),
        Some(epoch + 60.0)
    );
    assert_eq!(
        score(
            &primary,
            &native_keys.index,
            &native.record.id().to_string()
        ),
        Some(native.record.expires_at())
    );
    let before = inventory(&primary);
    let live_lease_deadline = before[&native_keys.lease].1;
    assert!(live_lease_deadline > server_ms(&mut primary.connection()));
    let start = Instant::now();
    let initial_checkpoint = primary.checkpoint();
    let initial_backup_us = elapsed_us(start);
    let start = Instant::now();
    primary.stop();
    primary.launch();
    let restart_us = elapsed_us(start);
    assert_ne!(primary.run_id(), original_generation);
    let restarted = inventory(&primary);
    assert_eq!(restarted, before);
    assert_eq!(restarted[&native_keys.lease].1, live_lease_deadline);

    let first_peer = primary.native();
    let second_peer = primary.native();
    let first = StagedStore::new(&first_peer);
    let second = StagedStore::new(&second_peer);
    assert!(
        second
            .claim(
                &tenant(),
                &native.record.id(),
                token("premature-claim"),
                "premature-attempt",
                now(epoch + 1.0)
            )
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        first
            .recover_orphans_acknowledged(now(epoch + 70.0), |_| panic!("live lease was recovered"))
            .await
            .unwrap(),
        0
    );
    assert_eq!(inventory(&primary), restarted);

    // Accelerate only the private lease horizon. Valkey must expire the key
    // itself before a worker may classify the charged attempt as interrupted.
    let expiration = server_ms(&mut primary.connection()) + 100;
    assert!(
        redis::cmd("PEXPIREAT")
            .arg(&native_keys.lease)
            .arg(expiration)
            .query::<bool>(&mut primary.connection())
            .unwrap()
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        while redis::cmd("EXISTS")
            .arg(&native_keys.lease)
            .query::<bool>(&mut primary.connection())
            .unwrap()
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("private lease expiration");
    assert_eq!(
        redis::cmd("ZREM")
            .arg(keys::STAGED_READY)
            .arg(&legacy_keys.record)
            .query::<i64>(&mut primary.connection())
            .unwrap(),
        1
    );
    assert_eq!(
        score(&primary, keys::STAGED_READY, &legacy_keys.record),
        None
    );
    let recover_at = (server_ms(&mut primary.connection()) as f64) / 1000.0;
    let (mut left, mut right) = (Vec::new(), Vec::new());
    tokio::join!(
        reconcile(&first, recover_at, &mut left),
        reconcile(&second, recover_at, &mut right),
    );
    let acknowledged: Vec<_> = left.into_iter().chain(right).collect();
    let [interrupted] = acknowledged.as_slice() else {
        panic!("exactly one acknowledged interruption")
    };
    assert_eq!(interrupted.state(), "interrupted");
    assert_eq!(read(&first, &native, recover_at).await, *interrupted);
    assert_eq!(interrupted.value()["budget"]["reserved"], value!(1));
    assert_eq!(interrupted.value()["budget"]["observed"], Value::Null);
    let attempt = &interrupted.value()["stages"][0]["attempts"][0];
    assert_eq!(attempt["attempt_id"], value!("original-attempt"));
    assert_eq!(attempt["observed_engine_calls"], Value::Null);
    assert_eq!(
        score(&primary, keys::STAGED_READY, &legacy_keys.record),
        Some(recover_at)
    );
    assert_eq!(
        score(&primary, keys::STAGED_RUNNING, &native_keys.record),
        None
    );
    assert!(!first.renew(&owner, now(recover_at)).await.unwrap());
    assert!(
        !first
            .save_owned(&owner, &complete(&owner, recover_at), now(recover_at))
            .await
            .unwrap()
    );

    let id = native.record.id();
    assert_eq!(
        first
            .request_retry(&tenant(), &id, "same-retry", now(recover_at))
            .await
            .unwrap()
            .status,
        Staged::Queued
    );
    let retry_queued = inventory(&primary);
    assert_eq!(
        second
            .request_retry(&tenant(), &id, "same-retry", now(recover_at))
            .await
            .unwrap()
            .status,
        Staged::Replay
    );
    assert_eq!(retry_queued, inventory(&primary));
    let tenant_id = tenant();
    let (one, two) = tokio::join!(
        first.claim(
            &tenant_id,
            &id,
            token("retry-owner-one"),
            "retry-attempt-one",
            now(recover_at)
        ),
        second.claim(
            &tenant_id,
            &id,
            token("retry-owner-two"),
            "retry-attempt-two",
            now(recover_at)
        ),
    );
    let winner = match (one.unwrap(), two.unwrap()) {
        (Some(owner), None) | (None, Some(owner)) => owner,
        _ => panic!("retry accepted by exactly one concurrent owner"),
    };
    let completion = complete(&winner, recover_at);
    assert!(
        first
            .save_owned(&winner, &completion, now(recover_at))
            .await
            .unwrap()
    );
    let completed_image = inventory(&primary);
    assert!(
        !second
            .save_owned(&winner, &completion, now(recover_at))
            .await
            .unwrap()
    );
    assert_eq!(completed_image, inventory(&primary));
    let completed = read(&first, &native, recover_at).await;
    assert_eq!(completed.state(), "completed");
    assert_eq!(completed.value()["budget"]["reserved"], value!(2));
    assert_eq!(completed.value()["budget"]["observed"], Value::Null);
    assert_eq!(&completed.value()["stages"][0]["attempts"][0], attempt);
    assert_eq!(
        completed.value()["stages"][0]["attempts"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(completed.value()["retry_keys"], value!(["same-retry"]));
    assert_eq!(
        score(&primary, keys::STAGED_READY, &native_keys.record),
        None
    );
    assert_eq!(
        score(&primary, keys::STAGED_RUNNING, &native_keys.record),
        None
    );
    let completed_deadline = completed_image[&native_keys.record].1;
    assert_retention(completed_deadline, completed.expires_at());

    let start = Instant::now();
    let archive = primary.checkpoint();
    let backup_us = elapsed_us(start);
    let after_checkpoint = Draft::new("native:post-checkpoint", QUERY, epoch);
    assert_eq!(
        after_checkpoint
            .admit(&first, "post-checkpoint", recover_at)
            .await,
        Staged::Created
    );
    let generation_before_restore = primary.run_id();
    primary.stop();
    let start = Instant::now();
    let restored = Store::start(&binary, Some(&archive));
    let restore_us = elapsed_us(start);
    assert_ne!(restored.run_id(), generation_before_restore);
    let restored_image = inventory(&restored);
    assert_eq!(restored_image, completed_image);
    let rollback = restored.native();
    let rollback_store = StagedStore::new(&rollback);
    assert_eq!(read(&rollback_store, &native, recover_at).await, completed);
    assert!(matches!(
        rollback_store.read(&tenant(), &id, now(completed.expires_at())).await.unwrap(),
        RecordRead::Expired { expires_at } if expires_at == completed.expires_at()
    ));
    assert!(restored_image[&native_keys.record].1 > (completed.expires_at() * 1000.0) as i64);
    assert!(matches!(
        rollback_store
            .read(&tenant(), &after_checkpoint.record.id(), now(recover_at))
            .await
            .unwrap(),
        RecordRead::Missing
    ));
    let (outcome, bytes) = native.seed_legacy(&restored, &native_keys, epoch);
    assert_eq!(outcome, "replay");
    assert_eq!(bytes, get(&restored, &native_keys.record));
    assert_eq!(inventory(&restored), restored_image);
    let replay = native
        .admit(&rollback_store, "native-admission", recover_at)
        .await;
    assert_eq!(replay, Staged::Replay);
    assert_eq!(inventory(&restored), restored_image);
    assert_eq!(
        score(&restored, keys::STAGED_READY, &legacy_keys.record),
        Some(recover_at)
    );
    assert_eq!(
        read(&rollback_store, &legacy, recover_at).await,
        legacy.record
    );

    println!(
        "G04_STAGED {}",
        json!({
            "case":"restart_recover_and_replay_legacy_admission",
            "initial_backup":{"bytes":initial_checkpoint.len(),"sha256":sha256(&initial_checkpoint),"elapsed_us":initial_backup_us},
            "backup":{"bytes":archive.len(),"sha256":sha256(&archive),"elapsed_us":backup_us},
            "restart":{"elapsed_us":restart_us,"generation_changed":true},
            "restore":{"elapsed_us":restore_us,"generation_changed":true,"post_checkpoint_admission_missing":true},
            "initial_inventory_sha256":inventory_digest(&before),"restarted_inventory_sha256":inventory_digest(&restarted),
            "completed_inventory_sha256":inventory_digest(&completed_image),"restored_inventory_sha256":inventory_digest(&restored_image),
            "lease_deadline_at_checkpoint_ms":live_lease_deadline,"lease_deadline_at_restart_ms":restarted[&native_keys.lease].1,
            "completed_record_deadline_ms":completed_deadline,"restored_record_deadline_ms":restored_image[&native_keys.record].1,
            "record_digest":completed.value()["plan_digest"].as_str().unwrap(),
            "acknowledged_interruptions":acknowledged.len(),"charged_attempts":2,"unknown_observed_calls_preserved":true,
            "legacy_admission_replay":true,"native_retry_replay":true,"duplicate_completion_refused":true,
            "live_lease_blocks_clock_jump":true,"ready_hint_repaired":true,"retained_equality_read_expired":true,"provider_calls":0,
            "legacy_reader_input":{"checkpoint_hex":checkpoint_hex(&archive),"checkpoint_sha256":sha256(&archive),"native_record_sha256":sha256(&bytes),
                "native_record_deadline_ms":completed_deadline,"ready_score":recover_at},
        })
    );
}

#[tokio::test]
#[ignore = "run the G04 gate with pinned private Valkey"]
async fn g04_staged_admission_rebuild_conflict_and_capacity() {
    let binary = Binary::pinned();
    let server = Store::start(&binary, None);
    let epoch = server_ms(&mut server.connection()).div_euclid(1000) as f64;
    let client = server.native();
    let store = StagedStore::new(&client);
    let seed = Draft::new("legacy-admitted", QUERY, epoch);
    let seed_keys = seed.keys("legacy-admission");
    let (outcome, source_bytes) = seed.seed_legacy(&server, &seed_keys, epoch);
    assert_eq!(outcome, "created");
    let before_loss = inventory(&server);
    assert_eq!(
        redis::cmd("DEL")
            .arg(&seed_keys.index)
            .query::<i64>(&mut server.connection())
            .unwrap(),
        1
    );
    let recovered = Draft::new("after-index-loss", QUERY, epoch);
    assert_eq!(
        recovered.admit(&store, "second-admission", epoch).await,
        Staged::Created
    );
    assert_eq!(
        score(&server, &seed_keys.index, &seed.record.id().to_string()),
        Some(seed.record.expires_at())
    );
    let rebuilt = inventory(&server);
    for key in [&seed_keys.record, &seed_keys.idem] {
        assert_eq!(rebuilt[key], before_loss[key]);
    }
    let collision = Draft::new("conflicting-admission", "different synthetic plan", epoch);
    assert_eq!(
        collision.admit(&store, "legacy-admission", epoch).await,
        Staged::Conflict
    );
    assert_eq!(rebuilt, inventory(&server));
    for slot in 2..32 {
        let name = format!("quota-fixture-{slot}");
        let draft = Draft::new(&name, QUERY, epoch);
        assert_eq!(draft.admit(&store, &name, epoch).await, Staged::Created);
    }
    let full = inventory(&server);
    let refused = Draft::new("quota-refused", QUERY, epoch);
    assert_eq!(
        refused.admit(&store, "quota-refused", epoch).await,
        Staged::Quota
    );
    assert_eq!(
        seed.admit(&store, "legacy-admission", epoch).await,
        Staged::Replay
    );
    assert_eq!(full, inventory(&server));
    let member_count: u64 = redis::cmd("ZCARD")
        .arg(&seed_keys.index)
        .query(&mut server.connection())
        .unwrap();
    assert_eq!(member_count, 32);
    assert_eq!(get(&server, &seed_keys.record), source_bytes);
    println!(
        "G04_STAGED {}",
        json!({"case":"admission_rebuild_conflict_and_capacity",
        "recovered_original_membership":true,"original_record_and_mapping_unchanged":true,
        "admission_conflict_without_write":true,"admission_limit":member_count,
        "admission_quota_without_write":true,"existing_replay_at_capacity":true,
        "provider_calls":0})
    );
}
