//! Both scheduler implementations claiming the same private saved definition.

use super::*;
use serde_json::Value;
use std::{
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

fn original(store: &Store<'_>, action: &str, saved: &SavedSearchId, prior: &[u8]) -> Value {
    let python = PathBuf::from(std::env::var_os("G04_ORIGINAL_PYTHON").unwrap());
    let peer = PathBuf::from(std::env::var_os("G04_ORIGINAL_LEASE_PEER").unwrap());
    let peer_sha = std::env::var("G04_ORIGINAL_LEASE_PEER_SHA256").unwrap();
    assert!(python.is_absolute() && peer.is_absolute());
    assert_eq!(sha256(&std::fs::read(&peer).unwrap()), peer_sha);
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut peer = Command::new(python)
        .args(["-I", "-B"])
        .arg(peer)
        .arg(root.canonicalize().unwrap())
        .arg(store.socket())
        .args([TENANT, saved.as_str(), action])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    peer.stdin.take().unwrap().write_all(prior).unwrap();
    let output = peer.wait_with_output().unwrap();
    assert!(output.status.success());
    serde_json::from_slice(&output.stdout).unwrap()
}

fn deadline(store: &Store<'_>, key: &str) -> i64 {
    redis::cmd("PEXPIRETIME")
        .arg(key)
        .query(&mut store.connection())
        .unwrap()
}

async fn expire_fixture_lease(store: &Store<'_>, lease: &str) {
    let expiry = server_ms(&mut store.connection()) + 100;
    assert!(
        redis::cmd("PEXPIREAT")
            .arg(lease)
            .arg(expiry)
            .query::<bool>(&mut store.connection())
            .unwrap()
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        while deadline(store, lease) != -2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "requires private Valkey and the pinned original Python runtime"]
async fn saved_schedule_lease_handover() {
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
    let saved = id(ACTIVE);
    let lease = key("lease", Some(ACTIVE));
    let definition = key("definition", Some(ACTIVE));
    let store = SavedStore::new(primary.native(), tenant());
    let now = store.now().await.unwrap().floor();
    assert!(store.create(&prepare(&policy, ACTIVE, now)).await.unwrap());
    let native_claim = store.claim_fresh(&saved).await.unwrap().unwrap();
    let native_token = raw(&primary, &lease);
    let native_deadline = deadline(&primary, &lease);
    let native_definition_deadline = deadline(&primary, &definition);
    assert!(native_definition_deadline > native_deadline);
    assert!(native_deadline > server_ms(&mut primary.connection()));
    let first_generation = primary.run_id();
    let native_checkpoint = primary.checkpoint();
    primary.stop();
    primary.launch();
    let restart_generation = primary.run_id();
    assert_ne!(restart_generation, first_generation);
    let restarted_native_deadline = deadline(&primary, &lease);
    assert_eq!(restarted_native_deadline, native_deadline);
    let restarted_native_definition_deadline = deadline(&primary, &definition);
    assert_eq!(
        restarted_native_definition_deadline,
        native_definition_deadline
    );
    let native_bytes = raw(&primary, &definition);
    assert_eq!(
        original(&primary, "claim", &saved, &[]),
        json!({"claimed":false})
    );
    assert_eq!(raw(&primary, &lease), native_token);
    assert_eq!(raw(&primary, &definition), native_bytes);
    assert_eq!(deadline(&primary, &lease), native_deadline);
    assert_eq!(deadline(&primary, &definition), native_definition_deadline);

    let store = SavedStore::new(primary.native(), tenant());
    expire_fixture_lease(&primary, &lease).await;
    assert_eq!(
        original(&primary, "claim", &saved, &[]),
        json!({"claimed":true,"revision":native_claim.definition().revision})
    );
    let original_bytes = raw(&primary, &definition);
    let original_token = raw(&primary, &lease);
    let original_deadline = deadline(&primary, &lease);
    let original_definition_deadline = deadline(&primary, &definition);
    assert_ne!(original_token, native_token);
    assert!(original_definition_deadline > original_deadline);
    assert!(original_deadline > server_ms(&mut primary.connection()));
    assert!(store.claim_fresh(&saved).await.unwrap().is_none());
    assert!(matches!(
        store.renew(&native_claim).await,
        Err(Error::Conflict)
    ));
    assert!(matches!(
        store.release(&native_claim).await,
        Err(Error::Conflict)
    ));
    let (report, baseline, next) = proposal(&native_claim, store.now().await.unwrap());
    assert!(
        !store
            .commit(
                &native_claim,
                &report,
                Some(&baseline),
                next,
                fingerprint(&native_claim)
            )
            .await
            .unwrap()
    );
    assert_eq!(raw(&primary, &lease), original_token);
    assert_eq!(raw(&primary, &definition), original_bytes);
    assert_eq!(deadline(&primary, &lease), original_deadline);
    assert_eq!(
        deadline(&primary, &definition),
        original_definition_deadline
    );

    let rollback_checkpoint = primary.checkpoint();
    primary.stop();
    let rollback = Store::start(&binary, Some(&rollback_checkpoint));
    let rollback_generation = rollback.run_id();
    assert_ne!(rollback_generation, restart_generation);
    let restored_original_deadline = deadline(&rollback, &lease);
    assert_eq!(restored_original_deadline, original_deadline);
    let restored_original_definition_deadline = deadline(&rollback, &definition);
    assert_eq!(
        restored_original_definition_deadline,
        original_definition_deadline
    );
    assert_eq!(raw(&rollback, &lease), original_token);
    assert_eq!(raw(&rollback, &definition), original_bytes);
    let reverse = SavedStore::new(rollback.native(), tenant());
    assert!(reverse.claim_fresh(&saved).await.unwrap().is_none());
    assert_eq!(
        original(&rollback, "claim", &saved, &[]),
        json!({"claimed":false})
    );
    assert_eq!(raw(&rollback, &lease), original_token);
    assert_eq!(deadline(&rollback, &lease), original_deadline);

    expire_fixture_lease(&rollback, &lease).await;
    let (first, second) = tokio::join!(reverse.claim_fresh(&saved), reverse.claim_fresh(&saved));
    let (first, second) = (first.unwrap(), second.unwrap());
    assert_ne!(first.is_some(), second.is_some());
    let winner = first.or(second).unwrap();
    let final_token = raw(&rollback, &lease);
    let final_deadline = deadline(&rollback, &lease);
    let final_definition_deadline = deadline(&rollback, &definition);
    let final_bytes = raw(&rollback, &definition);
    assert_ne!(final_token, native_token);
    assert_ne!(final_token, original_token);
    assert_eq!(
        winner.definition().revision,
        native_claim.definition().revision
    );
    let stale = original(&rollback, "stale", &saved, &original_bytes);
    assert_eq!(
        stale,
        json!({"renewed":false,"released":false,"published":false})
    );
    assert_eq!(raw(&rollback, &lease), final_token);
    assert_eq!(raw(&rollback, &definition), final_bytes);
    assert_eq!(deadline(&rollback, &lease), final_deadline);
    assert_eq!(deadline(&rollback, &definition), final_definition_deadline);
    let reports: usize = redis::cmd("ZCARD")
        .arg(key("reports", Some(ACTIVE)))
        .query(&mut rollback.connection())
        .unwrap();
    assert_eq!(reports, 0);
    let (report, baseline, next) = proposal(&winner, reverse.now().await.unwrap());
    assert!(
        reverse
            .commit(
                &winner,
                &report,
                Some(&baseline),
                next,
                fingerprint(&winner)
            )
            .await
            .unwrap()
    );
    assert_eq!(deadline(&rollback, &lease), -2);
    let reports: usize = redis::cmd("ZCARD")
        .arg(key("reports", Some(ACTIVE)))
        .query(&mut rollback.connection())
        .unwrap();
    assert_eq!(reports, 1);

    println!(
        "G04_SAVED_LEASE_HANDOVER {}",
        json!({
            "schema":"g04-saved-lease-handover/1",
            "tenant":TENANT,"saved_id":ACTIVE,"revision":winner.definition().revision,
            "native_checkpoint_sha256":sha256(&native_checkpoint),
            "rollback_checkpoint_sha256":sha256(&rollback_checkpoint),
            "generations":[first_generation,restart_generation,rollback_generation],
            "leases":{
                "native_sha256":sha256(&native_token),
                "original_sha256":sha256(&original_token),
                "recovered_sha256":sha256(&final_token),
                "native_deadline_ms":native_deadline,
                "native_restarted_deadline_ms":restarted_native_deadline,
                "original_deadline_ms":original_deadline,
                "original_restored_deadline_ms":restored_original_deadline,
                "recovered_deadline_ms":final_deadline
            },
            "definitions":{
                "native_deadline_ms":native_definition_deadline,
                "native_restarted_deadline_ms":restarted_native_definition_deadline,
                "original_deadline_ms":original_definition_deadline,
                "original_restored_deadline_ms":restored_original_definition_deadline
            },
            "native_expired_original_single_claim":true,
            "original_expired_native_single_claim":true,
            "live_original_and_native_contenders_refused":true,
            "stale_native_mutations_refused":true,
            "stale_original_mutations":stale,
            "no_stale_report":true,"recovered_native_report_count":reports,
            "external_provider_calls":0,"production_promotion":false
        })
    );
}
