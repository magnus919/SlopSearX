//! Paired private Valkey controls for shared research ownership and derived indexes.
#![cfg(unix)]

#[allow(dead_code)]
#[path = "support/g04_persistent_valkey.rs"]
mod persistence;

use persistence::{Binary, Store, server_ms, sha256};
use serde_json::{Value, json};
use ssx_domain::{
    AttemptId, JobId, LeaseToken, TenantId, WallClockTimestamp, research::ResearchJob,
};
use ssx_infra::valkey::{
    Ownership, TokenSource, keys,
    research::{Error, JobRead, NATIVE_RESEARCH_CEILINGS, ResearchStore},
};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    num::NonZeroU64,
    path::Path,
    process::{Command, Output, Stdio},
    time::Duration,
};

const TENANT: &str = "research-lease-fixture";
const BYSTANDER: &str = "research-lease-bystander";
const JOB: &str = "research-lease-test";

struct Tokens(&'static str);

impl TokenSource<JobId> for Tokens {
    fn next_token(&mut self) -> LeaseToken<JobId> {
        LeaseToken::new(self.0).unwrap()
    }
}

fn original_command(server: &Store<'_>, action: &str, token: &str) -> Command {
    let crate_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let peer = std::env::var_os("G04_ORIGINAL_RESEARCH_CLAIM_PEER").expect("original peer");
    let expected = std::env::var("G04_ORIGINAL_RESEARCH_CLAIM_PEER_SHA256").expect("peer digest");
    assert_eq!(sha256(&fs::read(&peer).unwrap()), expected);
    let mut command =
        Command::new(std::env::var_os("G04_ORIGINAL_PYTHON").expect("original Python"));
    command
        .args(["-I", "-B"])
        .arg(peer)
        .arg(crate_root.join("../..").canonicalize().unwrap())
        .arg(server.socket())
        .args([TENANT, JOB, action, token])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

fn original_output(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn original(server: &Store<'_>, action: &str, token: &str) -> Value {
    original_output(original_command(server, action, token).output().unwrap())
}

fn retained(server: &Store<'_>, key: &str) -> (Vec<u8>, i64) {
    let mut connection = server.connection();
    (
        redis::cmd("GET").arg(key).query(&mut connection).unwrap(),
        redis::cmd("PEXPIRETIME")
            .arg(key)
            .query(&mut connection)
            .unwrap(),
    )
}

fn index(server: &Store<'_>, key: &str) -> Vec<(String, f64)> {
    redis::cmd("ZRANGE")
        .arg(key)
        .arg(0)
        .arg(-1)
        .arg("WITHSCORES")
        .query(&mut server.connection())
        .unwrap()
}

fn assert_ready_expiry(server: &Store<'_>, ready: &str, expiry: i64) {
    let members = index(server, ready);
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].0, JOB);
    assert!((members[0].1 - expiry as f64 / 1000.0).abs() < 0.010);
}

fn now(server: &Store<'_>) -> WallClockTimestamp {
    WallClockTimestamp::new(server_ms(&mut server.connection()) as f64 / 1000.0).unwrap()
}

fn attempt() -> AttemptId {
    AttemptId::new("no-fixture-execution").unwrap()
}

#[tokio::test]
#[ignore = "requires pinned private Valkey and original Python"]
async fn paired_lease_restart_and_index_repair() {
    let binary = Binary::pinned();
    let tenant = TenantId::new(TENANT).unwrap();
    let id = JobId::new(JOB).unwrap();
    let lease = keys::research("lease", &tenant, JOB).unwrap();
    let job_key = keys::research("job", &tenant, JOB).unwrap();
    let ready = keys::research_ready(&tenant);
    let recent = keys::research_recent(&tenant);
    for original_starts in [false, true] {
        let mut server = Store::start(&binary, None);
        let created = now(&server);
        let deadline = created.seconds() + 600.0;
        let job = ResearchJob::from_payload(ssx_json::json!({
            "job_id": JOB, "tenant": TENANT, "question": "offline lease fixture",
            "strategy": "broad", "created_at": created.seconds(), "deadline": deadline,
            "idempotency_key": "lease-intent",
            "queries": [{"index":0,"query":"offline fixture","intent":"general","engines":["fixture"]}]
        })).unwrap();
        let store = ResearchStore::new(server.native(), tenant.clone());
        assert!(store.create(&job).await.unwrap().1);
        let other_tenant = TenantId::new(BYSTANDER).unwrap();
        let other_store = ResearchStore::new(server.native(), other_tenant.clone());
        let mut other_job = job.clone();
        other_job.tenant = BYSTANDER.into();
        assert!(other_store.create(&other_job).await.unwrap().1);
        let other_key = keys::research("job", &other_tenant, JOB).unwrap();
        let other_ready = keys::research_ready(&other_tenant);
        let other_recent = keys::research_recent(&other_tenant);
        let other_authority = retained(&server, &other_key);
        let other_indexes = [index(&server, &other_ready), index(&server, &other_recent)];
        drop(other_store);
        let ttl = NonZeroU64::new(60).unwrap();
        let initial = if original_starts {
            original(&server, "short-claim", "")
                .as_str()
                .unwrap()
                .to_owned()
        } else {
            store
                .claim(
                    &id,
                    "native",
                    NonZeroU64::new(8).unwrap(),
                    &mut Tokens("first-generation"),
                    now(&server),
                    attempt,
                )
                .await
                .unwrap()
                .unwrap()
                .token
                .as_str()
                .to_owned()
        };
        let (initial_value, expiry) = retained(&server, &lease);
        assert_eq!(initial_value, initial.as_bytes());

        let saved = retained(&server, &job_key);
        let generation = server.run_id();
        let checkpoint = server.checkpoint();
        let checkpoint_digest = sha256(&checkpoint);
        drop(store);
        server.stop();
        let restarted = Store::start(&binary, Some(&checkpoint));
        assert_ne!(restarted.run_id(), generation);
        assert_eq!(retained(&restarted, &lease), (initial_value, expiry));
        assert_eq!(retained(&restarted, &job_key), saved);

        let store = ResearchStore::new(restarted.native(), tenant.clone());
        redis::cmd("SET")
            .arg("mcp:ready:v1:reconcile-lock")
            .arg("fixture-skip-scan")
            .arg("EX")
            .arg(10)
            .query::<()>(&mut restarted.connection())
            .unwrap();
        redis::cmd("ZADD")
            .arg(&ready)
            .arg(0)
            .arg(JOB)
            .query::<()>(&mut restarted.connection())
            .unwrap();
        assert!(original(&restarted, "ready", "").is_null());
        assert_ready_expiry(&restarted, &ready, expiry);
        assert_eq!(
            retained(&restarted, &lease),
            (initial.as_bytes().to_vec(), expiry)
        );
        redis::cmd("ZADD")
            .arg(&ready)
            .arg(0)
            .arg(JOB)
            .query::<()>(&mut restarted.connection())
            .unwrap();
        assert!(
            store
                .claim_next(
                    "native",
                    ttl,
                    &mut Tokens("competing-generation"),
                    now(&restarted),
                    attempt
                )
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(retained(&restarted, &job_key), saved);
        assert_ready_expiry(&restarted, &ready, expiry);
        assert_eq!(
            retained(&restarted, &lease),
            (initial.as_bytes().to_vec(), expiry)
        );

        let process_timeout = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            assert!(
                std::time::Instant::now() < process_timeout,
                "private Valkey did not reach the lease deadline"
            );
            let time = server_ms(&mut restarted.connection());
            if time > expiry {
                break;
            }
            tokio::time::sleep(Duration::from_millis(
                u64::try_from(expiry - time + 1).unwrap(),
            ))
            .await;
        }
        assert_eq!(
            redis::cmd("PEXPIRETIME")
                .arg(&lease)
                .query::<i64>(&mut restarted.connection())
                .unwrap(),
            -2
        );
        let stale = LeaseToken::new(initial.clone()).unwrap();
        assert!(matches!(
            store
                .mutate(&id, &stale, |job| {
                    job.initialize_budget(NATIVE_RESEARCH_CEILINGS)?;
                    assert!(job.reserve_attempt(
                        0,
                        AttemptId::new("expired-owner-charge")?,
                        now(&restarted)
                    )?);
                    Ok(())
                })
                .await,
            Err(Error::OwnershipLost)
        ));
        assert_eq!(
            original(&restarted, "stale", &initial),
            json!({"saved":false,"renewed":false})
        );
        assert_eq!(retained(&restarted, &job_key), saved);
        let successor = if original_starts {
            store
                .claim(
                    &id,
                    "native",
                    ttl,
                    &mut Tokens("second-generation"),
                    now(&restarted),
                    attempt,
                )
                .await
                .unwrap()
                .unwrap()
                .token
                .as_str()
                .to_owned()
        } else {
            original(&restarted, "claim", "")
                .as_str()
                .unwrap()
                .to_owned()
        };
        assert_ne!(successor, initial);
        assert!(original(&restarted, "claim", "").is_null());
        assert!(
            store
                .claim(
                    &id,
                    "native",
                    ttl,
                    &mut Tokens("third-generation"),
                    now(&restarted),
                    attempt
                )
                .await
                .unwrap()
                .is_none()
        );
        let successor_lease = retained(&restarted, &lease);
        let successor_job = retained(&restarted, &job_key);
        assert_eq!(
            original(&restarted, "stale", &initial),
            json!({"saved":false,"renewed":false})
        );
        assert!(matches!(
            store
                .mutate(&id, &stale, |_| panic!("stale claim admitted a charge"))
                .await,
            Err(Error::OwnershipLost)
        ));
        assert_eq!(
            store.renew(&id, &stale, ttl).await.unwrap(),
            Ownership::Lost
        );
        assert_eq!(store.release(&id, &stale).await.unwrap(), Ownership::Lost);
        assert_eq!(retained(&restarted, &lease), successor_lease);
        assert_eq!(retained(&restarted, &job_key), successor_job);

        redis::cmd("DEL")
            .arg(&ready)
            .arg(&recent)
            .query::<()>(&mut restarted.connection())
            .unwrap();
        store.repair_indexes(&id).await.unwrap();
        let recent_score: f64 = redis::cmd("ZSCORE")
            .arg(&recent)
            .arg(JOB)
            .query(&mut restarted.connection())
            .unwrap();
        let ready_score: f64 = redis::cmd("ZSCORE")
            .arg(&ready)
            .arg(JOB)
            .query(&mut restarted.connection())
            .unwrap();
        assert_eq!(recent_score, created.seconds());
        assert_eq!(original(&restarted, "recent", ""), json!([JOB]));
        let recent_jobs = store.list_recent(None, 2).await.unwrap();
        assert_eq!(recent_jobs.len(), 1);
        assert_eq!(recent_jobs[0].job_id, JOB);
        for key in [&ready, &recent] {
            let members: Vec<String> = redis::cmd("ZRANGE")
                .arg(key)
                .arg(0)
                .arg(-1)
                .query(&mut restarted.connection())
                .unwrap();
            assert_eq!(members, [JOB]);
        }
        assert!((ready_score - successor_lease.1 as f64 / 1000.0).abs() < 0.010);
        assert_eq!(retained(&restarted, &lease), successor_lease);
        assert_eq!(retained(&restarted, &job_key), successor_job);
        let JobRead::Found(final_job) = store.load(&id).await else {
            panic!("job missing")
        };
        assert_eq!(final_job.deadline.get(), deadline);
        // Deliberate two-writer negative control after releasing the fixture lease.
        let successor_token = LeaseToken::new(successor).unwrap();
        assert_eq!(
            store.release(&id, &successor_token).await.unwrap(),
            Ownership::Applied
        );
        let mut peer = original_command(&restarted, "race", "")
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut output = BufReader::new(peer.stdout.take().unwrap());
        let mut marker = String::new();
        output.read_line(&mut marker).unwrap();
        assert_eq!(marker, "ready\n");
        peer.stdin.take().unwrap().write_all(b"go\n").unwrap();
        let native = store
            .claim(
                &id,
                "native-race",
                ttl,
                &mut Tokens("race-generation"),
                now(&restarted),
                attempt,
            )
            .await;
        let mut result = peer.wait_with_output().unwrap();
        std::io::Read::read_to_end(&mut output, &mut result.stdout).unwrap();
        let peer = original_output(result);
        let native = native.unwrap();
        let original_won = !peer.is_null();
        assert_ne!(
            original_won,
            native.is_some(),
            "exactly one runtime must claim"
        );
        let winning_token = if original_won {
            peer.as_str().unwrap().to_owned()
        } else {
            native.unwrap().token.as_str().to_owned()
        };
        let race_lease = retained(&restarted, &lease);
        let race_job = retained(&restarted, &job_key);
        assert_eq!(race_lease.0, winning_token.as_bytes());
        assert_eq!(
            original(&restarted, "stale", successor_token.as_str()),
            json!({"saved":false,"renewed":false})
        );
        assert!(matches!(
            store
                .mutate(&id, &successor_token, |_| panic!(
                    "stale race token admitted a charge"
                ))
                .await,
            Err(Error::OwnershipLost)
        ));
        assert_eq!(retained(&restarted, &lease), race_lease);
        assert_eq!(retained(&restarted, &job_key), race_job);
        assert_eq!(retained(&restarted, &other_key), other_authority);
        assert_eq!(
            [
                index(&restarted, &other_ready),
                index(&restarted, &other_recent)
            ],
            other_indexes
        );
        let membership = index(&restarted, keys::RESEARCH_READY_TENANTS);
        let mut tenants: Vec<_> = membership.iter().map(|(name, _)| name.as_str()).collect();
        tenants.sort_unstable();
        assert_eq!(tenants, [BYSTANDER, TENANT]);
        println!(
            "{}",
            json!({"original_first":original_starts, "deadline":deadline,
            "lease_expiry_after_restart":expiry, "repaired_recent_score":recent_score,
            "repaired_ready_score":ready_score, "race_original_won":original_won,
            "checkpoint_sha256":checkpoint_digest, "job_retention_after_restart_ms":saved.1,
            "successor_lease_expiry_ms":successor_lease.1, "ready_tenants":tenants,
            "losers_fenced_before_and_after_reclaim":true, "stale_due_hint_refused":true,
            "private_race_exactly_one_claimant":true, "bystander_unchanged":true})
        );
    }
}
