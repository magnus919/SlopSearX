//! Recovery and drain experiments on bounded, owned private Valkey.
#![cfg(unix)]

#[path = "support/g04_search_admission.rs"]
mod admission;
#[path = "support/g04_search_cache.rs"]
mod cache;
#[path = "support/g04_search_state.rs"]
mod fixture;
#[path = "support/g04_persistent_valkey.rs"]
mod persistence;

use fixture::*;
use persistence::{Binary, Store, server_ms, sha256};
use serde_json::json;
use ssx_application::{
    receipts::{
        CONTRACT, Cancellation, Insert, MAX_RECEIPTS_PER_RESULT, RETENTION_SECONDS,
        ReceiptRepository, Replay, Submission,
    },
    snapshot::SnapshotLookup,
};
use ssx_domain::{ResultId, TenantId};
use ssx_infra::valkey::retrieval::{RandomReceiptIds, ValkeyReceipts};
use std::{collections::BTreeSet, sync::Arc};

const IDEM: &str = "g04-identical-observation";
const DIGEST: &str = "g04-identical-request-digest";

fn receipt_key(tenant: &TenantId, result: &str, kind: &str, suffix: Option<&str>) -> String {
    let token = sha256(result.as_bytes());
    let base = format!("mcp:retrieval-receipt:v1:{kind}:{tenant}:{token}");
    match suffix {
        Some(suffix) => format!("{base}:{suffix}"),
        None => base,
    }
}

#[tokio::test]
#[ignore = "run the G04 gate with pinned private Valkey"]
async fn g04_retrieval_receipt_checkpoint_restart_restore() {
    let binary = Binary::pinned();
    let mut primary = Store::start(&binary, None);
    let epoch = server_ms(&mut primary.connection()).div_euclid(1000) as f64;
    let backend = primary.native();
    let tenant = tenant();
    let (snapshot, snapshot_key) = write_snapshot(&backend, now(epoch)).await;
    let result = ResultId::new(snapshot.clone(), 0).to_string();
    let source = inventory(&primary, &BTreeSet::from([snapshot_key.clone()])).unwrap();
    let receipts = ValkeyReceipts::new(backend, Arc::new(RandomReceiptIds));
    let cancellation = Cancellation::default();
    let observation = ssx_json::json!({
        "contract":CONTRACT, "version":1, "result_id":result,
        "discovery":{"result_id":result,"verified":true},
        "attribution":{"retriever":"fixture-reader","authenticated_tenant":tenant.as_str()},
        "observation":{"status":"failed","failure":{"code":"blocked","message":null},"passage_refs":[]},
        "observations_verified":false
    });
    let base = Insert {
        tenant: &tenant,
        result_id: &result,
        idempotency_key: IDEM,
        digest: DIGEST,
        receipt: &observation,
        now: now(epoch),
        cancellation: &cancellation,
    };
    let (first, replayed) = tokio::join!(
        receipts.submit(Insert { ..base }),
        receipts.submit(Insert { ..base })
    );
    let first = match (first.unwrap(), replayed.unwrap()) {
        (Submission::Created(created), Submission::Replayed(replayed))
        | (Submission::Replayed(replayed), Submission::Created(created)) => {
            assert_eq!(created, replayed);
            created
        }
        other => panic!("same-key receipt race: {other:?}"),
    };
    let horizon = epoch + RETENTION_SECONDS as f64;
    assert_eq!(first["expires_at"].as_f64(), Some(horizon));
    let horizon_key = receipt_key(&tenant, &result, "horizon", None);
    let index_key = receipt_key(&tenant, &result, "index", None);
    let id = first["receipt_id"].as_str().unwrap().to_owned();
    let first_key = receipt_key(&tenant, &result, "receipt", Some(&id));
    let first_idem = receipt_key(&tenant, &result, "idem", Some(&sha256(IDEM.as_bytes())));
    let mut allowed = BTreeSet::from([
        snapshot_key.clone(),
        horizon_key.clone(),
        index_key,
        first_key.clone(),
        first_idem,
    ]);
    let before_conflict = inventory(&primary, &allowed).unwrap();
    assert_eq!(
        receipts
            .submit(Insert {
                digest: "changed-observation",
                ..base
            })
            .await
            .unwrap(),
        Submission::Conflict
    );
    assert_eq!(inventory(&primary, &allowed).unwrap(), before_conflict);
    assert_eq!(before_conflict[&snapshot_key], source[&snapshot_key]);
    assert_retention(
        before_conflict[&snapshot_key].1,
        epoch + SNAPSHOT_TTL as f64,
    );
    assert_retention(before_conflict[&first_key].1, horizon);
    for slot in 1..MAX_RECEIPTS_PER_RESULT {
        let idem = format!("second-observation-{slot}");
        let Submission::Created(row) = receipts
            .submit(Insert {
                idempotency_key: &idem,
                now: now(epoch + 30.0),
                ..base
            })
            .await
            .unwrap()
        else {
            panic!("new receipt must append until capacity");
        };
        assert_eq!(row["expires_at"].as_f64(), Some(horizon));
        let id = row["receipt_id"].as_str().unwrap();
        assert!(allowed.insert(receipt_key(&tenant, &result, "receipt", Some(id))));
        assert!(allowed.insert(receipt_key(
            &tenant,
            &result,
            "idem",
            Some(&sha256(idem.as_bytes()))
        )));
    }
    let full = inventory(&primary, &allowed).unwrap();
    assert_eq!(full.len(), 3 + MAX_RECEIPTS_PER_RESULT * 2);
    assert_eq!(full[&first_key], before_conflict[&first_key]);
    assert_eq!(
        receipts
            .submit(Insert {
                idempotency_key: "excess",
                ..base
            })
            .await
            .unwrap(),
        Submission::Capacity
    );
    assert_eq!(inventory(&primary, &allowed).unwrap(), full);

    let (restored, proof) = recover(&binary, &mut primary, &allowed);
    let reader = ValkeyReceipts::new(restored.native(), Arc::new(RandomReceiptIds));
    let snapshots = snapshots(&restored, epoch + SNAPSHOT_TTL as f64 + 1.0);
    assert!(matches!(
        snapshots.read(&snapshot).await,
        SnapshotLookup::Expired { .. }
    ));
    let retained_time = now(epoch + SNAPSHOT_TTL as f64 + 1.0);
    assert_eq!(
        reader
            .replay(&tenant, &result, IDEM, DIGEST, retained_time, &cancellation)
            .await
            .unwrap(),
        Replay::Replayed(first)
    );
    let current = reader
        .read(&tenant, &result, retained_time, 3, &cancellation)
        .await
        .unwrap();
    assert_eq!(
        (current.total, current.receipts.len()),
        (MAX_RECEIPTS_PER_RESULT, 3)
    );
    let foreign = TenantId::new("g04:other").unwrap();
    assert_eq!(
        reader
            .read(&foreign, &result, retained_time, 3, &cancellation)
            .await
            .unwrap()
            .total,
        0
    );
    assert_eq!(
        reader
            .read(&tenant, &result, now(horizon), 3, &cancellation)
            .await
            .unwrap()
            .total,
        0
    );
    assert_eq!(
        reader
            .replay(&tenant, &result, IDEM, DIGEST, now(horizon), &cancellation)
            .await
            .unwrap(),
        Replay::Missing
    );
    assert_eq!(inventory(&restored, &allowed).unwrap(), full);
    assert_eq!(full[&snapshot_key], source[&snapshot_key]);
    publish(
        "receipt_recovery",
        proof,
        json!({
            "tenant":tenant.as_str(), "snapshot_id":snapshot.as_str(), "result_id":result,
            "snapshot_sha256":sha256(&raw(&restored, &snapshot_key)),
            "snapshot_deadline_ms":full[&snapshot_key].1,
            "receipt_sha256":sha256(&raw(&restored, &first_key)),
            "receipt_deadline_ms":full[&first_key].1, "receipt_id":id,
            "read_at":retained_time.seconds(), "observed_at":epoch, "horizon":horizon,
            "idempotency_key":IDEM, "request_digest":DIGEST,
            "capacity":MAX_RECEIPTS_PER_RESULT,
            "controls":["one_concurrent_insert","conflict_unchanged","capacity_unchanged",
                "snapshot_unchanged","replay_after_snapshot_expiry","receipt_expiry_equality","tenant_denied"]
        }),
    );
}
