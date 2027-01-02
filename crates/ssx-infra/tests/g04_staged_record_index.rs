//! Paired original/native staged records and admission indexes in private Valkey.
#![cfg(unix)]

#[allow(dead_code)]
#[path = "support/g04_staged_fixture.rs"]
mod fixture;
#[allow(dead_code)]
#[path = "support/g04_persistent_valkey.rs"]
mod persistence;

use fixture::{
    Draft, QUERY, complete, get, inventory, inventory_digest, now, read, reconcile, score, tenant,
    token,
};
use persistence::{Binary, Store, server_ms, sha256};
use serde_json::{Value, json};
use ssx_infra::valkey::{
    keys,
    scripts::Staged,
    staged::{OwnedStage, RecordRead, StagedStore},
};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

const IDEM: &str = "staged-admission-paired";

fn original(server: &Store<'_>, draft: &Draft, idem: &str, action: &str, payload: &Value) -> Value {
    let peer = std::env::var_os("G04_ORIGINAL_STAGED_PEER").unwrap();
    assert_eq!(
        sha256(&fs::read(&peer).unwrap()),
        std::env::var("G04_ORIGINAL_STAGED_PEER_SHA256").unwrap()
    );
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let mut child = Command::new(std::env::var_os("G04_ORIGINAL_PYTHON").unwrap())
        .args(["-I", "-B"])
        .arg(peer)
        .arg(root)
        .arg(server.socket())
        .args([tenant().as_str(), draft.record.id().as_str(), idem, action])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(payload).unwrap())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{action}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn proposal(draft: &Draft) -> Value {
    serde_json::from_slice(&ssx_json::to_vec(draft.record.value()).unwrap()).unwrap()
}

fn clock(server: &Store<'_>) -> f64 {
    server_ms(&mut server.connection()) as f64 / 1000.0
}

async fn admit(
    server: &Store<'_>,
    draft: &Draft,
    idem: &str,
    original_writer: bool,
    expected: Staged,
) {
    if original_writer {
        let label = match expected {
            Staged::Created => "created",
            Staged::Replay => "replay",
            Staged::Conflict => "conflict",
            Staged::Quota => "quota",
            _ => panic!("unexpected admission status"),
        };
        assert_eq!(
            original(server, draft, idem, "admit", &proposal(draft)),
            label
        );
    } else {
        let peer = server.native();
        let store = StagedStore::new(&peer);
        assert_eq!(draft.admit(&store, idem, clock(server)).await, expected);
    }
}

enum StaleOwner {
    Native(OwnedStage),
    Original(Value),
}

impl StaleOwner {
    fn attempt_id(&self) -> &str {
        match self {
            Self::Native(owner) => owner.record().value()["stages"][0]["attempts"][0]["attempt_id"]
                .as_str()
                .unwrap(),
            Self::Original(payload) => payload[0]["stages"][0]["attempts"][0]["attempt_id"]
                .as_str()
                .unwrap(),
        }
    }

    async fn assert_refused(
        &self,
        server: &Store<'_>,
        store: &StagedStore<'_>,
        draft: &Draft,
    ) -> Vec<Value> {
        let keys = draft.keys(IDEM);
        let before = inventory(server);
        assert!(
            before.contains_key(&keys.lease),
            "successor must own a live lease"
        );
        assert!(score(server, keys::STAGED_RUNNING, &keys.record).is_some());
        let payload = match self {
            Self::Native(owner) => json!([
                serde_json::from_slice::<Value>(&ssx_json::to_vec(owner.record().value()).unwrap())
                    .unwrap(),
                owner.token().as_str()
            ]),
            Self::Original(payload) => payload.clone(),
        };
        assert_eq!(original(server, draft, IDEM, "complete", &payload), false);
        let after_original = inventory(server);
        assert_eq!(after_original, before);
        let digest = inventory_digest(&before);
        let mut evidence = vec![json!({
            "runtime": "original_python",
            "successor_lease_present": true,
            "inventory_before_sha256": digest,
            "inventory_after_sha256": inventory_digest(&after_original),
        })];
        if let Self::Native(owner) = self {
            let epoch = clock(server);
            assert!(
                !store
                    .save_owned(owner, &complete(owner, epoch), now(epoch))
                    .await
                    .unwrap()
            );
            let after_native = inventory(server);
            assert_eq!(after_native, after_original);
            evidence.push(json!({
                "runtime": "native_rust",
                "successor_lease_present": true,
                "inventory_before_sha256": digest,
                "inventory_after_sha256": inventory_digest(&after_native),
            }));
        }
        evidence
    }
}

#[tokio::test]
#[ignore = "requires pinned private Valkey and external original staged peer"]
async fn paired_staged_record_and_index_handover() {
    let binary = Binary::pinned();
    for original_starts in [false, true] {
        let mut source = Store::start(&binary, None);
        let epoch = clock(&source);
        let draft = Draft::new("paired-staged:雪", QUERY, epoch);
        let staged_keys = draft.keys(IDEM);
        let peer = source.native();
        let store = StagedStore::new(&peer);
        admit(&source, &draft, IDEM, original_starts, Staged::Created).await;
        let admitted = inventory(&source);
        assert_eq!(read(&store, &draft, clock(&source)).await, draft.record);
        let stale = if original_starts {
            StaleOwner::Original(original(&source, &draft, IDEM, "claim", &Value::Null))
        } else {
            let owner = store
                .claim(
                    &tenant(),
                    &draft.record.id(),
                    token("native-first"),
                    "native-first-attempt",
                    now(clock(&source)),
                )
                .await
                .unwrap()
                .unwrap();
            StaleOwner::Native(owner)
        };
        let running = inventory(&source);
        let checkpoint = source.checkpoint();
        let source_generation = source.run_id();
        source.stop();
        let restarted = Store::start(&binary, Some(&checkpoint));
        assert_ne!(restarted.run_id(), source_generation);
        assert_eq!(inventory(&restarted), running);

        assert_eq!(
            redis::cmd("PEXPIREAT")
                .arg(&staged_keys.lease)
                .arg(1)
                .query::<u64>(&mut restarted.connection())
                .unwrap(),
            1
        );
        assert_eq!(
            redis::cmd("EXISTS")
                .arg(&staged_keys.lease)
                .query::<u64>(&mut restarted.connection())
                .unwrap(),
            0
        );
        redis::cmd("ZADD")
            .arg(keys::STAGED_RUNNING)
            .arg(0)
            .arg(&staged_keys.record)
            .query::<()>(&mut restarted.connection())
            .unwrap();
        let peer = restarted.native();
        let store = StagedStore::new(&peer);
        if original_starts {
            let mut acknowledged = Vec::new();
            reconcile(&store, clock(&restarted), &mut acknowledged).await;
            assert_eq!(acknowledged.len(), 1);
        } else {
            assert_eq!(
                original(&restarted, &draft, IDEM, "recover", &Value::Null),
                1
            );
        }
        let interrupted = read(&store, &draft, clock(&restarted)).await;
        assert_eq!(interrupted.state(), "interrupted");
        let unknown = &interrupted.value()["stages"][0]["attempts"][0];
        assert_eq!(unknown["attempt_id"].as_str(), Some(stale.attempt_id()));
        assert!(unknown["observed_engine_calls"].is_null());
        assert!(unknown["query_id"].is_null() && unknown["cursor"].is_null());
        let retry = "exact-retry";
        let stale_settlements = if original_starts {
            assert_eq!(
                store
                    .request_retry(&tenant(), &draft.record.id(), retry, now(clock(&restarted)))
                    .await
                    .unwrap()
                    .status,
                Staged::Queued
            );
            let owner = store
                .claim(
                    &tenant(),
                    &draft.record.id(),
                    token("native-successor"),
                    "native-retry-attempt",
                    now(clock(&restarted)),
                )
                .await
                .unwrap()
                .unwrap();
            let refusal = stale.assert_refused(&restarted, &store, &draft).await;
            assert!(
                store
                    .save_owned(
                        &owner,
                        &complete(&owner, clock(&restarted)),
                        now(clock(&restarted))
                    )
                    .await
                    .unwrap()
            );
            refusal
        } else {
            assert_eq!(
                original(&restarted, &draft, retry, "retry", &Value::Null),
                "queued"
            );
            let owner = original(&restarted, &draft, IDEM, "claim", &Value::Null);
            let refusal = stale.assert_refused(&restarted, &store, &draft).await;
            assert_eq!(original(&restarted, &draft, IDEM, "complete", &owner), true);
            refusal
        };
        let terminal = read(&store, &draft, clock(&restarted)).await;
        assert_eq!(terminal.state(), "completed");
        assert_eq!(
            terminal.value()["plan_digest"],
            draft.record.value()["plan_digest"]
        );
        assert_eq!(terminal.value()["stages"][0]["attempts"][0], *unknown);
        assert_eq!(
            terminal.value()["stages"][0]["attempts"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert_ne!(
            terminal.value()["stages"][0]["attempts"][1]["attempt_id"],
            unknown["attempt_id"]
        );
        assert_eq!(terminal.value()["budget"]["reserved"], ssx_json::json!(2));
        assert!(terminal.value()["budget"]["observed"].is_null());
        assert_eq!(
            inventory(&restarted)[&staged_keys.idem],
            admitted[&staged_keys.idem]
        );
        let terminal_inventory = inventory(&restarted);
        let archive = restarted.checkpoint();
        let restored = Store::start(&binary, Some(&archive));
        assert_eq!(inventory(&restored), terminal_inventory);
        let reverse = original(&restored, &draft, IDEM, "read", &Value::Null);
        assert_eq!(reverse["state"], "completed");
        assert_eq!(
            reverse["stages"][0]["attempts"].as_array().unwrap().len(),
            2
        );
        assert_eq!(
            reverse["stages"][0]["attempts"][0]["attempt_id"].as_str(),
            unknown["attempt_id"].as_str()
        );
        let peer = restored.native();
        let store = StagedStore::new(&peer);
        let RecordRead::Found(mapped) = store
            .find_by_idempotency(&tenant(), IDEM, now(clock(&restored)))
            .await
            .unwrap()
        else {
            panic!("native idempotent read lost operation");
        };
        assert_eq!(mapped, terminal);

        assert_eq!(
            redis::cmd("DEL")
                .arg(&staged_keys.index)
                .query::<u64>(&mut restored.connection())
                .unwrap(),
            1
        );
        let queued = Draft::new("index-rebuild", QUERY, clock(&restored));
        admit(
            &restored,
            &queued,
            "second-admission",
            !original_starts,
            Staged::Created,
        )
        .await;
        assert_eq!(
            score(&restored, &staged_keys.index, draft.record.id().as_str()),
            Some(draft.record.expires_at())
        );
        let queued_keys = queued.keys("second-admission");
        assert_eq!(
            redis::cmd("ZREM")
                .arg(keys::STAGED_READY)
                .arg(&queued_keys.record)
                .query::<u64>(&mut restored.connection())
                .unwrap(),
            1
        );
        if original_starts {
            let mut acknowledged = Vec::new();
            reconcile(&store, clock(&restored), &mut acknowledged).await;
            assert!(acknowledged.is_empty());
        } else {
            assert_eq!(
                original(&restored, &queued, IDEM, "repair", &Value::Null),
                true
            );
        }
        assert!(score(&restored, keys::STAGED_READY, &queued_keys.record).is_some());
        assert!(score(&restored, keys::STAGED_READY, &staged_keys.record).is_none());
        assert!(score(&restored, keys::STAGED_RUNNING, &staged_keys.record).is_none());
        let before_conflict = inventory(&restored);
        let collision = Draft::new("changed-plan", "different query", clock(&restored));
        for original_writer in [false, true] {
            admit(
                &restored,
                &collision,
                IDEM,
                original_writer,
                Staged::Conflict,
            )
            .await;
            admit(
                &restored,
                &draft,
                "different-idempotency-key",
                original_writer,
                Staged::Conflict,
            )
            .await;
        }
        assert_eq!(inventory(&restored), before_conflict);
        for slot in 2..32 {
            let id = format!("quota-slot-{slot}");
            let additional = Draft::new(&id, QUERY, clock(&restored));
            admit(&restored, &additional, &id, false, Staged::Created).await;
        }
        let full = inventory(&restored);
        let excess = Draft::new("quota-refused", QUERY, clock(&restored));
        for original_writer in [false, true] {
            admit(
                &restored,
                &excess,
                "quota-refused",
                original_writer,
                Staged::Quota,
            )
            .await;
            admit(&restored, &draft, IDEM, original_writer, Staged::Replay).await;
        }
        assert_eq!(inventory(&restored), full);
        assert_eq!(
            redis::cmd("ZCARD")
                .arg(&staged_keys.index)
                .query::<u64>(&mut restored.connection())
                .unwrap(),
            32
        );
        for key in [&staged_keys.record, &staged_keys.idem] {
            assert_eq!(full[key], terminal_inventory[key]);
        }
        let original_bytes = get(&restored, &staged_keys.record);
        let mut invalid = reverse;
        invalid["plan_digest"] = json!("0".repeat(64));
        let tampered = Store::start(&binary, Some(&archive));
        redis::cmd("SET")
            .arg(&staged_keys.record)
            .arg(serde_json::to_vec(&invalid).unwrap())
            .arg("KEEPTTL")
            .query::<()>(&mut tampered.connection())
            .unwrap();
        let peer = tampered.native();
        let tampered_store = StagedStore::new(&peer);
        assert!(
            tampered_store
                .read(&tenant(), &draft.record.id(), now(clock(&tampered)))
                .await
                .is_err()
        );
        assert_eq!(get(&restored, &staged_keys.record), original_bytes);
        println!(
            "G04_STAGED_PAIRED {}",
            json!({
                "original_first":original_starts, "checkpoint_sha256":sha256(&checkpoint),
                "terminal_checkpoint_sha256":sha256(&archive), "record_sha256":sha256(&original_bytes),
                "record_expiry_ms":full[&staged_keys.record].1, "idempotency_expiry_ms":full[&staged_keys.idem].1,
                "plan_digest":terminal.value()["plan_digest"].as_str().unwrap(),
                "interrupted_attempt_id":unknown["attempt_id"].as_str().unwrap(),
                "terminal_attempt_id":terminal.value()["stages"][0]["attempts"][1]["attempt_id"].as_str().unwrap(),
                "stale_settlements":stale_settlements,
                "controls":{"live_image_restored":true,"terminal_image_restored":true,"stale_save_refused":true,
                "exact_interrupted_history":true,"terminal_cross_read":true,"tenant_index_rebuilt":true,
                "ready_hint_rebuilt":true,"identity_collisions_refused":true,"quota_preserved":true,
                "tampered_plan_refused":true,"authoritative_images_unchanged":true},
                "index_members":32,"provider_calls":0
            })
        );
    }
}
