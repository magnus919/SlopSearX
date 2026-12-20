//! G04 research rollback qualification using only processes and state it owns.
#![cfg(unix)]

#[path = "support/g04_research_operator.rs"]
mod operator_case;
#[path = "w07_support/valkey.rs"]
mod private_valkey;
#[path = "support/g04_research_rollback.rs"]
mod rollback;

use private_valkey::Server;
use rollback::{Plan, Retained, Stop, retained};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use ssx_application::snapshot::{
    SnapshotClock, SnapshotLookup, SnapshotRepository, SnapshotService, SnapshotTtl, SnapshotWrite,
};
use ssx_domain::{
    AttemptId, JobId, LeaseToken, QueryId, ScopeDecision, SearchResult, SearchSnapshot, SnapshotId,
    TenantId, WallClockExpiry, WallClockTimestamp,
    research::{LeadId, ResearchCeilings, ResearchJob},
};
use ssx_infra::valkey::{
    Ownership, TokenSource, Valkey, keys,
    research::{Claim, Error, JobRead, ResearchStore},
    snapshot::{RandomSnapshotIds, ValkeySnapshots},
};
use ssx_json::json;
use std::{
    fs,
    io::Read as _,
    num::NonZeroU64,
    os::unix::fs::{FileTypeExt as _, PermissionsExt as _},
    path::Path,
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio::{io::AsyncWriteExt as _, process::Command, time::timeout};

const TENANT: &str = "g04-workspace";
const OLD_JOB: &str = "g04-legacy-job";
const OLD_IDEM: &str = "legacy-request";
const JOB: &str = "g04-native-job";
const IDEM: &str = "native-request";
const SNAPSHOT: &str = "snap-001122334455";
const OLD_TOKEN: &str = "g04-interrupted-owner";
const NEW_TOKEN: &str = "g04-successor-owner";
const MARKER: &str = "ssx:g04:private-fixture";
const LEGACY_CREATE: &str =
    include_str!("../src/valkey/scripts/research_idempotent_create_script.lua");

fn tenant() -> TenantId {
    TenantId::new(TENANT).unwrap()
}

fn job_id() -> JobId {
    JobId::new(JOB).unwrap()
}

fn ttl(seconds: u64) -> NonZeroU64 {
    NonZeroU64::new(seconds).unwrap()
}

fn at(seconds: f64) -> WallClockTimestamp {
    WallClockTimestamp::new(seconds).unwrap()
}

fn server_time(connection: &mut redis::Connection) -> WallClockTimestamp {
    let (seconds, micros): (u64, u64) = redis::cmd("TIME").query(connection).unwrap();
    at(seconds as f64 + micros as f64 / 1_000_000.0)
}

fn hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn fixture_job(tenant: &str, id: &str, idem: &str, now: WallClockTimestamp) -> ResearchJob {
    ResearchJob::from_payload(json!({
        "job_id": id, "tenant": tenant, "question":"offline research fixture", "strategy":"broad",
        "created_at":now.seconds(),"deadline":now.seconds()+600.0, "idempotency_key":idem,
        "queries":[{"index":0,"query":"offline fixture","intent":"general","engines":["fixture"]}]
    }))
    .unwrap()
}

fn key(kind: &str, id: &str) -> String {
    keys::research(kind, &tenant(), id).unwrap()
}

fn image(server: &Server, key: &str) -> Retained {
    retained(&mut server.connection(), key).unwrap().unwrap()
}

fn lookup(server: &Server, key: &str) -> Option<Retained> {
    retained(&mut server.connection(), key).unwrap()
}

fn legacy_admit(server: &Server, candidate: &ResearchJob) -> (i64, String) {
    redis::cmd("EVAL")
        .arg(LEGACY_CREATE)
        .arg(2)
        .arg(key("idem", candidate.idempotency_key.as_deref().unwrap()))
        .arg(key("job", &candidate.job_id))
        .arg(86_400)
        .arg(ssx_json::to_vec(&candidate.to_payload().unwrap()).unwrap())
        .arg(ssx_json::to_vec(&json!({"job_id":candidate.job_id})).unwrap())
        .arg(&candidate.job_id)
        .query(&mut server.connection())
        .unwrap()
}

struct Tokens(&'static str);
impl TokenSource<JobId> for Tokens {
    fn next_token(&mut self) -> LeaseToken<JobId> {
        LeaseToken::new(self.0).unwrap()
    }
}

async fn claim(
    store: &ResearchStore,
    token: &'static str,
    now: WallClockTimestamp,
) -> Option<Claim> {
    store
        .claim(&job_id(), token, ttl(60), &mut Tokens(token), now, || {
            AttemptId::new("materialized-old-attempt").unwrap()
        })
        .await
        .unwrap()
}

async fn owned_job(store: &ResearchStore) -> ResearchJob {
    let JobRead::Found(job) = store.load(&job_id()).await else {
        panic!("authoritative fixture job missing");
    };
    *job
}

async fn reserve_without_settling(backend: Arc<Valkey>, now: WallClockTimestamp) {
    let store = ResearchStore::new(backend, tenant());
    let owner = claim(&store, OLD_TOKEN, now).await.unwrap();
    store
        .mutate(&job_id(), &owner.token, |job| {
            job.initialize_budget(ResearchCeilings {
                queries: 2,
                engines_per_query: 1,
                results: 2,
            })?;
            assert!(job.reserve_attempt(0, AttemptId::new("unknown-dispatch")?, now)?);
            Ok(())
        })
        .await
        .unwrap();
}

async fn recover_and_publish(backend: Arc<Valkey>, now: WallClockTimestamp) {
    let store = ResearchStore::new(backend.clone(), tenant());
    let owner = claim(&store, NEW_TOKEN, now).await.unwrap();
    assert_eq!(owner.job.budget_used["attempts"], 1);
    assert_eq!(owner.job.queries[0].attempts[0].state, "interrupted");
    let snapshot = SearchSnapshot::new(
        SnapshotId::new(SNAPSHOT).unwrap(),
        "offline fixture".into(),
        QueryId::new("g04-query").unwrap(),
        vec![SearchResult {
            url: "https://example.invalid/g04-result".into(),
            title: "synthetic retained evidence".into(),
            engine: "fixture".into(),
            ..Default::default()
        }],
        ScopeDecision {
            selected_engines: vec!["fixture".into()],
            ..Default::default()
        },
        tenant(),
        now,
        Some(WallClockExpiry::new(now.seconds() + 120.0).unwrap()),
    )
    .unwrap();
    let snapshots = ValkeySnapshots::new(backend);
    assert_eq!(
        snapshots.create(&snapshot, ttl(420)).await.unwrap(),
        SnapshotWrite::Stored
    );
    assert_eq!(
        snapshots.create(&snapshot, ttl(999)).await.unwrap(),
        SnapshotWrite::Exists
    );

    store
        .mutate(&job_id(), &owner.token, |job| {
            let attempt = AttemptId::new("recovered-dispatch")?;
            assert!(job.reserve_attempt(0, attempt.clone(), now)?);
            job.queries[0].state = "done".into();
            job.queries[0].cursor = Some(SNAPSHOT.into());
            job.queries[0].query_id = Some("g04-query".into());
            job.queries[0].result_count = 1;
            let lead = LeadId::new(format!("lead-v1-{}", "a".repeat(64)))?;
            job.finish_attempt(0, &attempt, Some(&[lead]), now)?;
            job.state = "partial".into();
            Ok(())
        })
        .await
        .unwrap();
    store
        .clear_ownership(&job_id(), &owner.token)
        .await
        .unwrap();
    assert_eq!(
        store.release(&job_id(), &owner.token).await.unwrap(),
        Ownership::Applied
    );
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    ParkAfterReservation,
    ContendForReservation,
    Reserve,
    Recover,
    Reverse,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Peer {
    url: String,
    marker: String,
    action: Action,
}

fn owned_socket(input: &Peer) {
    let socket = Path::new(input.url.strip_prefix("unix://").unwrap());
    let dir = socket.parent().unwrap();
    let prefix = match input.action {
        Action::ParkAfterReservation | Action::ContendForReservation => "g4-",
        _ => "w07-",
    };
    let fixture_name = dir
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix(prefix))
        .unwrap();
    assert_eq!(fixture_name.len(), 16);
    assert!(fixture_name.bytes().all(|byte| byte.is_ascii_hexdigit()));
    assert_eq!(socket.file_name().unwrap(), "s.sock");
    assert_eq!(
        dir.parent().unwrap().canonicalize().unwrap(),
        std::env::temp_dir().canonicalize().unwrap()
    );
    let directory = fs::symlink_metadata(dir).unwrap();
    assert!(directory.is_dir());
    assert_eq!(directory.permissions().mode() & 0o777, 0o700);
    let metadata = fs::symlink_metadata(socket).unwrap();
    assert!(metadata.file_type().is_socket());
    assert_eq!(metadata.permissions().mode() & 0o777, 0o700);
}

#[tokio::test]
#[ignore = "spawned only by the G04 private rehearsal with a parent-owned socket"]
async fn owned_worker_peer() {
    let mut raw = Vec::new();
    std::io::stdin().take(4097).read_to_end(&mut raw).unwrap();
    assert!(!raw.is_empty() && raw.len() <= 4096);
    let input: Peer = serde_json::from_slice(&raw).unwrap();
    owned_socket(&input);
    let mut connection = redis::Client::open(input.url.as_str())
        .unwrap()
        .get_connection_with_timeout(Duration::from_millis(500))
        .unwrap();
    let marker: String = redis::cmd("GET")
        .arg(MARKER)
        .query(&mut connection)
        .unwrap();
    assert_eq!(marker, input.marker);
    let backend = Arc::new(Valkey::new(&input.url, Duration::from_millis(500)).unwrap());
    let now = server_time(&mut connection);
    match input.action {
        Action::ParkAfterReservation => {
            reserve_without_settling(backend, now).await;
            // The parent must observe the charge, run the contender and reap us.
            std::future::pending::<()>().await;
        }
        Action::ContendForReservation => {
            let store = ResearchStore::new(backend, tenant());
            assert!(claim(&store, NEW_TOKEN, now).await.is_none());
            std::process::exit(78);
        }
        Action::Reserve => {
            reserve_without_settling(backend, now).await;
            // Deliberately exit between durable reservation and settlement.
            std::process::exit(76);
        }
        Action::Recover => recover_and_publish(backend, now).await,
        Action::Reverse => {
            let plan = Plan::capture(&mut connection).unwrap();
            assert_eq!(plan.reverse(&mut connection).unwrap(), 1);
            // Deliberately lose the acknowledgement to the supervising process.
            std::process::exit(77);
        }
    }
}

async fn spawn_peer(url: &str, marker: &str, action: Action) -> tokio::process::Child {
    let mut peer = Command::new(std::env::current_exe().unwrap())
        .args(["owned_worker_peer", "--exact", "--ignored", "--nocapture"])
        .env_remove("VALKEY_URL")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut stdin = peer.stdin.take().unwrap();
    stdin
        .write_all(
            &serde_json::to_vec(&Peer {
                url: url.into(),
                marker: marker.into(),
                action,
            })
            .unwrap(),
        )
        .await
        .unwrap();
    drop(stdin);
    peer
}

async fn run_peer(server: &Server, marker: &str, action: Action, exit: i32) {
    let peer = spawn_peer(server.url(), marker, action).await;
    let output = timeout(Duration::from_secs(12), peer.wait_with_output())
        .await
        .expect("G04 worker must exit within its fixture deadline")
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(exit),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

struct Clock(WallClockTimestamp);
impl SnapshotClock for Clock {
    fn now(&self) -> WallClockTimestamp {
        self.0
    }
}

#[tokio::test]
#[ignore = "run the G04 gate with pinned private Valkey"]
async fn g04_research_snapshot_handoff_and_rollback() {
    let server = Server::start();
    let start = std::time::Instant::now();
    let mut random = [0_u8; 24];
    aws_lc_rs::rand::fill(&mut random).unwrap();
    let marker = hash(&random);
    redis::cmd("SET")
        .arg(MARKER)
        .arg(&marker)
        .arg("EX")
        .arg(120)
        .query::<()>(&mut server.connection())
        .unwrap();
    let backend = Arc::new(server.store());
    let store = ResearchStore::new(backend.clone(), tenant());
    let now = server_time(&mut server.connection());

    // The accepted legacy Lua creates real older state. Native adoption must
    // retain the old alias, use the same ID, and leave its wall-clock horizon.
    let old_job = fixture_job(TENANT, OLD_JOB, OLD_IDEM, now);
    assert_eq!(legacy_admit(&server, &old_job), (1, OLD_JOB.into()));
    let old_alias = image(&server, &key("idem", OLD_IDEM));
    let (existing, created) = store.create(&old_job).await.unwrap();
    assert!(!created);
    assert_eq!(existing.job_id, OLD_JOB);
    assert_eq!(image(&server, &key("idem", OLD_IDEM)), old_alias);
    assert!(
        store
            .create(&fixture_job(TENANT, JOB, IDEM, now))
            .await
            .unwrap()
            .1
    );
    let v2_key = keys::research_idempotency_v2(&tenant(), IDEM);
    let v2 = image(&server, &v2_key);
    assert!(lookup(&server, &key("idem", IDEM)).is_none());

    run_peer(&server, &marker, Action::Reserve, 76).await;
    let clock = server_time(&mut server.connection());
    assert!(claim(&store, NEW_TOKEN, clock).await.is_none());
    let charged = owned_job(&store).await;
    assert_eq!(charged.budget_used["attempts"], 1);
    assert_eq!(charged.queries[0].attempts[0].state, "running");
    let stale = LeaseToken::new(OLD_TOKEN).unwrap();
    // Model elapsed lease time using Valkey expiry, without sleeping or
    // changing the host clock or any persisted job/evidence timestamp.
    assert!(
        redis::cmd("PEXPIREAT")
            .arg(key("lease", JOB))
            .arg(1)
            .query::<bool>(&mut server.connection())
            .unwrap()
    );
    assert_eq!(
        store.renew(&job_id(), &stale, ttl(60)).await.unwrap(),
        Ownership::Lost
    );

    run_peer(&server, &marker, Action::Recover, 0).await;
    assert_eq!(
        store.mutate(&job_id(), &stale, |_| Ok(())).await,
        Err(Error::OwnershipLost)
    );
    let completed = owned_job(&store).await;
    assert_eq!(completed.budget_used["attempts"], 2);
    assert_eq!(completed.budget_used["results"], 1);
    let attempts = &completed.queries[0].attempts;
    assert_eq!(attempts.len(), 2);
    assert_eq!(attempts[0].state, "interrupted");
    assert_eq!(attempts[0].attempt_id, "unknown-dispatch");
    assert!(
        attempts[0]
            .error
            .as_deref()
            .is_some_and(|detail| detail.contains("unknown"))
    );
    assert_eq!(attempts[1].cursor.as_deref(), Some(SNAPSHOT));
    let snapshot_id = SnapshotId::new(SNAPSHOT).unwrap();
    let snapshot_key = keys::snapshot(&tenant(), SNAPSHOT);
    let job_bytes = image(&server, &key("job", JOB));
    let snapshot_bytes = image(&server, &snapshot_key);

    // Repairable recent membership must not require reissuing a job or snapshot.
    let recent = keys::research_recent(&tenant());
    assert_eq!(
        redis::cmd("ZREM")
            .arg(&recent)
            .arg(JOB)
            .query::<u64>(&mut server.connection())
            .unwrap(),
        1
    );
    store.repair_indexes(&job_id()).await.unwrap();
    let census = store.census_page(0).await.unwrap();
    let job_digest = hash(&job_bytes.bytes);
    let native = census
        .records
        .iter()
        .find(|row| row.record_sha256.as_deref() == Some(job_digest.as_str()))
        .unwrap();
    assert_eq!(native.recent_score, Some(completed.created_at.get()));
    assert!(native.ready_score.is_none());
    assert_eq!(census.recent_index_members, 2);
    assert_eq!(census.ready_index_members, 1);

    // Stop Rust admission and join the workers before admitting rollback.
    run_peer(&server, &marker, Action::Reverse, 77).await;
    let mut new_connection = server.connection();
    let restarted = Plan::capture(&mut new_connection).unwrap();
    assert_eq!(restarted.reverse(&mut new_connection).unwrap(), 0);
    let projected = image(&server, &key("idem", IDEM));
    assert_eq!(projected, v2);
    assert_eq!(image(&server, &key("idem", OLD_IDEM)), old_alias);

    // Run the pinned legacy admission script after rollback. It returns the
    // existing canonical job rather than creating the proposed duplicate.
    let duplicate = fixture_job(TENANT, "g04-would-duplicate", IDEM, now);
    assert_eq!(legacy_admit(&server, &duplicate), (0, JOB.into()));
    assert!(lookup(&server, &key("job", "g04-would-duplicate")).is_none());
    assert_eq!(image(&server, &key("job", JOB)), job_bytes);
    assert_eq!(image(&server, &snapshot_key), snapshot_bytes);

    let snapshots = Arc::new(ValkeySnapshots::new(backend));
    let stored = snapshots
        .read(&tenant(), &snapshot_id)
        .await
        .unwrap()
        .unwrap();
    let expiry = stored.expires_at().unwrap().timestamp();
    let retention_margin_ms = snapshot_bytes.expiry_ms - (expiry.seconds() * 1000.0).floor() as i64;
    assert!((300_000..=301_000).contains(&retention_margin_ms));
    for (timestamp, expired) in [
        (expiry.seconds(), false),
        (expiry.seconds() + 0.001, true),
        (expiry.seconds() - 1.0, false),
    ] {
        let reader = SnapshotService::new(
            snapshots.clone(),
            Arc::new(Clock(at(timestamp))),
            Arc::new(RandomSnapshotIds),
            tenant(),
            SnapshotTtl::new(120).unwrap(),
        );
        let result = reader.read(&snapshot_id).await;
        if expired {
            assert!(matches!(result, SnapshotLookup::Expired { .. }));
        } else {
            assert!(
                matches!(result, SnapshotLookup::Found(snapshot) if snapshot.total() == 1 && snapshot.id() == &snapshot_id)
            );
        }
    }
    assert_eq!(image(&server, &snapshot_key), snapshot_bytes);
    println!(
        "G04_REHEARSAL {}",
        serde_json::json!({
            "case":"research_snapshot_handoff_and_rollback",
            "rollback":"legacy_admission_replayed",
            "legacy_source_job":OLD_JOB, "native_job":JOB, "snapshot":SNAPSHOT,
            "job_sha256":job_digest, "snapshot_sha256":hash(&snapshot_bytes.bytes),
            "legacy_alias_sha256":hash(&projected.bytes),
            "job_expiry_ms":job_bytes.expiry_ms, "snapshot_expiry_ms":snapshot_bytes.expiry_ms,
            "native_alias_expiry_ms":v2.expiry_ms, "legacy_alias_expiry_ms":projected.expiry_ms,
            "snapshot_retention_margin_ms":retention_margin_ms,
            "recent_members":census.recent_index_members, "ready_members":census.ready_index_members,
            "charged_attempts":completed.budget_used["attempts"], "unknown_attempt_preserved":true,
            "legacy_duplicate_created":false, "migration_restart_writes":0, "provider_calls":0,
            "elapsed_ms":start.elapsed().as_millis(),
            "synthetic_reverse_reader_inputs":{
                "job":String::from_utf8(job_bytes.bytes).unwrap(),
                "legacy_alias":String::from_utf8(projected.bytes).unwrap(),
                "snapshot":String::from_utf8(snapshot_bytes.bytes).unwrap(),
            }
        })
    );
}

fn set_retained(server: &Server, key: &str, record: &Retained) {
    redis::cmd("SET")
        .arg(key)
        .arg(&record.bytes)
        .arg("PXAT")
        .arg(record.expiry_ms)
        .query::<()>(&mut server.connection())
        .unwrap();
}

#[tokio::test]
#[ignore = "run the G04 gate with pinned private Valkey"]
async fn g04_refuses_unrepresentable_or_incomplete_rollback() {
    let server = Server::start();
    let now = server_time(&mut server.connection());
    let backend = Arc::new(server.store());
    let store = ResearchStore::new(backend.clone(), tenant());
    let mut connection = server.connection();
    for (job, idem) in [("safe-a", "a"), ("safe-z", "z")] {
        assert!(
            store
                .create(&fixture_job(TENANT, job, idem, now))
                .await
                .unwrap()
                .1
        );
    }
    let a = key("idem", "a");
    let z = key("idem", "z");
    let native_z = keys::research_idempotency_v2(&tenant(), "z");
    let preserved = image(&server, &native_z);
    let original = Plan::capture(&mut connection).unwrap();
    let conflict = Retained {
        bytes: b"{\"job_id\":\"other-job\"}".to_vec(),
        expiry_ms: preserved.expiry_ms,
    };
    set_retained(&server, &z, &conflict);
    assert_eq!(original.reverse(&mut connection), Err(Stop::Conflict));
    assert_eq!(image(&server, &z), conflict);
    assert!(lookup(&server, &a).is_none());

    let _: u64 = redis::cmd("DEL").arg(&z).query(&mut connection).unwrap();
    let unbound = key("idem", "unbound");
    set_retained(&server, &unbound, &conflict);
    assert_eq!(original.reverse(&mut connection), Err(Stop::Incomplete));
    assert_eq!(image(&server, &unbound), conflict);
    assert!(lookup(&server, &a).is_none());
    let _: u64 = redis::cmd("DEL")
        .arg(&unbound)
        .query(&mut connection)
        .unwrap();
    let live_lease = key("lease", "safe-a");
    let token = backend
        .acquire(&live_lease, &mut Tokens("still-owned"), ttl(60))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(original.reverse(&mut connection), Err(Stop::Changed));
    assert!(lookup(&server, &a).is_none() && lookup(&server, &z).is_none());
    assert_eq!(
        backend.release(&live_lease, &token).await.unwrap(),
        Ownership::Applied
    );
    let _: bool = redis::cmd("PEXPIREAT")
        .arg(&native_z)
        .arg(preserved.expiry_ms - 1)
        .query(&mut connection)
        .unwrap();
    assert_eq!(original.reverse(&mut connection), Err(Stop::Changed));
    assert!(lookup(&server, &a).is_none() && lookup(&server, &z).is_none());

    let _: u64 = redis::cmd("DEL")
        .arg(&native_z)
        .query(&mut connection)
        .unwrap();
    assert_eq!(
        Plan::capture(&mut connection).unwrap_err(),
        Stop::Incomplete
    );
    set_retained(&server, &native_z, &preserved);

    for (name, job, idem) in [
        (TENANT, "ambiguous-one", "shared:key"),
        ("g04-workspace:shared", "ambiguous-two", "key"),
    ] {
        let store = ResearchStore::new(backend.clone(), TenantId::new(name).unwrap());
        assert!(
            store
                .create(&fixture_job(name, job, idem, now))
                .await
                .unwrap()
                .1
        );
    }
    assert_eq!(
        Plan::capture(&mut connection).unwrap_err(),
        Stop::Unrepresentable
    );
    assert!(lookup(&server, "mcp:idem:g04-workspace:shared:key").is_none());
    assert!(lookup(&server, &a).is_none() && lookup(&server, &z).is_none());
    println!(
        "G04_REHEARSAL {}",
        serde_json::json!({
            "case":"refuses_unrepresentable_or_incomplete_rollback",
            "rollback":"refused",
            "controls":["legacy_conflict","unbound_legacy_alias","active_lease","changed_absolute_expiry","missing_native_alias","delimiter_collision"],
            "legacy_publications":0, "provider_calls":0,
        })
    );
}
