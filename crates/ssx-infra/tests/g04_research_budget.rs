//! Private original/native research attempt accounting and rollback qualification.
#![cfg(unix)]

#[allow(dead_code)]
#[path = "support/g04_persistent_valkey.rs"]
mod persistence;
#[allow(dead_code)]
#[path = "support/g04_research_rollback.rs"]
mod rollback;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use persistence::{Binary, Store, checkpoint_hex, server_ms, sha256};
use rollback::{Retained, retained};
use serde_json::{Value, json};
use ssx_application::snapshot::{SnapshotRepository, SnapshotWrite};
use ssx_domain::{
    AttemptId, JobId, LeaseToken, QueryId, ScopeDecision, SearchResult, SearchSnapshot, SnapshotId,
    TenantId, WallClockExpiry, WallClockTimestamp,
    research::{LeadId, ResearchCeilings, ResearchJob, ResearchQuery},
};
use ssx_infra::valkey::{
    Ownership, TokenSource, keys,
    research::{Error, JobRead, ResearchStore},
    snapshot::ValkeySnapshots,
};
use std::{
    fs::{self, DirBuilder, OpenOptions},
    io::Write,
    num::NonZeroU64,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::{Command, Output},
};

const TENANT: &str = "research-budget-fixture";
const JOB: &str = "budget-window";
const CURSOR: &str = "snap-510024800003";
const QUERY: &str = "budget-positive-result";
const URL: &str = "https://fixture.invalid/repeated-lead";
const CEILINGS: ResearchCeilings = ResearchCeilings {
    queries: 9,
    engines_per_query: 2,
    results: 3,
};
const UNKNOWN: &str =
    "Previous dispatch outcome is unknown after worker recovery; reservation retained";

struct Tokens(&'static str);

impl TokenSource<JobId> for Tokens {
    fn next_token(&mut self) -> LeaseToken<JobId> {
        LeaseToken::new(self.0).unwrap()
    }
}

struct Workspace(PathBuf);

impl Workspace {
    fn new() -> Self {
        let mut nonce = [0_u8; 5];
        aws_lc_rs::rand::fill(&mut nonce).unwrap();
        let root = PathBuf::from(std::env::var_os("SLOPSEARX_TEST_TEMP_ROOT").unwrap());
        let path = root.join(format!("rb-{}", checkpoint_hex(&nonce)));
        DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(path)
    }

    fn save(&self, name: &str, bytes: &[u8]) {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(self.0.join(name))
            .unwrap()
            .write_all(bytes)
            .unwrap();
    }

    fn digest(&self, name: &str) -> String {
        sha256(&fs::read(self.0.join(name)).unwrap())
    }

    fn invoke(&self, action: &str, input: &str, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_ssx-state-migrate"))
            .env_clear()
            .arg(action)
            .arg(&self.0)
            .arg(std::env::var_os("SLOPSEARX_TEST_VALKEY_SERVER").unwrap())
            .arg(std::env::var("SLOPSEARX_TEST_VALKEY_SERVER_SHA256").unwrap())
            .arg(input)
            .arg(self.digest(input))
            .args(args)
            .output()
            .unwrap()
    }

    fn run(&self, action: &str, input: &str, args: &[&str]) {
        let output = self.invoke(action, input, args);
        assert!(
            output.status.success(),
            "{action} {input}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&output.stdout).unwrap()["authority"],
            "offline_nonpromoting"
        );
    }

    fn reopen<'a>(&self, binary: &'a Binary, name: &str) -> Store<'a> {
        let raw = fs::read(self.0.join(name)).unwrap();
        let capsule: Value = serde_json::from_slice(&raw).unwrap();
        let rdb = STANDARD
            .decode(capsule["checkpoint_base64"].as_str().unwrap())
            .unwrap();
        assert_eq!(capsule["checkpoint_sha256"], sha256(&rdb));
        Store::start(binary, Some(&rdb))
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn original(store: &Store<'_>, action: &str, data: Value) -> Value {
    let peer = std::env::var_os("G04_ORIGINAL_RESEARCH_BUDGET_PEER").unwrap();
    assert_eq!(
        sha256(&fs::read(&peer).unwrap()),
        std::env::var("G04_ORIGINAL_RESEARCH_BUDGET_PEER_SHA256").unwrap()
    );
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let output = Command::new(std::env::var_os("G04_ORIGINAL_PYTHON").unwrap())
        .args(["-I", "-B"])
        .arg(peer)
        .arg(root)
        .arg(store.socket())
        .args([TENANT, JOB, action, &data.to_string()])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn now(store: &Store<'_>) -> WallClockTimestamp {
    WallClockTimestamp::new(server_ms(&mut store.connection()) as f64 / 1000.0).unwrap()
}

fn ttl() -> NonZeroU64 {
    NonZeroU64::new(60).unwrap()
}

fn job_key() -> String {
    keys::research("job", &TenantId::new(TENANT).unwrap(), JOB).unwrap()
}

fn read(server: &Store<'_>, key: &str) -> Retained {
    retained(&mut server.connection(), key).unwrap().unwrap()
}

fn decode(record: &Retained) -> ResearchJob {
    ResearchJob::from_payload(ssx_json::from_slice(&record.bytes).unwrap()).unwrap()
}

fn extensions() -> Vec<ResearchQuery> {
    [
        None,
        Some("original"),
        Some("decomposition"),
        Some("terminology_expansion"),
        Some("evidence_followup"),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, method)| {
        let evidence_result_ids = if method == Some("evidence_followup") {
            vec![format!("{CURSOR}:0")]
        } else {
            vec![]
        };
        ResearchQuery {
            index: index as u64 + 3,
            query: format!("caller-directed extension {index}"),
            intent: "general".into(),
            engines: vec!["fixture".into()],
            planning_method: method.map(str::to_owned),
            rationale: Some("controlled caller extension".into()),
            continuation_key: Some(format!("fixture-continuation-{index}")),
            continuation_digest: Some(sha256(&[index as u8])),
            evidence_result_ids,
            ..Default::default()
        }
    })
    .collect()
}

async fn seed(server: &Store<'_>) -> ResearchStore {
    let tenant = TenantId::new(TENANT).unwrap();
    let store = ResearchStore::new(server.native(), tenant.clone());
    let clock = now(server);
    let job = ResearchJob::from_payload(ssx_json::json!({
        "job_id":JOB,"tenant":TENANT,"question":"private research budget fixture",
        "strategy":"broad","created_at":clock.seconds(),"deadline":clock.seconds()+1200.0,
        "idempotency_key":"budget-intent",
        "queries":[
            {"index":0,"query":"settled results","intent":"general","engines":["fixture","second"]},
            {"index":1,"query":"retry after failure","intent":"general","engines":["fixture"]},
            {"index":2,"query":"interrupted settlement","intent":"general","engines":["fixture","second"]}
        ]
    })).unwrap();
    assert!(store.create(&job).await.unwrap().1);
    let result = SearchResult {
        url: URL.into(),
        title: "synthetic result".into(),
        engine: "fixture".into(),
        ..Default::default()
    };
    let snapshot = SearchSnapshot::new(
        SnapshotId::new(CURSOR).unwrap(),
        "fixture".into(),
        QueryId::new(QUERY).unwrap(),
        vec![result.clone(), result],
        ScopeDecision {
            selected_engines: vec!["fixture".into(), "second".into()],
            ..Default::default()
        },
        tenant,
        clock,
        Some(WallClockExpiry::new(clock.seconds() + 600.0).unwrap()),
    )
    .unwrap();
    assert_eq!(
        ValkeySnapshots::new(server.native())
            .create(&snapshot, NonZeroU64::new(900).unwrap())
            .await
            .unwrap(),
        SnapshotWrite::Stored
    );
    store
}

fn settle(
    job: &mut ResearchJob,
    index: usize,
    name: &str,
    state: &str,
    clock: WallClockTimestamp,
    positive: bool,
) -> Result<(), ssx_domain::DomainError> {
    let attempt = AttemptId::new(name)?;
    assert!(job.reserve_attempt(index, attempt.clone(), clock)?);
    let query = &mut job.queries[index];
    query.state = state.into();
    let lead = LeadId::new(format!("lead-v1-{}", sha256(URL.as_bytes())))?;
    let leads = [lead.clone(), lead];
    if positive {
        query.cursor = Some(CURSOR.into());
        query.query_id = Some(QUERY.into());
        query.result_count = 2;
    }
    job.finish_attempt(index, &attempt, positive.then_some(leads.as_slice()), clock)
}

fn recovery_id() -> AttemptId {
    AttemptId::new("legacy-recovery-fixture").unwrap()
}

async fn native_plan(server: &Store<'_>, store: &ResearchStore, id: &JobId) {
    let clock = now(server);
    let owner = store
        .claim(
            id,
            "native-budget",
            ttl(),
            &mut Tokens("native-first"),
            clock,
            recovery_id,
        )
        .await
        .unwrap()
        .unwrap();
    store
        .mutate(id, &owner.token, |job| {
            job.initialize_budget(CEILINGS)?;
            settle(job, 0, "planned-positive", "done", clock, true)?;
            settle(job, 1, "planned-failure", "failed", clock, false)?;
            job.reset_retryable_queries();
            settle(job, 1, "retry-observed-zero", "done", clock, false)?;
            for mut extension in extensions() {
                if !extension.evidence_result_ids.is_empty() {
                    extension.parent_attempt_id =
                        Some(job.queries[0].attempts[0].attempt_id.clone());
                }
                let index = extension.index as usize;
                job.queries.push(extension);
                settle(
                    job,
                    index,
                    &format!("extension-{index}"),
                    "failed",
                    clock,
                    false,
                )?;
            }
            Ok(())
        })
        .await
        .unwrap();
    store
        .mutate(id, &owner.token, |job| {
            assert!(job.reserve_attempt(2, AttemptId::new("native-unknown")?, clock)?);
            Ok(())
        })
        .await
        .unwrap();
}

async fn native_recover(
    server: &Store<'_>,
    store: &ResearchStore,
    id: &JobId,
    previous: &ResearchJob,
) {
    let clock = now(server);
    let owner = store
        .claim(
            id,
            "native-recovery",
            ttl(),
            &mut Tokens("native-recovery"),
            clock,
            recovery_id,
        )
        .await
        .unwrap()
        .unwrap();
    let old = previous.queries[2].attempts.last().unwrap();
    assert_eq!(owner.job.queries[2].attempts[0].state, "interrupted");
    let duplicate = store
        .mutate(id, &owner.token, |job| {
            job.reserve_attempt(2, AttemptId::new(old.attempt_id.clone())?, clock)?;
            Ok(())
        })
        .await;
    assert!(matches!(duplicate, Err(Error::Invalid(_))));
    store
        .mutate(id, &owner.token, |job| {
            assert!(!job.reserve_attempt(2, AttemptId::new("not-admitted")?, clock)?);
            job.state = "partial".into();
            Ok(())
        })
        .await
        .unwrap();
    store.clear_ownership(id, &owner.token).await.unwrap();
    assert_eq!(
        store.release(id, &owner.token).await.unwrap(),
        Ownership::Applied
    );
}

fn assert_accounting(job: &ResearchJob) {
    let summary = job.budget_summary();
    assert_eq!(summary.used["attempts"], 9);
    assert_eq!(summary.used["engine_attempts"], 11);
    assert_eq!(summary.used["results"], 2);
    assert_eq!(summary.used["queries"], 8);
    assert_eq!(
        job.queries[0].attempts[0].admitted_result_ids,
        [format!("{CURSOR}:0"), format!("{CURSOR}:1")]
    );
    assert_eq!(job.queries[0].attempts[0].new_lead_ids.len(), 1);
    assert_eq!(
        job.queries[1]
            .attempts
            .iter()
            .map(|attempt| attempt.state.as_str())
            .collect::<Vec<_>>(),
        ["failed", "done"]
    );
    assert_eq!(job.queries[1].attempts[1].result_count, 0);
    assert!(job.queries[1].attempts[1].error.is_none());
    assert_eq!(
        job.queries[3..]
            .iter()
            .map(|query| query.planning_method.as_deref())
            .collect::<Vec<_>>(),
        [
            None,
            Some("original"),
            Some("decomposition"),
            Some("terminology_expansion"),
            Some("evidence_followup")
        ]
    );
    assert_eq!(
        job.queries[7].parent_attempt_id.as_deref(),
        Some(job.queries[0].attempts[0].attempt_id.as_str())
    );
    assert_eq!(job.queries[7].evidence_result_ids, [format!("{CURSOR}:0")]);
}

#[tokio::test]
#[ignore = "requires digest-pinned private Valkey and external original research budget peer"]
async fn paired_budget_handover_and_rollback() {
    let binary = Binary::pinned();
    let id = JobId::new(JOB).unwrap();
    let tenant = TenantId::new(TENANT).unwrap();
    for original_starts in [false, true] {
        let workspace = Workspace::new();
        let mut source = Store::start(&binary, None);
        let store = seed(&source).await;
        if original_starts {
            original(&source, "plan", json!([CURSOR, QUERY, URL, extensions()]));
        } else {
            native_plan(&source, &store, &id).await;
        }
        let key = job_key();
        let before = read(&source, &key);
        let original_job = decode(&before);
        assert_accounting(&original_job);
        assert_eq!(original_job.queries[2].attempts[0].state, "running");
        let lease = keys::research("lease", &tenant, JOB).unwrap();
        let lease_deadline = read(&source, &lease).expiry_ms;
        let checkpoint = source.checkpoint();
        let generation = source.run_id();
        drop(store);
        source.stop();
        let mut restarted = Store::start(&binary, Some(&checkpoint));
        assert_ne!(restarted.run_id(), generation);
        assert_eq!(read(&restarted, &key), before);
        assert_eq!(read(&restarted, &lease).expiry_ms, lease_deadline);
        // The fixture ends the old ownership window without reenacting dispatch.
        let expired: bool = redis::cmd("PEXPIREAT")
            .arg(&lease)
            .arg(1)
            .query(&mut restarted.connection())
            .unwrap();
        assert!(expired);
        if original_starts {
            let store = ResearchStore::new(restarted.native(), tenant.clone());
            native_recover(&restarted, &store, &id, &original_job).await;
        } else {
            original(&restarted, "recover", Value::Null);
        }
        let drained = read(&restarted, &key);
        let stale = LeaseToken::new(original_job.lease_token.clone().unwrap()).unwrap();
        let current = ResearchStore::new(restarted.native(), tenant.clone());
        assert!(matches!(
            current
                .mutate(&id, &stale, |_| panic!(
                    "late native settlement obtained ownership"
                ))
                .await,
            Err(Error::OwnershipLost)
        ));
        assert_eq!(
            original(
                &restarted,
                "stale-finish",
                serde_json::from_slice(&before.bytes).unwrap()
            ),
            false
        );
        assert_eq!(read(&restarted, &key), drained);
        drop(current);
        let restored_job = decode(&drained);
        assert_accounting(&restored_job);
        assert_eq!(restored_job.budget_used, original_job.budget_used);
        assert_eq!(restored_job.deadline, original_job.deadline);
        assert_eq!(
            restored_job.stop_reason.as_deref(),
            Some("attempt_budget_exhausted")
        );
        let unknown = &restored_job.queries[2].attempts;
        assert_eq!(unknown.len(), 1);
        let unknown = &unknown[0];
        assert_eq!(
            unknown.attempt_id,
            original_job.queries[2].attempts[0].attempt_id
        );
        assert_eq!(unknown.state, "interrupted");
        assert_eq!(unknown.error.as_deref(), Some(UNKNOWN));
        assert!(unknown.cursor.is_none() && unknown.query_id.is_none());
        assert!(unknown.engine_coverage.is_empty() && unknown.admitted_result_ids.is_empty());
        assert!(unknown.finished_at.is_some());
        workspace.save("drained.rdb", &restarted.checkpoint());
        restarted.stop();
        workspace.run("export", "drained.rdb", &["drained.capsule"]);
        workspace.run(
            "migrate",
            "drained.capsule",
            &["rollback", "rollback.capsule"],
        );
        workspace.run(
            "reconcile",
            "drained.capsule",
            &["rollback.capsule", &workspace.digest("rollback.capsule")],
        );
        let reopened = workspace.reopen(&binary, "rollback.capsule");
        assert_eq!(read(&reopened, &key), drained);
        let reverse = original(&reopened, "read", Value::Null);
        assert_eq!(
            reverse["budget_used"],
            json!({"attempts":9,"engine_attempts":11,"results":2})
        );
        assert_eq!(
            reverse["queries"][2]["attempts"][0]["attempt_id"],
            unknown.attempt_id
        );
        assert_eq!(reverse["queries"][2]["attempts"][0]["error"], UNKNOWN);
        assert_eq!(reverse["queries"][2]["attempts"][0]["state"], "interrupted");
        assert!(reverse["queries"][2]["attempts"][0]["cursor"].is_null());
        let reader = ResearchStore::new(reopened.native(), tenant.clone());
        let JobRead::Found(native) = reader.load(&id).await else {
            panic!("rollback native reader")
        };
        assert_eq!(*native, restored_job);

        for (class, limit, index, reason) in [
            ("attempts", 9, 0, "attempt_budget_exhausted"),
            ("engine_attempts", 11, 0, "engine_budget_exhausted"),
            ("engines_per_query", 1, 0, "engine_budget_exhausted"),
            ("results", 2, 0, "result_budget_exhausted"),
        ] {
            let mut native_probe = restored_job.clone();
            native_probe.budget_limits.insert("attempts".into(), 20);
            native_probe.budget_limits.insert(class.into(), limit);
            native_probe.queries[index].attempts.clear();
            native_probe.queries[index].state = "pending".into();
            assert!(
                !native_probe
                    .reserve_attempt(
                        index,
                        AttemptId::new("over-budget-control").unwrap(),
                        now(&reopened)
                    )
                    .unwrap()
            );
            assert_eq!(native_probe.stop_reason.as_deref(), Some(reason));
            assert_eq!(native_probe.budget_used, restored_job.budget_used);
            assert!(native_probe.queries[index].attempts.is_empty());
            assert_eq!(
                original(&reopened, "probe", json!([class, limit, index])),
                reason
            );
        }
        let tamper_source = reopened.checkpoint();
        for (case, expected_refusal) in [
            ("attempts", true),
            ("engine_attempts", true),
            ("results", true),
            ("missing_counter", true),
            ("pre_ledger", false),
            ("overcharge_after_lowered_ceiling", false),
        ] {
            let candidate = Store::start(&binary, Some(&tamper_source));
            let mut substituted: Value = serde_json::from_slice(&drained.bytes).unwrap();
            match case {
                "attempts" => substituted["budget_used"][case] = json!(8),
                "engine_attempts" => substituted["budget_used"][case] = json!(10),
                "results" => substituted["budget_used"][case] = json!(1),
                "missing_counter" => {
                    substituted["budget_used"]
                        .as_object_mut()
                        .unwrap()
                        .remove("results");
                }
                "pre_ledger" => {
                    let object = substituted.as_object_mut().unwrap();
                    object.remove("budget_limits");
                    object.remove("budget_used");
                    object.remove("seen_lead_ids");
                    let queries = object["queries"].as_array_mut().unwrap();
                    queries.truncate(1);
                    queries[0].as_object_mut().unwrap().remove("attempts");
                    assert_eq!(queries[0]["state"], "done");
                }
                "overcharge_after_lowered_ceiling" => {
                    substituted["budget_used"]["attempts"] = json!(10);
                    substituted["budget_limits"]["attempts"] = json!(8);
                }
                _ => unreachable!(),
            }
            let bytes = serde_json::to_vec(&substituted).unwrap();
            redis::cmd("SET")
                .arg(&key)
                .arg(&bytes)
                .arg("PXAT")
                .arg(drained.expiry_ms)
                .query::<()>(&mut candidate.connection())
                .unwrap();
            let rdb = format!("{case}.rdb");
            let capsule = format!("{case}.capsule");
            workspace.save(&rdb, &candidate.checkpoint());
            let output = workspace.invoke("export", &rdb, &[&capsule]);
            let admission = if expected_refusal {
                assert!(!output.status.success(), "accepted invalid budget: {case}");
                assert!(output.stdout.is_empty());
                assert_eq!(
                    serde_json::from_slice::<Value>(&output.stderr).unwrap(),
                    json!({"status":"refused","reason":"undercharged_research_budget"})
                );
                assert!(!workspace.0.join(&capsule).exists());
                "refused"
            } else {
                assert!(output.status.success(), "{case}: {output:?}");
                let preserved = workspace.reopen(&binary, &capsule);
                assert_eq!(read(&preserved, &key).bytes, bytes);
                assert_eq!(read(&preserved, &key).expiry_ms, drained.expiry_ms);
                "admitted_exact"
            };
            println!(
                "{}",
                json!({"budget_control":case,"admission":admission,"original_first":original_starts})
            );
        }
        println!(
            "{}",
            json!({
                "original_first": original_starts, "attempts": 9, "engine_attempts": 11, "results": 2,
                "queries": 8, "distinct_leads": 1, "unknown_attempt_id": unknown.attempt_id,
                "unknown_error": UNKNOWN, "attempts_exhausted_no_redrive": true,
                "rollback_capsule_sha256": workspace.digest("rollback.capsule"),
                "job_retention_expiry_ms": drained.expiry_ms
            })
        );
    }
}
