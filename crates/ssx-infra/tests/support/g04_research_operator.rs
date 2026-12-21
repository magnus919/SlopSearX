//! Process-level qualification of the installed-command shape, using only private state.
#[path = "g04_research_aliases.rs"]
mod aliases;
#[path = "g04_mixed_operator.rs"]
mod mixed;
#[path = "g04_persistent_valkey.rs"]
mod persistent;
#[path = "g04_workflow_operator.rs"]
mod workflows;

use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use nix::{
    fcntl::{FcntlArg, OFlag, fcntl},
    unistd::pipe,
};
use persistent::{Binary, Store};
use std::{
    collections::BTreeSet,
    fs::{DirBuilder, File, OpenOptions},
    io::{ErrorKind, Write as _},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::PathBuf,
    process::{Command as Process, Output},
    thread,
    time::Instant,
};

const CASE_TENANT: &str = "g04-operator-second";
const LEGACY_ONLY: &str = "legacy.rdb";
const LATEST: &str = "latest.rdb";
const SOURCE_CAPSULE: &str = "latest.capsule";
const ROLLBACK: &str = "rollback.capsule";

struct Workspace(PathBuf);

impl Workspace {
    fn new() -> Self {
        let base = PathBuf::from(std::env::var_os("SLOPSEARX_TEST_TEMP_ROOT").unwrap());
        let mut nonce = [0_u8; 5];
        aws_lc_rs::rand::fill(&mut nonce).unwrap();
        let path = base.join(format!("wo-{}", persistent::checkpoint_hex(&nonce)));
        DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }

    fn read(&self, name: &str) -> Vec<u8> {
        fs::read(self.0.join(name)).unwrap()
    }

    fn sha(&self, name: &str) -> String {
        hash(&self.read(name))
    }

    fn write(&self, name: &str, data: &[u8]) {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(self.0.join(name))
            .unwrap()
            .write_all(data)
            .unwrap();
    }

    fn cmd(&self, action: &str, input: &str, rest: &[&str]) -> Process {
        self.cmd_with_valkey(
            action,
            input,
            rest,
            Path::new(&std::env::var_os("SLOPSEARX_TEST_VALKEY_SERVER").unwrap()),
            &std::env::var("SLOPSEARX_TEST_VALKEY_SERVER_SHA256").unwrap(),
        )
    }

    fn cmd_with_valkey(
        &self,
        action: &str,
        input: &str,
        rest: &[&str],
        valkey: &Path,
        digest: &str,
    ) -> Process {
        let (profile, action) = action
            .split_once(':')
            .map_or((None, action), |(profile, action)| (Some(profile), action));
        let mut process = Process::new(env!("CARGO_BIN_EXE_ssx-state-migrate"));
        process
            .env_clear()
            // Prove the native command ignores ambient application endpoint defaults.
            .env("VALKEY_URL", "redis://127.0.0.1:1")
            .args(profile)
            .arg(action)
            .arg(&self.0)
            .arg(valkey)
            .arg(digest)
            .arg(input)
            .arg(self.sha(input))
            .args(rest);
        process
    }

    fn run(&self, action: &str, input: &str, rest: &[&str]) -> serde_json::Value {
        let output = self.cmd(action, input, rest).output().unwrap();
        assert!(
            output.status.success(),
            "{action} on {input}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        success(output)
    }

    fn refused(&self, action: &str, input: &str, rest: &[&str], reason: &str) {
        let output = self.cmd(action, input, rest).output().unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let receipt: serde_json::Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(
            receipt,
            serde_json::json!({"status":"refused","reason":reason})
        );
    }

    fn reopen<'a>(&self, binary: &'a Binary, name: &str) -> Store<'a> {
        let capsule: serde_json::Value = serde_json::from_slice(&self.read(name)).unwrap();
        let checkpoint = STANDARD
            .decode(capsule["checkpoint_base64"].as_str().unwrap())
            .unwrap();
        assert_eq!(capsule["checkpoint_sha256"], hash(&checkpoint));
        Store::start(binary, Some(&checkpoint))
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).expect("retire the owned operator fixture workspace");
    }
}

fn success(output: Output) -> serde_json::Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    let receipt: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(receipt["authority"], "offline_nonpromoting");
    receipt
}

fn index(connection: &mut redis::Connection, name: &str) -> (Vec<(String, String)>, i64) {
    let members = redis::cmd("ZRANGE")
        .arg(name)
        .arg(0)
        .arg(-1)
        .arg("WITHSCORES")
        .query(connection)
        .unwrap();
    let expiry = redis::cmd("PEXPIRETIME")
        .arg(name)
        .query(connection)
        .unwrap();
    (members, expiry)
}

fn cursor(connection: &mut redis::Connection, name: &str) -> (Vec<u8>, i64) {
    let contents = redis::cmd("GET").arg(name).query(connection).unwrap();
    let expiry = redis::cmd("PEXPIRETIME")
        .arg(name)
        .query(connection)
        .unwrap();
    (contents, expiry)
}

fn legacy(connection: &mut redis::Connection, job: &ResearchJob, read_only: bool) -> (i64, String) {
    let tenant = TenantId::new(job.tenant.as_str()).unwrap();
    redis::cmd(if read_only { "EVAL_RO" } else { "EVAL" })
        .arg(LEGACY_CREATE)
        .arg(2)
        .arg(keys::research("idem", &tenant, job.idempotency_key.as_deref().unwrap()).unwrap())
        .arg(keys::research("job", &tenant, &job.job_id).unwrap())
        .arg(86_400)
        .arg(ssx_json::to_vec(&job.to_payload().unwrap()).unwrap())
        .arg(ssx_json::to_vec(&json!({"job_id":job.job_id})).unwrap())
        .arg(&job.job_id)
        .query(connection)
        .unwrap()
}

// The child reaches its only stdout write after atomic publication and after
// joining the private Valkey. A full pipe keeps it alive there until interrupted.
fn interrupt_after_publish(workspace: &Workspace, action: &str) {
    let (reader, writer) = pipe().unwrap();
    fcntl(&writer, FcntlArg::F_SETFL(OFlag::O_NONBLOCK)).unwrap();
    let mut writer = File::from(writer);
    loop {
        match writer.write(&[0_u8; 4096]) {
            Ok(0) => panic!("fixture pipe unexpectedly accepted no bytes"),
            Ok(_) => (),
            Err(error) if error.kind() == ErrorKind::WouldBlock => break,
            Err(error) => panic!("fill the fixture pipe: {error}"),
        }
    }
    // Guarantee even a short receipt cannot fit within the partially filled tail.
    loop {
        match writer.write(&[0_u8]) {
            Ok(1) => (),
            Err(error) if error.kind() == ErrorKind::WouldBlock => break,
            result => panic!("fill the last bytes of the fixture pipe: {result:?}"),
        }
    }
    fcntl(&writer, FcntlArg::F_SETFL(OFlag::empty())).unwrap();
    let mut child = workspace
        .cmd(action, SOURCE_CAPSULE, &["rollback", ROLLBACK])
        .stdout(Stdio::from(writer))
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if workspace.0.join(ROLLBACK).is_file() {
            break;
        }
        if child.try_wait().unwrap().is_some() || Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("operator did not reach the committed checkpoint");
        }
        thread::sleep(Duration::from_millis(15));
    }
    child.kill().unwrap();
    assert!(!child.wait().unwrap().success());
    drop(reader);
}

#[tokio::test]
#[ignore = "run the explicit G04 private operator checkpoint gate"]
async fn research_checkpoint_operator_keeps_latest_writes() {
    let executable = env!("CARGO_BIN_EXE_ssx-state-migrate");
    let executable_sha256 = hash(&fs::read(executable).unwrap());
    let binary = Binary::pinned();
    let source = Store::start(&binary, None);
    let workspace = Workspace::new();
    let old_tenant = TenantId::new(CASE_TENANT).unwrap();
    let old = fixture_job(
        CASE_TENANT,
        OLD_JOB,
        OLD_IDEM,
        server_time(&mut source.connection()),
    );
    assert_eq!(
        legacy(&mut source.connection(), &old, false),
        (1, OLD_JOB.into())
    );
    let old_key = keys::research("idem", &old_tenant, OLD_IDEM).unwrap();
    let old_expiry = retained(&mut source.connection(), &old_key)
        .unwrap()
        .unwrap()
        .expiry_ms;
    let native = ResearchStore::new(source.native(), old_tenant.clone());
    assert!(
        matches!(native.find_by_idempotency(OLD_IDEM).await, JobRead::Found(job) if job.job_id == OLD_JOB)
    );
    workspace.write(LEGACY_ONLY, &source.checkpoint());
    let inspected = workspace.run("inspect", LEGACY_ONLY, &[]);
    assert_eq!(inspected["observations"]["jobs"], 1);
    assert_eq!(
        inspected["observations"]["records"],
        persistent::query::<usize>(&mut source.connection(), "DBSIZE")
    );
    assert!(old_expiry > persistent::server_ms(&mut source.connection()));
    assert_eq!(inspected["observations"]["native_aliases"], 0);
    assert_eq!(
        workspace.run("export", LEGACY_ONLY, &["legacy.capsule"])["status"],
        "exported"
    );
    assert_eq!(
        workspace.run("validate", "legacy.capsule", &[])["sha256"],
        workspace.sha("legacy.capsule")
    );
    assert_eq!(
        workspace.run("migrate", "legacy.capsule", &["forward", "forward.capsule"])["aliases_added"],
        1
    );
    let forward_digest = workspace.sha("forward.capsule");
    assert_eq!(
        workspace.run(
            "reconcile",
            "legacy.capsule",
            &["forward.capsule", &forward_digest]
        )["status"],
        "reconciled"
    );

    let mut latest = workspace.reopen(&binary, "forward.capsule");
    let admitted = keys::research_idempotency_v2(&old_tenant, OLD_IDEM);
    assert_eq!(
        retained(&mut latest.connection(), &admitted)
            .unwrap()
            .unwrap()
            .expiry_ms,
        old_expiry
    );
    let backend = latest.native();
    let carried = ResearchStore::new(backend.clone(), old_tenant.clone());
    let (same, created) = carried.create(&old).await.unwrap();
    assert!(!created && same.job_id == OLD_JOB);
    let native = ResearchStore::new(backend.clone(), tenant());
    assert!(
        native
            .create(&fixture_job(
                TENANT,
                JOB,
                IDEM,
                server_time(&mut latest.connection())
            ))
            .await
            .unwrap()
            .1
    );
    reserve_without_settling(backend.clone(), server_time(&mut latest.connection())).await;
    assert!(
        redis::cmd("PEXPIREAT")
            .arg(key("lease", JOB))
            .arg(1)
            .query::<bool>(&mut latest.connection())
            .unwrap()
    );
    recover_and_publish(backend.clone(), server_time(&mut latest.connection())).await;
    assert_eq!(owned_job(&native).await.budget_used["attempts"], 2);
    let job_image = retained(&mut latest.connection(), &key("job", JOB))
        .unwrap()
        .unwrap();
    let snapshot_key = keys::snapshot(&tenant(), SNAPSHOT);
    let snapshot_image = retained(&mut latest.connection(), &snapshot_key)
        .unwrap()
        .unwrap();
    let native_alias = keys::research_idempotency_v2(&tenant(), IDEM);
    let projected = retained(&mut latest.connection(), &native_alias)
        .unwrap()
        .unwrap();
    carried.reconcile().await.unwrap();
    carried
        .clone()
        .with_discovery_tenants(&BTreeSet::from([old_tenant.clone(), tenant()]))
        .reconcile()
        .await
        .unwrap();
    let scoped_prefix = "mcp:ready:v1:scoped-cursor:";
    // This private fixture has one configured discovery partition and a
    // bounded keyspace. Read the key emitted by the real reconciliation path.
    let scoped: Vec<String> = redis::cmd("KEYS")
        .arg(format!("{scoped_prefix}*"))
        .query(&mut latest.connection())
        .unwrap();
    let [scoped] = scoped.as_slice() else {
        panic!("one scoped ready cursor required")
    };
    let scoped_suffix = scoped.strip_prefix(scoped_prefix).unwrap();
    let locks = [
        "mcp:ready:v1:reconcile-lock".to_owned(),
        format!("mcp:ready:v1:scoped-reconcile-lock:{scoped_suffix}"),
    ];
    for lock in &locks {
        // Preserve the real throttle until this refusal has been observed.
        assert!(
            redis::cmd("PEXPIRE")
                .arg(lock)
                .arg(60_000)
                .query::<bool>(&mut latest.connection())
                .unwrap()
        );
    }
    workspace.write("undrained.rdb", &latest.checkpoint());
    workspace.refused(
        "export",
        "undrained.rdb",
        &["undrained.capsule"],
        "undrained_research_authority",
    );
    assert!(!workspace.0.join("undrained.capsule").exists());
    for lock in &locks {
        assert!(
            redis::cmd("PEXPIREAT")
                .arg(lock)
                .arg(1)
                .query::<bool>(&mut latest.connection())
                .unwrap()
        );
    }
    let ready_cursor_keys = ["mcp:ready:v1:cursor", scoped.as_str()];
    let ready_cursors = ready_cursor_keys.map(|key| {
        let retained = cursor(&mut latest.connection(), key);
        assert_eq!(retained, (b"0".to_vec(), -1));
        retained
    });
    let index_keys = [
        keys::research_recent(&old_tenant),
        keys::research_recent(&tenant()),
        keys::research_ready(&old_tenant),
        keys::RESEARCH_READY_TENANTS.to_owned(),
    ];
    let captured_indexes = index_keys
        .each_ref()
        .map(|key| index(&mut latest.connection(), key));
    assert!(
        captured_indexes
            .iter()
            .all(|(members, _)| members.len() == 1)
    );
    assert_eq!(captured_indexes[2].0[0].0, OLD_JOB);
    assert_eq!(captured_indexes[3].0[0].0, CASE_TENANT);
    backend.close().await;
    workspace.write(LATEST, &latest.checkpoint());
    let interrupted_process = latest.run_id();
    latest.stop();
    latest.launch();
    assert_ne!(latest.run_id(), interrupted_process);
    assert_eq!(
        retained(&mut latest.connection(), &key("job", JOB)).unwrap(),
        Some(job_image.clone())
    );
    assert_eq!(
        workspace.run("export", LATEST, &[SOURCE_CAPSULE])["observations"]["jobs"],
        2
    );
    assert_eq!(
        workspace.run("validate", SOURCE_CAPSULE, &[])["status"],
        "validated"
    );

    let mut invalid: serde_json::Value =
        serde_json::from_slice(&workspace.read(SOURCE_CAPSULE)).unwrap();
    invalid["observations"]["jobs"] = serde_json::json!(1);
    workspace.write(
        "stale-observations.capsule",
        &serde_json::to_vec(&invalid).unwrap(),
    );
    workspace.refused(
        "migrate",
        "stale-observations.capsule",
        &["rollback", "unfinished.capsule"],
        "capsule_inventory_differs",
    );
    assert!(!workspace.0.join("unfinished.capsule").exists());

    interrupt_after_publish(&workspace, "migrate");
    let candidate = workspace.sha(ROLLBACK);
    let retry = workspace.run("migrate", SOURCE_CAPSULE, &["rollback", ROLLBACK]);
    assert_eq!(retry["status"], "already_reconciled");
    assert_eq!(retry["sha256"], candidate);
    assert_eq!(
        workspace.run("reconcile", SOURCE_CAPSULE, &[ROLLBACK, &candidate])["aliases_added"],
        1
    );
    assert_eq!(workspace.sha(ROLLBACK), candidate);
    assert_eq!(
        workspace.run("validate", "forward.capsule", &[])["observations"]["jobs"],
        1
    );
    workspace.refused(
        "reconcile",
        SOURCE_CAPSULE,
        &["forward.capsule", &forward_digest],
        "checkpoint_lineage_mismatch",
    );

    let race_args = ["rollback", "race.capsule"];
    let mut first = workspace.cmd("migrate", SOURCE_CAPSULE, &race_args);
    let mut second = workspace.cmd("migrate", SOURCE_CAPSULE, &race_args);
    let first = first
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let second = second
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let first = success(first.wait_with_output().unwrap());
    let second = success(second.wait_with_output().unwrap());
    assert_ne!(first["status"], second["status"]);
    assert_eq!(first["sha256"], second["sha256"]);

    let restored = workspace.reopen(&binary, ROLLBACK);
    let duplicate = fixture_job(
        TENANT,
        "would-create-duplicate",
        IDEM,
        server_time(&mut restored.connection()),
    );
    assert_eq!(
        legacy(&mut restored.connection(), &duplicate, true),
        (0, JOB.into())
    );
    assert_eq!(
        legacy(&mut restored.connection(), &old, true),
        (0, OLD_JOB.into())
    );
    assert_eq!(
        retained(&mut restored.connection(), &key("job", JOB)).unwrap(),
        Some(job_image.clone())
    );
    assert_eq!(
        retained(&mut restored.connection(), &snapshot_key).unwrap(),
        Some(snapshot_image.clone())
    );
    assert_eq!(
        retained(&mut restored.connection(), &key("idem", IDEM)).unwrap(),
        Some(projected)
    );
    assert!(
        retained(
            &mut restored.connection(),
            &key("job", "would-create-duplicate")
        )
        .unwrap()
        .is_none()
    );

    assert_eq!(
        index_keys
            .each_ref()
            .map(|key| index(&mut restored.connection(), key)),
        captured_indexes
    );
    assert_eq!(
        ready_cursor_keys.map(|key| cursor(&mut restored.connection(), key)),
        ready_cursors
    );
    let rollback_read_ms = persistent::server_ms(&mut restored.connection());
    assert!(rollback_read_ms < job_image.expiry_ms && rollback_read_ms < snapshot_image.expiry_ms);

    let snapshots = Arc::new(ValkeySnapshots::new(restored.native()));
    let snap_id = SnapshotId::new(SNAPSHOT).unwrap();
    let stored = snapshots.read(&tenant(), &snap_id).await.unwrap().unwrap();
    let expires = stored.expires_at().unwrap().timestamp().seconds();
    for (clock, expired) in [
        (expires, false),
        (expires + 0.001, true),
        (expires - 1.0, false),
    ] {
        let reader = SnapshotService::new(
            snapshots.clone(),
            Arc::new(Clock(at(clock))),
            Arc::new(RandomSnapshotIds),
            tenant(),
            SnapshotTtl::new(120).unwrap(),
        );
        let result = reader.read(&snap_id).await;
        assert_eq!(matches!(&result, SnapshotLookup::Expired { .. }), expired);
        if !expired {
            assert!(matches!(result, SnapshotLookup::Found(s) if s.id()==&snap_id && s.total()==1));
        }
    }

    let raw = workspace.read(LATEST);
    let damaged = Store::start(&binary, Some(&raw));
    redis::cmd("DEL")
        .arg(&snapshot_key)
        .query::<u64>(&mut damaged.connection())
        .unwrap();
    workspace.write("missing.rdb", &damaged.checkpoint());
    workspace.refused(
        "export",
        "missing.rdb",
        &["forbidden.capsule"],
        "linked_snapshot_missing",
    );

    for (attempt_link, fixture) in [(false, "wrong-query.rdb"), (true, "wrong-attempt.rdb")] {
        let wrong = Store::start(&binary, Some(&raw));
        let mut job: ssx_json::Value = ssx_json::from_slice(&job_image.bytes).unwrap();
        let query = &mut job["queries"].as_array_mut().unwrap()[0];
        let linked = if attempt_link {
            &mut query["attempts"].as_array_mut().unwrap()[1]
        } else {
            query
        };
        assert_eq!(linked["query_id"], "g04-query");
        linked["query_id"] = json!("same-tenant-unrelated-query");
        redis::cmd("SET")
            .arg(key("job", JOB))
            .arg(ssx_json::to_vec(&job).unwrap())
            .arg("KEEPTTL")
            .query::<()>(&mut wrong.connection())
            .unwrap();
        workspace.write(fixture, &wrong.checkpoint());
        workspace.refused(
            "export",
            fixture,
            &["forbidden.capsule"],
            "linked_snapshot_query_mismatch",
        );
    }

    let legacy_link = Store::start(&binary, Some(&raw));
    let mut job: ssx_json::Value = ssx_json::from_slice(&job_image.bytes).unwrap();
    let query = &mut job["queries"].as_array_mut().unwrap()[0];
    query["attempts"].as_array_mut().unwrap()[1]
        .as_object_mut()
        .unwrap()
        .shift_remove("query_id");
    query.as_object_mut().unwrap().shift_remove("query_id");
    redis::cmd("SET")
        .arg(key("job", JOB))
        .arg(ssx_json::to_vec(&job).unwrap())
        .arg("KEEPTTL")
        .query::<()>(&mut legacy_link.connection())
        .unwrap();
    workspace.write("legacy-query-identity.rdb", &legacy_link.checkpoint());
    assert_eq!(
        workspace.run("inspect", "legacy-query-identity.rdb", &[])["observations"]["snapshots"],
        1
    );

    let wrong = Store::start(&binary, Some(&raw));
    redis::cmd("SET")
        .arg(scoped)
        .arg("01")
        .arg("KEEPTTL")
        .query::<()>(&mut wrong.connection())
        .unwrap();
    workspace.write("invalid-cursor.rdb", &wrong.checkpoint());
    workspace.refused(
        "export",
        "invalid-cursor.rdb",
        &["forbidden.capsule"],
        "invalid_ready_cursor",
    );

    let wrong = Store::start(&binary, Some(&raw));
    redis::cmd("SET")
        .arg(format!("{scoped_prefix}{}", "A".repeat(64)))
        .arg("0")
        .query::<()>(&mut wrong.connection())
        .unwrap();
    workspace.write("invalid-cursor-scope.rdb", &wrong.checkpoint());
    workspace.refused(
        "export",
        "invalid-cursor-scope.rdb",
        &["forbidden.capsule"],
        "invalid_ready_cursor_identity",
    );

    let wrong = Store::start(&binary, Some(&raw));
    assert!(
        redis::cmd("PEXPIRE")
            .arg(scoped)
            .arg(60_000)
            .query::<bool>(&mut wrong.connection())
            .unwrap()
    );
    workspace.write("invalid-cursor-deadline.rdb", &wrong.checkpoint());
    workspace.refused(
        "export",
        "invalid-cursor-deadline.rdb",
        &["forbidden.capsule"],
        "record_expiry_mismatch",
    );

    let wrong = Store::start(&binary, Some(&raw));
    let expired_after_job = job_image.expiry_ms + 1;
    assert!(
        redis::cmd("PEXPIREAT")
            .arg(&native_alias)
            .arg(expired_after_job)
            .query::<bool>(&mut wrong.connection())
            .unwrap()
    );
    workspace.write("expiry.rdb", &wrong.checkpoint());
    workspace.refused(
        "export",
        "expiry.rdb",
        &["forbidden.capsule"],
        "alias_binding_or_expiry_mismatch",
    );

    let wrong = Store::start(&binary, Some(&raw));
    redis::cmd("SET")
        .arg(&native_alias)
        .arg(r#"{"job_id":"other-job"}"#)
        .arg("KEEPTTL")
        .query::<()>(&mut wrong.connection())
        .unwrap();
    workspace.write("identity.rdb", &wrong.checkpoint());
    workspace.refused(
        "export",
        "identity.rdb",
        &["forbidden.capsule"],
        "alias_authority_missing",
    );

    let collision = Store::start(&binary, Some(&raw));
    let tenant_left = TenantId::new("shared:prefix").unwrap();
    let tenant_right = TenantId::new("shared").unwrap();
    assert_eq!(
        keys::research("idem", &tenant_left, "key"),
        keys::research("idem", &tenant_right, "prefix:key")
    );
    assert_ne!(
        keys::research_idempotency_v2(&tenant_left, "key"),
        keys::research_idempotency_v2(&tenant_right, "prefix:key")
    );
    let collision_backend = collision.native();
    for (tenant, id, idem) in [
        (&tenant_left, "collision-left", "key"),
        (&tenant_right, "collision-right", "prefix:key"),
    ] {
        let store = ResearchStore::new(collision_backend.clone(), tenant.clone());
        assert!(
            store
                .create(&fixture_job(
                    tenant.as_str(),
                    id,
                    idem,
                    server_time(&mut collision.connection())
                ))
                .await
                .unwrap()
                .1
        );
        assert!(
            retained(
                &mut collision.connection(),
                &keys::research_idempotency_v2(tenant, idem)
            )
            .unwrap()
            .is_some()
        );
    }
    assert!(
        retained(
            &mut collision.connection(),
            &keys::research("idem", &tenant_left, "key").unwrap()
        )
        .unwrap()
        .is_none()
    );
    workspace.write("collision.rdb", &collision.checkpoint());
    workspace.refused(
        "export",
        "collision.rdb",
        &["forbidden.capsule"],
        "ambiguous_legacy_identity",
    );

    workspace.write("unrelated.capsule", b"private original bytes");
    workspace.refused(
        "migrate",
        SOURCE_CAPSULE,
        &["rollback", "unrelated.capsule"],
        "invalid_capsule",
    );
    assert_eq!(
        workspace.read("unrelated.capsule"),
        b"private original bytes"
    );
    assert!(!workspace.0.join("forbidden.capsule").exists());

    assert_eq!(hash(&fs::read(executable).unwrap()), executable_sha256);
    let rollback_output: serde_json::Value =
        serde_json::from_slice(&workspace.read(ROLLBACK)).unwrap();
    let rollback_checkpoint = STANDARD
        .decode(rollback_output["checkpoint_base64"].as_str().unwrap())
        .unwrap();
    println!(
        "G04_RESEARCH_OPERATOR {}",
        serde_json::json!({
            "schema":"g04-research-operator/1",
            "commands":["inspect","export","validate","migrate","reconcile"],
            "legacy_original_script_sha256":hash(LEGACY_CREATE.as_bytes()),
            "latest_checkpoint_sha256":workspace.sha(LATEST),
            "rollback_capsule_sha256":candidate,
            "operator_sha256":executable_sha256,
            "rollback_checkpoint_sha256":hash(&rollback_checkpoint),
            "rollback_checkpoint_hex":persistent::checkpoint_hex(&rollback_checkpoint),
            "retained_job_sha256":hash(&job_image.bytes),
            "retained_snapshot_sha256":hash(&snapshot_image.bytes),
            "synthetic_legacy_reader_input":{
                "observed_at_ms":rollback_read_ms,
                "job":{"raw":std::str::from_utf8(&job_image.bytes).unwrap(),"expires_at_ms":job_image.expiry_ms},
                "snapshot":{"raw":std::str::from_utf8(&snapshot_image.bytes).unwrap(),"expires_at_ms":snapshot_image.expiry_ms}
            },
            "source_job_count":2,
            "source_snapshot_count":1,
            "retained_index_count":index_keys.len(),
            "retained_ready_cursor_count":ready_cursors.len(),
            "unsettled_charged_attempts":1,
            "forward_aliases":1,
            "rollback_aliases":1,
            "controls":["missing_linked_evidence","linked_query_identity","linked_attempt_query_identity","legacy_query_id_omitted",
                "ready_reconciliation_lock","malformed_ready_cursor","invalid_ready_cursor_scope","expiring_ready_cursor","alias_identity","alias_absolute_expiry","cross_tenant_alias_collision",
                "prepublication_refusal_has_no_output","committed_response_lost","retry_preserves_output","single_racing_publication","old_checkpoint_refused",
                "existing_output_preserved","clock_jump","valkey_restart","read_only_original_admission"],
            "external_provider_calls":0,
            "production_promotion":false,
        })
    );
}
