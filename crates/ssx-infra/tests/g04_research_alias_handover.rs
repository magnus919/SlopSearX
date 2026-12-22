//! Reconcile every fixture alias against original and native research job authority.
#![cfg(unix)]

#[path = "support/g04_research_alias_lifecycle.rs"]
mod lifecycle;
#[path = "support/g04_research_alias_window.rs"]
mod window;

#[allow(dead_code)]
#[path = "support/g04_persistent_valkey.rs"]
mod persistence;
#[allow(dead_code)]
#[path = "support/g04_research_rollback.rs"]
mod rollback;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use persistence::{Binary, Store, checkpoint_hex, sha256 as hash};
use rollback::retained;
use serde_json::{Value, json};
use ssx_domain::{
    AttemptId, JobId, LeaseToken, TenantId, WallClockTimestamp, research::ResearchJob,
};
use ssx_infra::valkey::{
    Ownership, TokenSource, keys,
    research::{Error, JobRead, NATIVE_RESEARCH_CEILINGS, ResearchStore},
};
use std::{
    collections::BTreeMap,
    fs::{self, DirBuilder, OpenOptions},
    io::Write,
    num::NonZeroU64,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::{Command, Output},
};

struct Workspace(PathBuf);

impl Workspace {
    fn new() -> Self {
        let base = PathBuf::from(std::env::var_os("SLOPSEARX_TEST_TEMP_ROOT").unwrap());
        let mut nonce = [0_u8; 5];
        aws_lc_rs::rand::fill(&mut nonce).unwrap();
        let path = base.join(format!("ra-{}", checkpoint_hex(&nonce)));
        DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }

    fn read(&self, name: &str) -> Vec<u8> {
        fs::read(self.0.join(name)).unwrap()
    }

    fn sha(&self, name: &str) -> String {
        hash(&self.read(name))
    }

    fn write(&self, name: &str, bytes: &[u8]) {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(self.0.join(name))
            .unwrap()
            .write_all(bytes)
            .unwrap();
    }

    fn invoke(&self, action: &str, input: &str, remaining: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_ssx-state-migrate"))
            .env_clear()
            .arg(action)
            .arg(&self.0)
            .arg(std::env::var_os("SLOPSEARX_TEST_VALKEY_SERVER").unwrap())
            .arg(std::env::var("SLOPSEARX_TEST_VALKEY_SERVER_SHA256").unwrap())
            .arg(input)
            .arg(self.sha(input))
            .args(remaining)
            .output()
            .unwrap()
    }

    fn run(&self, action: &str, input: &str, remaining: &[&str]) {
        let output = self.invoke(action, input, remaining);
        assert!(
            output.status.success(),
            "{action} on {input}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["authority"], "offline_nonpromoting");
    }

    fn refused(&self, action: &str, input: &str, remaining: &[&str], reason: &str) {
        let output = self.invoke(action, input, remaining);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert_eq!(
            serde_json::from_slice::<Value>(&output.stderr).unwrap(),
            json!({
                "status":"refused","reason":reason
            })
        );
    }

    fn reopen<'a>(&self, binary: &'a Binary, name: &str) -> Store<'a> {
        let capsule: Value = serde_json::from_slice(&self.read(name)).unwrap();
        let checkpoint = STANDARD
            .decode(capsule["checkpoint_base64"].as_str().unwrap())
            .unwrap();
        assert_eq!(capsule["checkpoint_sha256"], hash(&checkpoint));
        Store::start(binary, Some(&checkpoint))
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).expect("retire private research alias workspace");
    }
}

struct Tokens(&'static str);

impl TokenSource<JobId> for Tokens {
    fn next_token(&mut self) -> LeaseToken<JobId> {
        LeaseToken::new(self.0).unwrap()
    }
}

fn server_time(connection: &mut redis::Connection) -> WallClockTimestamp {
    let (seconds, micros): (u64, u64) = redis::cmd("TIME").query(connection).unwrap();
    WallClockTimestamp::new(seconds as f64 + micros as f64 / 1_000_000.0).unwrap()
}

fn fixture_job(tenant: &str, id: &str, alias: &str, now: WallClockTimestamp) -> ResearchJob {
    ResearchJob::from_payload(ssx_json::json!({
        "job_id":id,"tenant":tenant,"question":"isolated research alias fixture","strategy":"broad",
        "created_at":now.seconds(),"deadline":now.seconds()+600.0,"idempotency_key":alias,
        "queries":[{"index":0,"query":"offline fixture","intent":"general","engines":["fixture"]}]
    }))
    .unwrap()
}

const FORBIDDEN: &str = "forbidden.capsule";

#[derive(Clone, Copy)]
struct Case {
    tenant: &'static str,
    job: &'static str,
    alias: &'static str,
    other_job: &'static str,
}

const ORIGINAL: [Case; 2] = [
    Case {
        tenant: "research-alpha",
        job: "original-alpha",
        alias: "original-intent",
        other_job: "native-alpha",
    },
    Case {
        tenant: "research-beta",
        job: "original-beta",
        alias: "original-intent",
        other_job: "native-beta",
    },
];
const NATIVE: [Case; 2] = [
    Case {
        tenant: "research-alpha",
        job: "native-alpha",
        alias: "native-intent",
        other_job: "original-alpha",
    },
    Case {
        tenant: "research-beta",
        job: "native-beta",
        alias: "native-intent",
        other_job: "original-beta",
    },
];

impl Case {
    fn tenant(self) -> TenantId {
        TenantId::new(self.tenant).unwrap()
    }

    fn store(self, server: &Store<'_>) -> ResearchStore {
        ResearchStore::new(server.native(), self.tenant())
    }

    fn key(self, kind: &str, identity: &str) -> String {
        keys::research(kind, &self.tenant(), identity).unwrap()
    }

    fn alias_key(self, native: bool) -> String {
        if native {
            keys::research_idempotency_v2(&self.tenant(), self.alias)
        } else {
            self.key("idem", self.alias)
        }
    }

    fn candidate(self, server: &Store<'_>, id: &str, alias: &str) -> ResearchJob {
        fixture_job(
            self.tenant,
            id,
            alias,
            server_time(&mut server.connection()),
        )
    }
}

fn original(server: &Store<'_>, case: Case, action: &str, proposal: Option<&ResearchJob>) -> Value {
    let body = proposal.map_or(String::new(), |job| {
        ssx_json::to_string(&job.to_payload().unwrap()).unwrap()
    });
    original_raw(server, case, action, &body)
}

fn original_raw(server: &Store<'_>, case: Case, action: &str, body: &str) -> Value {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let peer = std::env::var_os("G04_ORIGINAL_RESEARCH_ALIAS_PEER").expect("original peer path");
    let expected = std::env::var("G04_ORIGINAL_RESEARCH_ALIAS_PEER_SHA256").expect("peer digest");
    assert_eq!(hash(&fs::read(&peer).unwrap()), expected);
    let output = Command::new(std::env::var_os("G04_ORIGINAL_PYTHON").expect("original Python"))
        .args(["-I", "-B"])
        .arg(peer)
        .arg(root.canonicalize().unwrap())
        .arg(server.socket())
        .args([case.tenant, case.job, case.alias, action, body])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn authority(server: &Store<'_>) -> BTreeMap<String, (Vec<u8>, i64)> {
    let mut connection = server.connection();
    let count: usize = redis::cmd("DBSIZE").query(&mut connection).unwrap();
    assert!(count < 64, "bounded private fixture inventory");
    let names: Vec<String> = redis::cmd("KEYS")
        .arg("mcp:*")
        .query(&mut connection)
        .unwrap();
    assert_eq!(names.len(), count);
    names
        .into_iter()
        .filter(|name| {
            ["mcp:job:", "mcp:idem:", "mcp:idem-v2:"]
                .iter()
                .any(|prefix| name.starts_with(prefix))
        })
        .map(|name| {
            let record = retained(&mut connection, &name).unwrap().unwrap();
            (name, (record.bytes, record.expiry_ms))
        })
        .collect()
}

fn assert_candidate_absent(server: &Store<'_>, case: Case, job: &str) {
    assert!(
        retained(&mut server.connection(), &case.key("job", job))
            .unwrap()
            .is_none()
    );
}

fn replace_alias(server: &Store<'_>, key: &str, id: &str) {
    let response: String = redis::cmd("SET")
        .arg(key)
        .arg(json!({"job_id":id}).to_string())
        .arg("KEEPTTL")
        .query(&mut server.connection())
        .unwrap();
    assert_eq!(response, "OK");
}

fn describe(job: &ResearchJob) -> Value {
    json!({
        "id":job.job_id,"tenant":job.tenant,"state":job.state,"budget":job.budget_used,
        "attempts":job.queries.iter().flat_map(|query| query.attempts.iter())
            .map(|attempt| [&attempt.attempt_id, &attempt.state]).collect::<Vec<_>>(),
        "successful_queries":job.queries.iter().filter(|query| query.state == "done")
            .map(|query| json!({"index":query.index,"query_id":query.query_id,"cursor":query.cursor,
                "attempts":query.attempts.iter().map(|attempt| [&attempt.query_id,&attempt.cursor]).collect::<Vec<_>>()
            })).collect::<Vec<_>>()
    })
}

#[tokio::test]
#[ignore = "run with pinned isolated Valkey, research operator and original peer"]
async fn research_job_and_alias_authority() {
    let binary = Binary::pinned();
    let workspace = Workspace::new();
    let mut original_source = Store::start(&binary, None);
    let mut original_rows = BTreeMap::new();
    for case in ORIGINAL {
        let proposed = case.candidate(&original_source, case.job, case.alias);
        let result = original(&original_source, case, "seed", Some(&proposed));
        assert_eq!(result["created"], true);
        assert_eq!(result["job"]["id"], case.job);
        assert_eq!(
            result["job"]["budget"],
            json!({"attempts":1,"engine_attempts":1,"results":0})
        );
        assert_eq!(result["job"]["attempts"][0][1], "failed");
        original_rows.insert(case.job, result["job"].clone());
    }
    let initial = authority(&original_source);
    assert_eq!(initial.len(), 4);
    let original_generation = original_source.run_id();
    workspace.write("original.rdb", &original_source.checkpoint());
    original_source.stop();
    workspace.run("export", "original.rdb", &["original.capsule"]);
    workspace.run(
        "migrate",
        "original.capsule",
        &["forward", "forward.capsule"],
    );
    workspace.run(
        "reconcile",
        "original.capsule",
        &["forward.capsule", &workspace.sha("forward.capsule")],
    );
    let mut native = workspace.reopen(&binary, "forward.capsule");
    let native_generation = native.run_id();
    assert_ne!(native_generation, original_generation);
    let mut forward = initial.clone();
    for case in ORIGINAL {
        forward.insert(
            case.alias_key(true),
            initial[&case.alias_key(false)].clone(),
        );
        let JobRead::Found(existing) = case.store(&native).find_by_idempotency(case.alias).await
        else {
            panic!("projected native alias does not resolve");
        };
        assert_eq!(describe(&existing), original_rows[case.job]);
    }
    assert_eq!(authority(&native), forward);

    let mut stale = BTreeMap::new();
    for case in NATIVE {
        let store = case.store(&native);
        assert!(
            store
                .create(&case.candidate(&native, case.job, case.alias))
                .await
                .unwrap()
                .1
        );
        let id = JobId::new(case.job).unwrap();
        let now = server_time(&mut native.connection());
        let owner = store
            .claim(
                &id,
                "fixture-before-stop",
                NonZeroU64::new(60).unwrap(),
                &mut Tokens("alias-reservation-before-stop"),
                now,
                || AttemptId::new("unused-recovery-id").unwrap(),
            )
            .await
            .unwrap()
            .unwrap();
        let reserved = store
            .mutate(&id, &owner.token, |job| {
                job.initialize_budget(NATIVE_RESEARCH_CEILINGS)?;
                assert!(job.reserve_attempt(
                    0,
                    AttemptId::new("unknown-alias-reservation")?,
                    now
                )?);
                Ok(())
            })
            .await
            .unwrap();
        assert_eq!(reserved.budget_used["attempts"], 1);
        assert!(
            redis::cmd("PEXPIREAT")
                .arg(case.key("lease", case.job))
                .arg(1)
                .query::<bool>(&mut native.connection())
                .unwrap()
        );
        stale.insert(case.job, owner.token);
    }
    let charged_before_restart = authority(&native);
    native.checkpoint();
    native.stop();
    native.launch();
    let restarted_generation = native.run_id();
    assert_ne!(restarted_generation, native_generation);
    assert_eq!(authority(&native), charged_before_restart);

    for case in NATIVE {
        let store = case.store(&native);
        let id = JobId::new(case.job).unwrap();
        let now = server_time(&mut native.connection());
        let recovered = store
            .claim(
                &id,
                "fixture-after-restart",
                NonZeroU64::new(60).unwrap(),
                &mut Tokens("alias-reservation-after-restart"),
                now,
                || AttemptId::new("unused-recovery-id").unwrap(),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(recovered.job.budget_used["attempts"], 1);
        assert_eq!(recovered.job.queries[0].attempts.len(), 1);
        assert_eq!(
            recovered.job.queries[0].attempts[0].attempt_id,
            "unknown-alias-reservation"
        );
        assert_eq!(recovered.job.queries[0].attempts[0].state, "interrupted");
        assert_eq!(
            store.mutate(&id, &stale[case.job], |_| Ok(())).await,
            Err(Error::OwnershipLost)
        );
        store
            .mutate(&id, &recovered.token, |job| {
                job.state = "failed".into();
                job.queries[0].state = "failed".into();
                job.stop_reason = Some("isolated fixture stopped with unknown result".into());
                Ok(())
            })
            .await
            .unwrap();
        store.clear_ownership(&id, &recovered.token).await.unwrap();
        assert_eq!(
            store.release(&id, &recovered.token).await.unwrap(),
            Ownership::Applied
        );
    }
    let before_rollback = authority(&native);
    for case in ORIGINAL {
        let key = case.key("job", case.job);
        assert_eq!(before_rollback[&key], initial[&key]);
    }
    let latest = native.checkpoint();
    native.stop();
    workspace.write("latest.rdb", &latest);
    workspace.run("export", "latest.rdb", &["latest.capsule"]);
    workspace.run(
        "migrate",
        "latest.capsule",
        &["rollback", "rollback.capsule"],
    );
    let rollback_digest = workspace.sha("rollback.capsule");
    workspace.run(
        "reconcile",
        "latest.capsule",
        &["rollback.capsule", &rollback_digest],
    );
    workspace.run(
        "migrate",
        "latest.capsule",
        &["rollback", "rollback.capsule"],
    );
    assert_eq!(workspace.sha("rollback.capsule"), rollback_digest);
    let mut rollback = workspace.reopen(&binary, "rollback.capsule");
    let rollback_generation = rollback.run_id();
    assert_ne!(rollback_generation, restarted_generation);
    let mut expected = before_rollback.clone();
    for case in NATIVE {
        assert!(
            expected
                .insert(
                    case.alias_key(false),
                    before_rollback[&case.alias_key(true)].clone()
                )
                .is_none()
        );
    }
    assert_eq!(expected.len(), 12);
    assert_eq!(authority(&rollback), expected);
    let complete = rollback.checkpoint();
    rollback.stop();
    rollback.launch();
    let original_replay_generation = rollback.run_id();
    assert_ne!(original_replay_generation, rollback_generation);
    assert_eq!(authority(&rollback), expected);

    let mut rows = Vec::new();
    for case in ORIGINAL.into_iter().chain(NATIVE) {
        let store = case.store(&rollback);
        let id = JobId::new(case.job).unwrap();
        let JobRead::Found(by_id) = store.load(&id).await else {
            panic!("native job missing");
        };
        let JobRead::Found(by_alias) = store.find_by_idempotency(case.alias).await else {
            panic!("native alias missing");
        };
        assert_eq!(by_id, by_alias);
        let outcome = describe(&by_id);
        assert_eq!(
            outcome["budget"],
            json!({"attempts":1,"engine_attempts":1,"results":0})
        );
        assert_eq!(outcome["attempts"].as_array().unwrap().len(), 1);
        assert_eq!(
            original(&rollback, case, "read", None),
            json!({"by_id":outcome,"by_alias":outcome})
        );
        let foreign = Case {
            tenant: if case.tenant == "research-alpha" {
                "research-beta"
            } else {
                "research-alpha"
            },
            ..case
        };
        assert_eq!(foreign.store(&rollback).load(&id).await, JobRead::Missing);
        let foreign_read = original(&rollback, foreign, "read", None);
        assert!(foreign_read["by_id"].is_null());
        assert_ne!(foreign_read["by_alias"]["id"], case.job);
        assert!(!foreign_read["by_alias"].is_null());

        let duplicate = format!("duplicate-{}", case.job);
        let candidate = case.candidate(&rollback, &duplicate, case.alias);
        assert_eq!(
            original(&rollback, case, "replay", Some(&candidate)),
            json!({"job":outcome,"created":false})
        );
        let (native_replay, created) = store.create(&candidate).await.unwrap();
        assert!(!created);
        assert_eq!(describe(&native_replay), outcome);
        assert_candidate_absent(&rollback, case, &duplicate);
        assert!(matches!(
            store
                .create(&case.candidate(&rollback, case.job, "conflicting-new-alias"))
                .await,
            Err(Error::Conflict)
        ));
        assert_eq!(authority(&rollback), expected);

        let job = &expected[&case.key("job", case.job)];
        let alias = &expected[&case.alias_key(false)];
        assert_eq!(alias, &expected[&case.alias_key(true)]);
        rows.push(json!({
            "tenant":case.tenant,"job":case.job,"alias":case.alias,"accounting":outcome,
            "job_sha256":hash(&job.0),"job_expiry_ms":job.1,
            "alias_sha256":hash(&alias.0),"alias_expiry_ms":alias.1,
        }));
    }
    rollback.stop();

    let mut conflicts = Vec::new();
    for case in ORIGINAL.into_iter().chain(NATIVE) {
        for native_alias in [false, true] {
            let damaged = Store::start(&binary, Some(&complete));
            let namespace = if native_alias { "framed" } else { "legacy" };
            replace_alias(&damaged, &case.alias_key(native_alias), case.other_job);
            let before = authority(&damaged);
            let name = format!("{namespace}-{}.rdb", case.job);
            workspace.write(&name, &damaged.checkpoint());
            workspace.refused(
                "export",
                &name,
                &[FORBIDDEN],
                "alias_binding_or_expiry_mismatch",
            );
            assert!(!workspace.0.join(FORBIDDEN).exists());
            let proposal_id = format!("conflict-{}", case.job);
            let proposal = case.candidate(&damaged, &proposal_id, case.alias);
            if native_alias {
                assert!(case.store(&damaged).create(&proposal).await.is_err());
            } else {
                // The original online reader trusts this inconsistent mapping.
                // The drained operator must refuse it before writer handover.
                let original_replay = original(&damaged, case, "replay", Some(&proposal));
                assert_eq!(original_replay["created"], false);
                assert_eq!(original_replay["job"]["id"], case.other_job);
            }
            assert_candidate_absent(&damaged, case, &proposal_id);
            assert_eq!(authority(&damaged), before);
            conflicts.push(
                json!({"tenant":case.tenant,"alias":case.alias,"namespace":namespace,
                "operator_refused":true,"created":false,"authority_unchanged":true,
                "online_refused":native_alias}),
            );
        }
    }

    // A stale legacy-only alias is excluded before handoff. Probe the original
    // and native online paths on this discarded control, never on the good copy.
    let stale_copy = Store::start(&binary, Some(&complete));
    let case = ORIGINAL[0];
    assert_eq!(
        redis::cmd("DEL")
            .arg(case.alias_key(true))
            .query::<u64>(&mut stale_copy.connection())
            .unwrap(),
        1
    );
    replace_alias(&stale_copy, &case.alias_key(false), "missing-retained-job");
    let before_stale_probe = authority(&stale_copy);
    workspace.write("stale-legacy.rdb", &stale_copy.checkpoint());
    workspace.refused(
        "export",
        "stale-legacy.rdb",
        &[FORBIDDEN],
        "alias_authority_missing",
    );
    assert!(!workspace.0.join(FORBIDDEN).exists());
    let stale_candidate = case.candidate(&stale_copy, "would-reissue", case.alias);
    assert_eq!(
        original(&stale_copy, case, "replay", Some(&stale_candidate)),
        json!({"job":null,"created":false})
    );
    assert_eq!(authority(&stale_copy), before_stale_probe);
    let (counterexample, created) = case
        .store(&stale_copy)
        .create(&stale_candidate)
        .await
        .unwrap();
    assert!(created);
    assert_eq!(counterexample.job_id, "would-reissue");
    let after_probe = authority(&stale_copy);
    assert_eq!(after_probe.len(), before_stale_probe.len() + 2);
    assert!(
        before_stale_probe
            .iter()
            .all(|(key, image)| after_probe[key] == *image)
    );
    drop(stale_copy);
    let lifecycle = lifecycle::rehearse(&binary, &workspace, &complete).await;
    let window = window::rehearse(&binary, &workspace, &complete).await;

    println!(
        "G04_RESEARCH_ALIAS_AUTHORITY {}",
        json!({
            "schema":"g04-research-alias-authority/1","rows":rows,"conflicts":conflicts,"lifecycle":lifecycle,"valid_alias_window":window,
            "generations":[original_generation,native_generation,restarted_generation,rollback_generation,original_replay_generation],
            "original_checkpoint_sha256":workspace.sha("original.rdb"),
            "latest_checkpoint_sha256":hash(&latest),"rollback_capsule_sha256":rollback_digest,
            "operator_sha256":hash(&fs::read(env!("CARGO_BIN_EXE_ssx-state-migrate")).unwrap()),
            "all_retained_authority_images_preserved":true,"replay_reissued_jobs":0,"lost_charges":0,
            "cross_tenant_jobs_refused":true,"occupied_native_id_refused":true,
            "stale_legacy_operator_refused":true,"stale_legacy_original_refused":true,
            "stale_legacy_native_negative_copy_reissued":true,
            "production_promotion":false,"external_provider_calls":0,
        })
    );
}
