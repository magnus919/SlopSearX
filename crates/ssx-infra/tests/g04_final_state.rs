//! Private rollback of retained portal mutations and O01 observations.
#![cfg(unix)]

#[path = "support/g04_final_mutations.rs"]
mod mutations;
#[path = "support/g04_final_observations.rs"]
mod observations;
#[allow(dead_code)]
#[path = "support/g04_persistent_valkey.rs"]
mod persistence;

use persistence::{Binary, Store, checkpoint_hex, query, server_ms, sha256};
use serde_json::{Value, json};
use ssx_infra::valkey::keys;
use std::{
    collections::BTreeMap,
    future::{Future, poll_fn},
    panic::{AssertUnwindSafe, catch_unwind},
    pin::pin,
    sync::Barrier,
    task::Poll,
    time::Instant,
};

const OWNER: &str = "g04:final-state:owner";
const UNKNOWN_KEY: &str = "g04:uncertain-observation";
const MAX_KEYS: usize = 64;
const MAX_DUMP: usize = 65_536;
const RESEARCH_RECENT_RETENTION_MS: i64 = 86_400_000;

type Image = BTreeMap<String, (Vec<u8>, i64)>;

fn read_image(store: &Store<'_>) -> Image {
    let mut connection = store.connection();
    let count: usize = query(&mut connection, "DBSIZE");
    assert!(count <= MAX_KEYS);
    let keys: Vec<String> = redis::cmd("KEYS").arg("*").query(&mut connection).unwrap();
    let rows: Image = keys
        .into_iter()
        .map(|key| {
            assert!(key.len() <= 1024);
            let raw: Vec<u8> = redis::cmd("DUMP").arg(&key).query(&mut connection).unwrap();
            let deadline: i64 = redis::cmd("PEXPIRETIME")
                .arg(&key)
                .query(&mut connection)
                .unwrap();
            assert!(!raw.is_empty() && raw.len() <= MAX_DUMP && deadline != -2);
            (key, (raw, deadline))
        })
        .collect();
    assert_eq!(rows.len(), count);
    rows
}

fn image_digest(image: &Image) -> String {
    sha256(&serde_json::to_vec(image).unwrap())
}

fn exact_set(store: &Store<'_>, key: &str, value: &str) {
    let state: String = redis::cmd("SET")
        .arg(key)
        .arg(value)
        .arg("NX")
        .query(&mut store.connection())
        .unwrap();
    assert_eq!(state, "OK");
}

fn get(store: &Store<'_>, key: &str) -> String {
    redis::cmd("GET")
        .arg(key)
        .query(&mut store.connection())
        .unwrap()
}

fn timestamp(store: &Store<'_>, key: &str, deadline: i64) {
    let changed: bool = redis::cmd("PEXPIREAT")
        .arg(key)
        .arg(deadline)
        .query(&mut store.connection())
        .unwrap();
    assert!(changed);
}

// Rehearsal ownership only. This compares the entire bounded fixture image
// and preserves the inspected bytes/absolute expiry of every state record.
const CHANGE_OWNER: &str = r#"
if redis.call('GET',KEYS[1])~=ARGV[1] then return 'owner' end
if redis.call('DBSIZE')~=#KEYS or #KEYS>64 then return 'inventory' end
for i=2,#KEYS do
    local at=(i-2)*2+3
    if redis.call('DUMP',KEYS[i])~=ARGV[at]
        or redis.call('PEXPIRETIME',KEYS[i])~=tonumber(ARGV[at+1]) then
        return 'changed'
    end
end
redis.call('SET',KEYS[1],ARGV[2])
return 'changed_owner'
"#;

fn transition(
    connection: &mut redis::Connection,
    expected: &str,
    replacement: &str,
    image: &Image,
) -> String {
    assert!(image.contains_key(OWNER) && image.len() <= MAX_KEYS);
    let mut cmd = redis::cmd("EVAL");
    cmd.arg(CHANGE_OWNER).arg(image.len()).arg(OWNER);
    for key in image.keys().filter(|key| key.as_str() != OWNER) {
        cmd.arg(key);
    }
    cmd.arg(expected).arg(replacement);
    for (key, (raw, deadline)) in image {
        if key != OWNER {
            cmd.arg(raw).arg(deadline);
        }
    }
    cmd.query(connection).unwrap()
}

fn elapsed(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_micros()).unwrap().max(1)
}

fn preserved(before: &Image, after: &Image) {
    for (key, value) in before {
        if key != OWNER {
            assert_eq!(after.get(key), Some(value), "{key}");
        }
    }
}

fn select(image: &Image, predicate: impl Fn(&str) -> bool) -> Vec<&str> {
    image
        .keys()
        .map(String::as_str)
        .filter(|key| predicate(key))
        .collect()
}

fn protected_receipts(image: &Image) -> Value {
    let legacy = select(image, |key| key.starts_with("portal:mutation:v1:"));
    let outer = select(image, |key| {
        key.starts_with("portal:native:v1:") && key.contains(":mutation:")
    });
    let search = select(image, |key| {
        key.starts_with("mcp:browser-research-action:v1:")
    });
    let ack = select(image, |key| key.starts_with("portal:saved-ack:v1:"));
    let composition = select(image, |key| key.starts_with("mcp:idem-v2:"));
    assert_eq!(composition.len(), 1);
    assert_eq!(legacy.len(), 2);
    assert_eq!(outer.len(), 2);
    assert_eq!(search.len(), 1);
    assert_eq!(ack.len(), 1);
    json!({
        "legacy_mutations":legacy.iter().map(|key| image[*key].1).collect::<Vec<_>>(),
        "native_outer_mutations":outer.iter().map(|key| image[*key].1).collect::<Vec<_>>(),
        "native_research_receipt_ms":image[search[0]].1,
        "native_saved_ack_receipt_ms":image[ack[0]].1,
        "native_staged_composition_alias_ms":image[composition[0]].1
    })
}

fn ready_scores(store: &Store<'_>, key: &str) -> BTreeMap<String, f64> {
    redis::cmd("ZRANGE")
        .arg(key)
        .arg(0)
        .arg(-1)
        .arg("WITHSCORES")
        .query::<Vec<(String, f64)>>(&mut store.connection())
        .unwrap()
        .into_iter()
        .collect()
}

fn unchanged_replay_records(image: &Image, recent: &str, ready: &str) -> Image {
    image
        .iter()
        .filter(|(key, _)| key.as_str() != recent && key.as_str() != ready)
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

fn valid_ready_refresh(
    before: &BTreeMap<String, f64>,
    after: &BTreeMap<String, f64>,
    composed: &str,
    start_ms: i64,
    finish_ms: i64,
) -> bool {
    before.len() == after.len()
        && before
            .get(composed)
            .zip(after.get(composed))
            .is_some_and(|(old, new)| {
                new >= old && (start_ms as f64..(finish_ms + 1) as f64).contains(&(new * 1000.0))
            })
        && before
            .iter()
            .all(|(key, score)| key == composed || after.get(key) == Some(score))
}

async fn composition_replay_evidence(
    store: &Store<'_>,
    before: &Image,
    commands: &mutations::Commands,
    compose_id: &str,
    legacy_mutation: &str,
) -> (Image, String, String, Value) {
    let recent = keys::research_recent(&mutations::tenant());
    let ready = keys::research_ready(&mutations::tenant());
    let before_scores = ready_scores(store, &ready);
    let start = server_ms(&mut store.connection());
    mutations::replay_composition(store, commands).await;
    let finish = server_ms(&mut store.connection());
    let after = read_image(store);
    let after_scores = ready_scores(store, &ready);
    let protected_before = unchanged_replay_records(before, &recent, &ready);
    let protected_after = unchanged_replay_records(&after, &recent, &ready);
    assert_eq!(
        protected_after, protected_before,
        "composition replay changed durable or unrelated state"
    );
    assert_eq!(after.len(), before.len());
    assert_eq!(
        before[&recent].0, after[&recent].0,
        "recent membership or score changed"
    );
    let recent_before = before[&recent].1;
    let recent_after = after[&recent].1;
    assert!(recent_before > 0 && recent_after >= recent_before);
    assert!(
        (start + RESEARCH_RECENT_RETENTION_MS..=finish + RESEARCH_RECENT_RETENTION_MS)
            .contains(&recent_after)
    );
    assert_eq!((before[&ready].1, after[&ready].1), (-1, -1));
    assert!(valid_ready_refresh(
        &before_scores,
        &after_scores,
        compose_id,
        start,
        finish
    ));

    // The two exceptions are tied to the admitted composition. A changed
    // score for another job or a changed durable deadline still fails.
    let mut unrelated = after_scores.clone();
    let other = before_scores
        .keys()
        .find(|id| id.as_str() != compose_id)
        .unwrap();
    *unrelated.get_mut(other).unwrap() += 1.0;
    assert!(!valid_ready_refresh(
        &before_scores,
        &unrelated,
        compose_id,
        start,
        finish
    ));
    let mut altered = after.clone();
    altered.get_mut(legacy_mutation).unwrap().1 += 1;
    assert_ne!(
        unchanged_replay_records(&altered, &recent, &ready),
        protected_before
    );

    let evidence = json!({
        "start_ms":start,"finish_ms":finish,
        "recent_deadline_before_ms":recent_before,"recent_deadline_after_ms":recent_after,
        "recent_dump_sha256_before":sha256(&before[&recent].0),
        "recent_dump_sha256_after":sha256(&after[&recent].0),
        "ready_members_before":before_scores,
        "ready_members_after":after_scores,
        "ready_deadline_before_ms":before[&ready].1,
        "ready_deadline_after_ms":after[&ready].1,
        "composed_job_id":compose_id
    });
    (
        after,
        image_digest(&protected_before),
        image_digest(&protected_after),
        evidence,
    )
}

// Complete sibling checks on this disposable store even if one fixture fails.
// The panic hook prints the exact failure, and the combined case still fails.
async fn fixture_branch<T>(label: &str, future: impl Future<Output = T>) -> Result<T, String> {
    let mut future = pin!(future);
    poll_fn(
        |context| match catch_unwind(AssertUnwindSafe(|| future.as_mut().poll(context))) {
            Ok(Poll::Ready(value)) => Poll::Ready(Ok(value)),
            Ok(Poll::Pending) => Poll::Pending,
            Err(_) => Poll::Ready(Err(format!("{label} failed; see the fixture panic above"))),
        },
    )
    .await
}

#[tokio::test]
#[ignore = "run the G04 gate with pinned private Valkey and denied egress"]
async fn g04_final_state_handoff() {
    let binary = Binary::pinned();
    let mut source = Store::start(&binary, None);
    exact_set(&source, OWNER, "legacy:1");
    let legacy_mutations = mutations::seed_legacy(&source);
    let legacy_observations = observations::seed_legacy(&source);
    let old_image = read_image(&source);
    assert_eq!(old_image.len(), 5);
    let old_started = Instant::now();
    let old_checkpoint = source.checkpoint();
    let old_backup = elapsed(old_started);
    assert_eq!(
        transition(&mut source.connection(), "legacy:1", "native:2", &old_image),
        "changed_owner"
    );

    let (admission, observations) = tokio::join!(
        mutations::admit(&source),
        fixture_branch(
            "O01 telemetry admission and interruption",
            observations::exercise(&source, &binary)
        )
    );
    let (commands, native_observations) = match (admission, observations) {
        (Ok(commands), Ok(observations)) => (commands, observations),
        (commands, observations) => panic!(
            "G04 fixture failures: {}",
            commands
                .err()
                .into_iter()
                .chain(observations.err())
                .collect::<Vec<_>>()
                .join("; ")
        ),
    };
    let _ = mutations::verify_record(&source).await;
    let written = read_image(&source);
    preserved(&old_image, &written);
    let receipts = protected_receipts(&written);
    assert!(written.contains_key(UNKNOWN_KEY));
    let earliest = server_ms(&mut source.connection());
    for key in select(&written, |key| {
        key.starts_with("portal:mutation:v1:")
            || key.contains(":mutation:")
            || key.starts_with("mcp:browser-research-action:v1:")
            || key.starts_with("portal:saved-ack:v1:")
            || key.starts_with("mcp:idem-v2:")
    }) {
        assert!(written[key].1 > earliest, "{key}");
    }

    exact_set(&source, "g04:unknown-fixture-key", "refuse extra keys");
    let unexpected = read_image(&source);
    assert_eq!(
        transition(&mut source.connection(), "native:2", "hold:3", &written),
        "inventory"
    );
    assert_eq!(read_image(&source), unexpected);
    assert!(
        redis::cmd("DEL")
            .arg("g04:unknown-fixture-key")
            .query::<bool>(&mut source.connection())
            .unwrap()
    );
    let key = legacy_mutations["records"][0]["key"].as_str().unwrap();
    let original_deadline = written[key].1;
    timestamp(&source, key, original_deadline + 1000);
    let drifted = read_image(&source);
    assert_eq!(
        transition(&mut source.connection(), "native:2", "hold:3", &written),
        "changed"
    );
    assert_eq!(read_image(&source), drifted);
    timestamp(&source, key, original_deadline);
    assert_eq!(read_image(&source), written);
    assert_eq!(
        transition(&mut source.connection(), "native:2", "hold:3", &written),
        "changed_owner"
    );
    let held = read_image(&source);
    preserved(&written, &held);

    let backup_started = Instant::now();
    let backup = source.checkpoint();
    let backup_us = elapsed(backup_started);
    let old_run = source.run_id();
    source.stop();
    let restart_started = Instant::now();
    source.launch();
    let restart_us = elapsed(restart_started);
    assert_ne!(old_run, source.run_id());
    assert_eq!(read_image(&source), held);
    source.stop();

    let obsolete = Store::start(&binary, Some(&old_checkpoint));
    assert_eq!(read_image(&obsolete), old_image);
    assert_eq!(
        transition(&mut obsolete.connection(), "hold:3", "native:a", &held),
        "owner"
    );
    assert_eq!(read_image(&obsolete), old_image);
    drop(obsolete);

    let restore_started = Instant::now();
    let restored = Store::start(&binary, Some(&backup));
    let restore_us = elapsed(restore_started);
    let restored_held = read_image(&restored);
    assert_eq!(restored_held, held);
    let candidates = ["native:a", "native:b"];
    let mut clients = candidates.map(|name| (name, restored.connection()));
    let barrier = Barrier::new(candidates.len());
    let results = std::thread::scope(|scope| {
        let [one, two] = &mut clients;
        let first = scope.spawn(|| {
            barrier.wait();
            transition(&mut one.1, "hold:3", one.0, &held)
        });
        let second = scope.spawn(|| {
            barrier.wait();
            transition(&mut two.1, "hold:3", two.0, &held)
        });
        [first.join().unwrap(), second.join().unwrap()]
    });
    let wins = results
        .iter()
        .filter(|result| result.as_str() == "changed_owner")
        .count();
    assert_eq!(wins, 1);
    assert_eq!(
        results
            .iter()
            .filter(|result| result.as_str() == "owner")
            .count(),
        1
    );
    let winner = results
        .iter()
        .position(|result| result == "changed_owner")
        .unwrap();
    assert_eq!(get(&restored, OWNER), candidates[winner]);
    let ready = read_image(&restored);
    preserved(&held, &ready);
    assert_eq!(ready.len(), held.len());

    let compose_id = mutations::verify_record(&restored).await;
    mutations::replay_unchanged(&restored, &commands).await;
    assert_eq!(
        read_image(&restored),
        ready,
        "cancel, acknowledgement and denials changed retained state"
    );
    let (after_replay, before_replay_sha, after_replay_sha, derived_indexes) =
        composition_replay_evidence(&restored, &ready, &commands, &compose_id, key).await;
    mutations::deny_changed_composition(&restored, &commands).await;
    assert_eq!(mutations::verify_record(&restored).await, compose_id);
    assert_eq!(
        read_image(&restored),
        after_replay,
        "changed composition mutated the store"
    );
    assert_eq!(protected_receipts(&after_replay), receipts);

    println!(
        "G04_FINAL_STATE {}",
        json!({
            "schema":"g04-private-final-state/1",
            "restored_inventory_rows":held.len(),
            "pre_owner_inventory_sha256":image_digest(&held),
            "restored_inventory_sha256":image_digest(&restored_held),
            "before_replay_sha256":before_replay_sha,
            "after_replay_sha256":after_replay_sha,
            "replay_comparison_scope":"excluding_two_verified_derived_indexes",
            "composition_index_refresh":derived_indexes,
            "controller_winners":wins,
            "charged_unknown_research_attempts":1,
            "action_replays":["research_cancel","saved_ack","staged_compose"],
            "legacy_checkpoint":{"sha256":sha256(&old_checkpoint),"backup_us":old_backup},
            "rollback_checkpoint":{
                "sha256":sha256(&backup),"backup_us":backup_us, "restart_us":restart_us,"restore_us":restore_us
            },
            "receipt_deadlines":receipts,
            "observations":native_observations,
            "original_reader_input":{
                "portal_mutations":legacy_mutations,
                "observations":legacy_observations,
                "rollback_checkpoint":{"checkpoint_hex":checkpoint_hex(&backup),"checkpoint_sha256":sha256(&backup)}
            },
            "controls":["extra_key_refused","changed_deadline_refused","restart_preserves_hold",
                "pre_handoff_checkpoint_refused","single_restored_owner","native_pending_guard_blocked",
                "done_guard_replays","changed_guard_digest_denied","fenced_finishing","changed_action_denied","tenant_bound_denial",
                "unchanged_retained_bytes_and_deadlines","bounded_composition_index_refresh",
                "unexpected_index_and_durable_changes_rejected","unknown_telemetry_write_not_retried","second_telemetry_connection_detected",
            "caller_cancelled_substitution_detected",
                "stream_ids_and_counts_preserved","redacted_native_observations","missing_stats_absent"],
            "legacy_reader_executed":false,
            "production_fencing_tested":false,
            "external_provider_calls":0,
        })
    );
}
