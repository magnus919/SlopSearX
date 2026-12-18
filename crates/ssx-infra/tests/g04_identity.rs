//! Synthetic OAuth/browser handoff with a disposable Unix-socket store.
#![cfg(unix)]

#[path = "support/g04_identity_legacy.rs"]
mod legacy;
#[path = "support/g04_identity_native.rs"]
mod native;
#[allow(dead_code)]
#[path = "support/g04_persistent_valkey.rs"]
mod persistence;

use persistence::{Binary, Store, checkpoint_hex, query, server_ms, sha256};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    os::unix::fs::FileTypeExt as _,
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

const OWNER: &str = "g04:identity:owner";
const LEGACY_OUTCOME: &str = "g04:identity:legacy-outcome";
const NATIVE_OUTCOME: &str = "g04:identity:native-outcome";
const UNKNOWN: &str = "portal:session:v1:g04-unattributed-fixture";
const MAX_KEYS: usize = 32;

type Image = BTreeMap<String, (Vec<u8>, i64)>;

fn image(store: &Store<'_>) -> Image {
    let mut connection = store.connection();
    let count: usize = query(&mut connection, "DBSIZE");
    assert!(count <= MAX_KEYS, "private fixture inventory bound");
    let keys: Vec<String> = redis::cmd("KEYS").arg("*").query(&mut connection).unwrap();
    keys.into_iter()
        .filter_map(|key| {
            let raw: Option<Vec<u8>> = redis::cmd("DUMP").arg(&key).query(&mut connection).unwrap();
            let deadline: i64 = redis::cmd("PEXPIRETIME")
                .arg(&key)
                .query(&mut connection)
                .unwrap();
            assert!(key.len() <= 1024 && raw.as_ref().is_none_or(|v| v.len() <= 65_536));
            raw.filter(|_| deadline != -2)
                .map(|raw| (key, (raw, deadline)))
        })
        .collect()
}

fn set_fixture(store: &Store<'_>, key: &str, value: &str) {
    let result: String = redis::cmd("SET")
        .arg(key)
        .arg(value)
        .arg("NX")
        .query(&mut store.connection())
        .unwrap();
    assert_eq!(result, "OK");
}

fn owner(store: &Store<'_>) -> String {
    redis::cmd("GET")
        .arg(OWNER)
        .query(&mut store.connection())
        .unwrap()
}

fn deadline(store: &Store<'_>, key: &str) -> i64 {
    redis::cmd("PEXPIRETIME")
        .arg(key)
        .query(&mut store.connection())
        .unwrap()
}

async fn expires(store: &Store<'_>, key: &str) {
    let until = Instant::now() + Duration::from_secs(8);
    loop {
        let current = deadline(store, key);
        if current == -2 {
            break;
        }
        assert!(
            current > 0 && Instant::now() < until,
            "owned quota did not expire"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

const DRAIN: &str = r#"
local observed=redis.call('GET',KEYS[1])
if observed~=ARGV[1] then return 'owner' end
if redis.call('DBSIZE')~=#KEYS or #KEYS>32 then return 'inventory' end
for i=2,#KEYS do
    local at=(i-2)*3+3
    if redis.call('DUMP',KEYS[i])~=ARGV[at]
        or redis.call('PEXPIRETIME',KEYS[i])~=tonumber(ARGV[at+1]) then
        return 'changed'
    end
    if ARGV[at+2]=='retire' and tonumber(ARGV[at+1])<=0 then
        return 'persistent'
    end
end
for i=2,#KEYS do
    if ARGV[(i-2)*3+5]=='retire' then redis.call('DEL',KEYS[i]) end
end
redis.call('SET',KEYS[1],ARGV[2])
return 'drained'
"#;

// Every value and absolute deadline, including retained evidence, must
// still match the exact private fixture inventory at the atomic write.
fn drain(
    store: &Store<'_>,
    held: &str,
    next: &str,
    before: &Image,
    retire: &BTreeSet<String>,
) -> String {
    assert!(
        retire
            .iter()
            .all(|key| key != OWNER && before.contains_key(key))
    );
    let mut cmd = redis::cmd("EVAL");
    cmd.arg(DRAIN).arg(before.len()).arg(OWNER);
    for key in before.keys().filter(|key| key.as_str() != OWNER) {
        cmd.arg(key);
    }
    cmd.arg(held).arg(next);
    for (key, (raw, at)) in before.iter().filter(|(key, _)| key.as_str() != OWNER) {
        cmd.arg(raw).arg(at).arg(if retire.contains(key) {
            "retire"
        } else {
            "retain"
        });
    }
    cmd.query(&mut store.connection()).unwrap()
}

const CLAIM: &str = r#"
if redis.call('GET',KEYS[1])~=ARGV[1] then return 0 end
redis.call('SET',KEYS[1],ARGV[2])
return 1
"#;

fn claim(connection: &mut redis::Connection, expected: &str, next: &str) -> bool {
    redis::cmd("EVAL")
        .arg(CLAIM)
        .arg(1)
        .arg(OWNER)
        .arg(expected)
        .arg(next)
        .query(connection)
        .unwrap()
}

fn claim_child(store: &Store<'_>, next: &str) -> Child {
    Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "g04_identity_claim_child",
            "--ignored",
            "--show-output",
        ])
        .env("SSX_G04_FIXTURE_SOCKET", store.socket())
        .env("SSX_G04_FIXTURE_CANDIDATE", next)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

fn finish_claim(process: Child) -> bool {
    let output = process.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "fixture child failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    let result: Vec<_> = stdout
        .lines()
        .filter_map(|line| line.strip_prefix("G04_CLAIMED "))
        .collect();
    match result.as_slice() {
        ["true"] => true,
        ["false"] => false,
        _ => panic!("missing or repeated native owner result"),
    }
}

#[test]
#[ignore = "spawned by the G04 identity rehearsal only"]
fn g04_identity_claim_child() {
    let root = PathBuf::from(std::env::var_os("SLOPSEARX_TEST_TEMP_ROOT").unwrap())
        .canonicalize()
        .unwrap();
    let socket = PathBuf::from(std::env::var_os("SSX_G04_FIXTURE_SOCKET").unwrap());
    let directory = socket.parent().unwrap();
    assert!(socket.is_absolute() && socket.file_name().unwrap() == "s.sock");
    assert_eq!(directory.parent().unwrap(), root);
    assert!(
        directory
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("g4-")
    );
    assert_eq!(socket.canonicalize().unwrap(), socket);
    assert!(
        std::fs::symlink_metadata(&socket)
            .unwrap()
            .file_type()
            .is_socket()
    );
    let next = std::env::var("SSX_G04_FIXTURE_CANDIDATE").unwrap();
    assert!(matches!(next.as_str(), "native:a" | "native:b"));
    let mut connection = redis::Client::open(format!("unix://{}", socket.display()))
        .unwrap()
        .get_connection_with_timeout(Duration::from_millis(300))
        .unwrap();
    let owner: String = redis::cmd("GET").arg(OWNER).query(&mut connection).unwrap();
    assert_eq!(owner, "drained:2");
    let ready: String = redis::cmd("SET")
        .arg(format!("g04:identity:ready:{next}"))
        .arg("ready")
        .arg("NX")
        .arg("EX")
        .arg(10)
        .query(&mut connection)
        .unwrap();
    assert_eq!(ready, "OK");
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        let go: Option<String> = redis::cmd("GET")
            .arg("g04:identity:race-go")
            .query(&mut connection)
            .unwrap();
        if go.as_deref() == Some("go") {
            break;
        }
        assert!(
            Instant::now() < until,
            "fixture controller start barrier timed out"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    println!("G04_CLAIMED {}", claim(&mut connection, "drained:2", &next));
}

fn absent(store: &Store<'_>, keys: &BTreeSet<String>) {
    assert!(keys.iter().all(|key| deadline(store, key) == -2));
}

fn check_scope(before: &Image, retiring: &BTreeSet<String>, retained: &[&str]) {
    let expected: BTreeSet<&str> = retiring
        .iter()
        .map(String::as_str)
        .chain(retained.iter().copied())
        .chain([OWNER])
        .collect();
    assert_eq!(
        before.keys().map(String::as_str).collect::<BTreeSet<_>>(),
        expected
    );
}

fn unchanged(before: &Image, after: &Image, keys: &[&str]) {
    for key in keys {
        assert_eq!(before[*key], after[*key]);
    }
}

fn elapsed_us(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_micros()).unwrap().max(1)
}

#[tokio::test]
#[ignore = "run the G04 gate with pinned private Valkey"]
async fn g04_identity_handoff_restart_and_rollback() {
    let binary = Binary::pinned();
    let mut source = Store::start(&binary, None);
    set_fixture(&source, OWNER, "legacy:1");
    set_fixture(
        &source,
        LEGACY_OUTCOME,
        "synthetic completed outcome retained",
    );
    let legacy = legacy::Legacy::seed(&source, false).unwrap();
    let legacy_keys = &legacy.keys;
    let legacy_audit = legacy.audit.as_str();
    let legacy_quota = legacy.quota.as_str();
    assert_eq!(legacy_keys.len(), 6);
    let legacy_quota_deadline = deadline(&source, legacy_quota);
    assert!(legacy_quota_deadline > 0);
    assert!(!claim(&mut source.connection(), "drained:2", "native:a"));
    native::denies_legacy(&source, &legacy.handles()).await;

    assert!(claim(&mut source.connection(), "legacy:1", "hold:2"));
    expires(&source, legacy_quota).await;
    let held = image(&source);
    let legacy_reader_input = legacy.reader_input(&source);
    check_scope(&held, legacy_keys, &[legacy_audit, LEGACY_OUTCOME]);
    let start = Instant::now();
    let old_checkpoint = source.checkpoint();
    let held_backup_us = elapsed_us(start);
    let run_id = source.run_id();
    let start = Instant::now();
    source.stop();
    source.launch();
    let held_restart_us = elapsed_us(start);
    assert_ne!(source.run_id(), run_id);
    assert_eq!(image(&source), held);
    assert!(!claim(&mut source.connection(), "drained:2", "native:a"));
    assert!(!claim(&mut source.connection(), "legacy:1", "hold:2"));

    set_fixture(&source, UNKNOWN, "unattributed test identity");
    let bad = image(&source);
    assert_eq!(
        drain(&source, "hold:2", "drained:2", &held, legacy_keys),
        "inventory"
    );
    assert_eq!(image(&source), bad);
    assert_eq!(
        redis::cmd("DEL")
            .arg(UNKNOWN)
            .query::<u64>(&mut source.connection())
            .unwrap(),
        1
    );
    let stale_key = legacy_keys.first().unwrap();
    let at = held[stale_key].1;
    assert!(at > server_ms(&mut source.connection()));
    assert_eq!(
        redis::cmd("PEXPIREAT")
            .arg(stale_key)
            .arg(at + 1000)
            .query::<u64>(&mut source.connection())
            .unwrap(),
        1
    );
    let extended = image(&source);
    assert_eq!(
        drain(&source, "hold:2", "drained:2", &held, legacy_keys),
        "changed"
    );
    assert_eq!(image(&source), extended);
    assert_eq!(
        redis::cmd("PERSIST")
            .arg(stale_key)
            .query::<u64>(&mut source.connection())
            .unwrap(),
        1
    );
    let persistent = image(&source);
    assert_eq!(
        drain(&source, "hold:2", "drained:2", &persistent, legacy_keys),
        "persistent"
    );
    assert_eq!(image(&source), persistent);
    assert_eq!(
        redis::cmd("PEXPIREAT")
            .arg(stale_key)
            .arg(at)
            .query::<u64>(&mut source.connection())
            .unwrap(),
        1
    );
    assert_eq!(image(&source), held);
    assert_eq!(
        drain(&source, "hold:2", "drained:2", &held, legacy_keys),
        "drained"
    );
    let drained = image(&source);
    check_scope(&drained, &BTreeSet::new(), &[legacy_audit, LEGACY_OUTCOME]);
    unchanged(&held, &drained, &[legacy_audit, LEGACY_OUTCOME]);
    absent(&source, legacy_keys);

    let candidates = ["native:a", "native:b"];
    let claimants = candidates.map(|next| claim_child(&source, next));
    let ready = candidates.map(|next| format!("g04:identity:ready:{next}"));
    let until = Instant::now() + Duration::from_secs(4);
    while !ready.iter().all(|key| deadline(&source, key) > 0) {
        assert!(
            Instant::now() < until,
            "independent contenders did not reach the start barrier"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(owner(&source), "drained:2");
    set_fixture(&source, "g04:identity:race-go", "go");
    let wins = claimants.map(finish_claim);
    assert_eq!(
        redis::cmd("DEL")
            .arg(&ready)
            .arg("g04:identity:race-go")
            .query::<u64>(&mut source.connection())
            .unwrap(),
        3
    );
    let promotion_winners = wins.into_iter().filter(|won| *won).count();
    assert_eq!(promotion_winners, 1);
    let winning_child = wins.iter().position(|won| *won).unwrap();
    let active_owner = owner(&source);
    assert_eq!(active_owner, candidates[winning_child]);
    let no_legacy_writes = image(&source);
    assert!(legacy::Legacy::seed(&source, false).is_none());
    assert_eq!(image(&source), no_legacy_writes);
    assert!(!claim(&mut source.connection(), "drained:2", "native:a"));
    let native = native::exercise(&source).await;
    absent(&source, legacy_keys);
    set_fixture(
        &source,
        NATIVE_OUTCOME,
        "synthetic native outcome retained across rollback",
    );
    assert!(!claim(&mut source.connection(), "drained:4", "legacy:5"));
    assert!(claim(&mut source.connection(), &active_owner, "hold:4"));

    expires(&source, &native.quota_key).await;
    let native_held = image(&source);
    let mut audits = native_held
        .keys()
        .filter(|key| key.starts_with(&format!("{}:", native.audit_prefix)));
    let native_audit = audits.next().unwrap();
    assert!(audits.next().is_none());
    let preserved = [
        legacy_audit,
        native_audit.as_str(),
        LEGACY_OUTCOME,
        NATIVE_OUTCOME,
    ];
    let native_keys = native.keys();
    check_scope(&native_held, &native_keys, &preserved);
    assert_eq!(
        drain(&source, "hold:4", "drained:4", &native_held, &native_keys),
        "drained"
    );
    let final_image = image(&source);
    check_scope(&final_image, &BTreeSet::new(), &preserved);
    unchanged(&native_held, &final_image, &preserved);
    unchanged(&held, &final_image, &[legacy_audit, LEGACY_OUTCOME]);

    // A pre-drain copy still contains the credential bytes. Its generation
    // is ineligible for rollback even if its absolute TTLs have not elapsed.
    let obsolete = Store::start(&binary, Some(&old_checkpoint));
    assert_eq!(owner(&obsolete), "hold:2");
    assert_eq!(image(&obsolete), held);
    assert!(!claim(&mut obsolete.connection(), "drained:4", "legacy:5"));

    let start = Instant::now();
    drop(obsolete);
    let rollback_checkpoint = source.checkpoint();
    let rollback_backup_us = elapsed_us(start);
    source.stop();
    let start = Instant::now();
    let restored = Store::start(&binary, Some(&rollback_checkpoint));
    let rollback_restore_us = elapsed_us(start);
    let restored_image = image(&restored);
    assert_eq!(restored_image, final_image);
    assert!(claim(&mut restored.connection(), "drained:4", "legacy:5"));
    assert!(!claim(&mut restored.connection(), "drained:4", "legacy:5"));
    absent(&restored, legacy_keys);
    native.denies_after_rollback(&restored).await;
    let fresh = legacy::Legacy::seed(&restored, true).unwrap();
    assert_ne!(fresh.handle, legacy.handle);
    assert_ne!(fresh.transaction, legacy.transaction);
    absent(&restored, legacy_keys);
    let fresh_reader_input = fresh.reader_input(&restored);
    unchanged(&final_image, &image(&restored), &preserved);

    println!(
        "G04_IDENTITY {}",
        json!({
            "schema":"g04-private-identity-handoff/1",
            "legacy_retired":legacy_keys.len(),
            "native_retired":native_keys.len(),
            "independent_promotion_winners":promotion_winners,
            "old_checkpoint":{"sha256":sha256(&old_checkpoint),"elapsed_us":held_backup_us,"restart_us":held_restart_us},
            "rollback_checkpoint":{"sha256":sha256(&rollback_checkpoint),"elapsed_us":rollback_backup_us,"restore_us":rollback_restore_us},
            "legacy_audit_deadline_ms":held[legacy_audit].1,
            "native_audit_deadline_ms":native_held[native_audit].1,
            "legacy_quota_deadline_ms":legacy_quota_deadline,
            "native_quota_deadline_ms":native.quota_deadline,
            "retained_before_restore_sha256":sha256(&serde_json::to_vec(&final_image).unwrap()),
            "retained_after_restore_sha256":sha256(&serde_json::to_vec(&restored_image).unwrap()),
            "old_generation_refused":true,
            "legacy_reader_executed":false,
            "legacy_reader_input":{
                "legacy":legacy_reader_input,
                "native_handles":native.original_reader_probe(),
                "fresh_legacy":fresh_reader_input,
                "rollback_checkpoint":{
                    "checkpoint_hex":checkpoint_hex(&rollback_checkpoint),
                    "checkpoint_sha256":sha256(&rollback_checkpoint)
                },
            },
            "opaque_outcomes_retained":2,
            "fresh_legacy_fixture_seeded":true,
            "external_provider_calls":0,
            "full_oidc_login_tested":false,
            "production_fencing_tested":false,
            "controls":[
                "abandoned_hold_restart",
                "unexpected_key",
                "changed_absolute_deadline",
                "persistent_credential",
                "simultaneous_controller_claims",
                "stopped_fixture_writer_denied",
                "oauth_atomic_redeem_rotate_revoke",
                "credential_deadlines_enforced",
                "portal_oidc_consume_replay",
                "portal_membership_revision_revocation",
                "both_quota_windows_expired",
                "predrain_checkpoint_refused",
                "rollback_denies_old_and_native_handles",
                "audit_and_completed_outcomes_unchanged"
            ]
        })
    );
}
