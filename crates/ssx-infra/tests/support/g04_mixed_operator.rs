//! One checkpoint crossing the same research, workflow and side-family boundary.
use super::{
    Binary, LATEST, ROLLBACK, SOURCE_CAPSULE, Store, Workspace, hash, interrupt_after_publish,
    persistent as persistence, workflows, *,
};
#[path = "g04_identity_legacy.rs"]
mod legacy_identity;
#[path = "g04_final_observations.rs"]
mod observations;

use serde_json::{Value, json};
use ssx_application::{
    browser_identity::BrowserIdentity,
    cache::{AnswerRepository, CacheEntry, CacheRepository},
    receipts::{CONTRACT, Cancellation, Insert, ReceiptRepository, Replay, Submission},
    saved::{SavedLimits, SavedPolicy, prepare_create},
    snapshot::SnapshotResultLookup,
};
use ssx_domain::{
    ArtifactKind, ArtifactRef, ResultId, SavedSearchId, StagedSearchId,
    browser_identity::{
        BrowserAdmission, BrowserAuditAction, BrowserContext, BrowserError, BrowserMembership,
        BrowserPrincipal, BrowserSecret,
    },
    canonical::composite_artifact_id,
    rate::{EngineKey, QuotaConfig, SharedCooldown},
};
use ssx_infra::{
    browser_identity::{
        BrowserAuthority, BrowserAuthorityConfig, BrowserKeys, OidcSettings, StaticBrowserDirectory,
    },
    saved_events::{
        EventPrincipal, EventPublisher, EventService, SavedBrowserControl, StaticEventAuthority,
        codec::ConsumerId, observations::NoopEventObserver,
    },
    valkey::{
        browser_identity::BrowserStore,
        cache::ValkeyCache,
        rate::DistributedQuota,
        retrieval::{RandomReceiptIds, ValkeyReceipts},
        saved::{
            SavedStore,
            events::{EventLimits, acknowledgement_key},
        },
        staged::{RecordRead, StagedStore},
    },
};
use std::{
    collections::BTreeMap,
    os::unix::process::{CommandExt as _, ExitStatusExt as _},
    process::{Child, ExitStatus},
    time::Instant,
};

const OWNER: &str = "zz:g04:mixed:fixture-writer";
const SNAP: &str = "snap-071625344352";
const RETIRED_SNAP: &str = "snap-194746353219";
const RETIRED_RECEIPT_IDEM: &str = "g04-source-physically-expired";
const SAVED: &str = "g04-mixed-source";
const STAGED: &str = "staged-g04-mixed";
const SAVED_LATEST: &str = "g04-mixed-native";
const STAGE_IDEM: &str = "g04-mixed-stage-request";
// The pinned legacy acknowledgement fixture writes this consumer.
const CONSUMER: &str = "g04-rollback-reader";
const RECEIPT_IDEM: &str = "g04-mixed-receipt";
const RECEIPT_DIGEST: &str = "g04-mixed-receipt-digest";
const RECEIPT_SECOND_IDEM: &str = "g04-mixed-receipt-fractional";
const FORWARD: &str = "forward.capsule";
const FORBIDDEN: &str = "forbidden.capsule";
const MUTATION: &str = "workflow.saved.ack";
const MUTATION_DONE: &str = "g04-mixed-acknowledged-request";
const MUTATION_PENDING: &str = "g04-mixed-pending-request";
const FIXTURE_ADMISSION_KEY: &str = "g04-mixed-audit-fixture-key-for-testing";

async fn mutation_authority(store: &Store<'_>) -> (BrowserAuthority, BrowserContext) {
    let secret = |value: &str| BrowserSecret::new(value.into()).unwrap();
    let context = BrowserContext {
        principal_id: "g04-mixed-principal".into(),
        tenant_id: workflows::tenant().as_str().into(),
        tenant_label: "G04 private fixture".into(),
        grants: BTreeSet::from([
            MUTATION.into(),
            BrowserAuditAction::SavedControl.token().into(),
        ]),
        principal_revision: 1,
        membership_revision: 1,
        generation: 1,
        csrf: secret("g04-mixed-test-only"),
    };
    let issuer = "https://issuer.example.invalid";
    let directory = StaticBrowserDirectory::new(vec![BrowserPrincipal {
        principal_id: context.principal_id.clone(),
        issuer: issuer.into(),
        subject: "g04-mixed-subject".into(),
        revision: 1,
        enabled: true,
        memberships: vec![BrowserMembership {
            tenant_id: context.tenant_id.clone(),
            display_name: context.tenant_label.clone(),
            grants: context.grants.clone(),
            revision: 1,
            enabled: true,
        }],
    }])
    .unwrap();
    let config = BrowserAuthorityConfig::new(
        OidcSettings::new(
            issuer.into(),
            "g04-mixed-fixture".into(),
            secret("g04-mixed-idp-test-only"),
            "https://portal.example.invalid/auth/callback".into(),
        )
        .unwrap(),
        BrowserKeys::new(secret("g04-mixed-browser-fixture-key-for-testing"), None).unwrap(),
        secret(FIXTURE_ADMISSION_KEY),
        Vec::new(),
    );
    let authority = BrowserAuthority::new(
        BrowserStore::new(store.native()),
        Arc::new(directory),
        config,
    )
    .await
    .unwrap();
    (authority, context)
}

async fn check_mutation_replay(store: &Store<'_>, digest: &str) {
    let (authority, context) = mutation_authority(store).await;
    let before: Vec<String> = redis::cmd("KEYS")
        .arg("portal:native:v1:*:mutation:*")
        .query(&mut store.connection())
        .unwrap();
    assert_eq!(before.len(), 2);
    let images: BTreeMap<_, _> = before
        .iter()
        .map(|key| (key.clone(), image(store, key)))
        .collect();
    assert!(matches!(
        authority
            .claim_mutation(&context, MUTATION, MUTATION_DONE, digest)
            .await
            .unwrap(),
        BrowserAdmission::Replay
    ));
    let changed_digest = hash(b"changed-request");
    for (key, request) in [(MUTATION_PENDING, digest), (MUTATION_DONE, &changed_digest)] {
        assert!(matches!(
            authority
                .claim_mutation(&context, MUTATION, key, request)
                .await,
            Err(BrowserError::Conflict)
        ));
    }
    let after: Vec<String> = redis::cmd("KEYS")
        .arg("portal:native:v1:*:mutation:*")
        .query(&mut store.connection())
        .unwrap();
    assert_eq!(
        images,
        after
            .iter()
            .map(|key| (key.clone(), image(store, key)))
            .collect()
    );
}

fn deadline(store: &Store<'_>, key: &str) -> i64 {
    redis::cmd("PEXPIRETIME")
        .arg(key)
        .query(&mut store.connection())
        .unwrap()
}

fn exists(store: &Store<'_>, key: &str) -> bool {
    redis::cmd("EXISTS")
        .arg(key)
        .query(&mut store.connection())
        .unwrap()
}

fn image(store: &Store<'_>, key: &str) -> (Vec<u8>, i64) {
    let (dump, expiry): (Vec<u8>, i64) = redis::cmd("EVAL_RO")
        .arg("return {redis.call('DUMP',KEYS[1]),redis.call('PEXPIRETIME',KEYS[1])}")
        .arg(1)
        .arg(key)
        .query(&mut store.connection())
        .unwrap();
    assert!(!dump.is_empty() && expiry > 0);
    (dump, expiry)
}

fn set_for(store: &Store<'_>, key: &str, value: &str, seconds: u64) {
    let written: String = redis::cmd("SET")
        .arg(key)
        .arg(value)
        .arg("EX")
        .arg(seconds)
        .arg("NX")
        .query(&mut store.connection())
        .unwrap();
    assert_eq!(written, "OK");
}

fn disconnected(connection: &mut redis::Connection) -> bool {
    let denied = redis::cmd("PING").query::<String>(connection).is_err();
    assert!(denied);
    denied
}

async fn denied_contender(url: &str, nonce: &str) -> bool {
    let contender = spawn_peer(url, nonce, Action::ContendForReservation).await;
    let output = timeout(Duration::from_secs(6), contender.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    let denied = output.status.code() == Some(78);
    assert!(
        denied,
        "second writer peer did not observe lease denial: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    denied
}

async fn interrupt_writer(
    store: &Store<'_>,
    research: &ResearchStore,
    workspace: &Workspace,
) -> Value {
    let mut nonce = [0_u8; 24];
    aws_lc_rs::rand::fill(&mut nonce).unwrap();
    let nonce = hash(&nonce);
    set_for(store, MARKER, &nonce, 120);
    let url = format!("unix://{}", store.socket().display());
    let mut owner = spawn_peer(&url, &nonce, Action::ParkAfterReservation).await;
    timeout(Duration::from_secs(6), async {
        loop {
            let job = owned_job(research).await;
            if job.budget_used.get("attempts") == Some(&1) {
                assert_eq!(job.queries[0].attempts[0].state, "running");
                return;
            }
            assert!(owner.try_wait().unwrap().is_none());
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("mixed writer did not commit the reservation");
    assert!(owner.try_wait().unwrap().is_none());
    let lease_key = key("lease", JOB);
    let lease_expiry = deadline(store, &lease_key);
    assert!(lease_expiry > persistence::server_ms(&mut store.connection()));
    let before = denied_contender(&url, &nonce).await;
    assert!(owner.try_wait().unwrap().is_none());
    refused_image(
        workspace,
        store,
        "live-worker.rdb",
        "undrained_research_authority",
    );
    owner.start_kill().unwrap();
    let status = timeout(Duration::from_secs(5), owner.wait())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status.signal(), Some(nix::libc::SIGKILL));
    let after = denied_contender(&url, &nonce).await;
    assert_eq!(deadline(store, &lease_key), lease_expiry);
    assert_eq!(owned_job(research).await.budget_used["attempts"], 1);
    let deleted: u8 = redis::cmd("DEL")
        .arg(MARKER)
        .query(&mut store.connection())
        .unwrap();
    assert_eq!(deleted, 1);
    json!({
        "first_process_reserved":true,
        "competing_process_denied_before_kill":before,
        "competing_process_denied_after_kill":after,
        "owner_terminated_by_signal":status.signal().unwrap(),
        "live_lease_absolute_expiry_ms":lease_expiry
    })
}

struct OperatorGroup(Child);

impl OperatorGroup {
    fn kill(&mut self) -> std::io::Result<ExitStatus> {
        // Negative PGID addresses only the group we created for this operator.
        let killed = Process::new("/bin/bash")
            .args(["-c", "kill -KILL -- \"-$1\"", "fixture-kill"])
            .arg(self.0.id().to_string())
            .status()?;
        if !killed.success() {
            return Err(std::io::Error::other(
                "could not stop the fixture process group",
            ));
        }
        self.0.wait()
    }
}

impl Drop for OperatorGroup {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.kill();
        }
    }
}

fn interrupt_before_publish(workspace: &Workspace) -> Value {
    fn shell_path(path: &Path) -> String {
        format!("'{}'", path.to_str().unwrap().replace('\'', "'\\''"))
    }

    let capsule = workspace.sha(SOURCE_CAPSULE);
    let source = workspace.sha(LATEST);
    let output = workspace.0.join(ROLLBACK);
    let output_missing =
        || fs::symlink_metadata(&output).is_err_and(|error| error.kind() == ErrorKind::NotFound);
    let name = "validation-barrier";
    let barrier = workspace.0.join(name);
    let real_valkey = PathBuf::from(std::env::var_os("SLOPSEARX_TEST_VALKEY_SERVER").unwrap());
    // The first launch is the pinned Valkey. The second receives the complete
    // projected RDB. Pause its launch before the operator can publish the name.
    let script = format!(
        r#"#!/bin/sh
set -eu
fixture={}
valkey={}
if (set -C; : > "$fixture/first-launch"); then
    exec "$valkey" "$@"
fi
while [ "$1" != --dir ]; do shift; done
test -s "$2/state.rdb"
printf '%s\n' "${{2##*/}}" > "$fixture/validation-stage.tmp"
/bin/mv "$fixture/validation-stage.tmp" "$fixture/validation-stage"
kill -STOP "$$"
exit 1
"#,
        shell_path(&workspace.0),
        shell_path(&real_valkey),
    );
    workspace.write(name, script.as_bytes());
    fs::set_permissions(&barrier, fs::Permissions::from_mode(0o500)).unwrap();
    let mut child = OperatorGroup(
        workspace
            .cmd_with_valkey(
                "mixed:migrate",
                SOURCE_CAPSULE,
                &["rollback", ROLLBACK],
                &barrier,
                &hash(script.as_bytes()),
            )
            .process_group(0)
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    let stage = loop {
        match fs::read_to_string(workspace.0.join("validation-stage")) {
            Ok(name) => break name,
            Err(error) if error.kind() == ErrorKind::NotFound => (),
            Err(error) => panic!("read the candidate validation barrier: {error}"),
        }
        assert!(
            child.0.try_wait().unwrap().is_none() && Instant::now() < deadline,
            "operator did not reach candidate validation before publication"
        );
        thread::sleep(Duration::from_millis(15));
    };
    let stage = stage.trim_end_matches('\n');
    assert!(stage.len() == 16 && stage.bytes().all(|byte| byte.is_ascii_hexdigit()));
    let before_kill = output_missing();
    assert!(before_kill);
    let signal = child.kill().unwrap().signal().unwrap();
    assert_eq!(signal, nix::libc::SIGKILL);
    let after_kill = output_missing();
    assert!(after_kill);
    let capsule_after = workspace.sha(SOURCE_CAPSULE);
    let source_after = workspace.sha(LATEST);
    assert_eq!(capsule, capsule_after);
    assert_eq!(source, source_after);
    let checkpoint = fs::read(workspace.0.join(stage).join("state.rdb")).unwrap();
    assert_ne!(hash(&checkpoint), source);
    let projected = "interrupted-projection.rdb";
    workspace.write(projected, &checkpoint);
    let inspected = workspace.run("mixed:inspect", projected, &[]);
    assert_eq!(inspected["status"], "inspected");
    json!({
        "operator_signal":signal,"output_absent_before_kill":before_kill,
        "output_absent_after_kill":after_kill,"input_capsule_sha256":capsule,
        "input_capsule_after_sha256":capsule_after,"source_rdb_sha256":source,
        "source_rdb_after_sha256":source_after,"private_projection":inspected
    })
}

fn elapsed(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_micros()).unwrap().max(1)
}

fn refused_image(workspace: &Workspace, store: &Store<'_>, checkpoint: &str, reason: &str) {
    workspace.write(checkpoint, &store.checkpoint());
    workspace.refused("mixed:export", checkpoint, &[FORBIDDEN], reason);
    assert!(!workspace.0.join(FORBIDDEN).exists());
}

fn drain_fixture_identity(store: &Store<'_>, identity: &legacy_identity::Legacy) -> Value {
    // Compare the complete fixture-owned retiring set before modifying any key.
    // The operator itself refuses these keys and never performs revocation.
    const DRAIN: &str = "
local n = #KEYS
if redis.call('GET',KEYS[1]) ~= 'legacy:1' then return 0 end
for i=2,n do
  if redis.call('GET',KEYS[i]) ~= ARGV[i-1] or
     redis.call('PEXPIRETIME',KEYS[i]) ~= tonumber(ARGV[n+i-2]) then return 0 end
end
return redis.call('DEL',unpack(KEYS))";
    let reader = identity.reader_input(store);
    let records = reader["records"].as_array().unwrap();
    let command = |wrong_deadline: bool| {
        let mut command = redis::cmd("EVAL");
        command.arg(DRAIN).arg(records.len() + 1).arg(OWNER);
        for record in records {
            command.arg(record["name"].as_str().unwrap());
        }
        for record in records {
            command.arg(record["raw"].as_str().unwrap());
        }
        for (index, record) in records.iter().enumerate() {
            command.arg(
                record["deadline_ms"].as_i64().unwrap() + i64::from(wrong_deadline && index == 0),
            );
        }
        command.query::<usize>(&mut store.connection()).unwrap()
    };
    assert_eq!(command(true), 0);
    assert_eq!(identity.reader_input(store), reader);
    assert_eq!(command(false), records.len() + 1);
    assert!(identity.keys.iter().all(|key| !exists(store, key)) && exists(store, &identity.audit));
    reader
}

async fn wait_for_expired_keys(store: &Store<'_>, keys: &[&str]) {
    let bound = Instant::now() + Duration::from_secs(7);
    loop {
        if keys.iter().all(|key| deadline(store, key) == -2) {
            return;
        }
        assert!(
            Instant::now() < bound,
            "private fixture deadlines did not elapse"
        );
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
}

fn receipt_index(result: &str) -> String {
    format!(
        "mcp:retrieval-receipt:v1:index:{}:{}",
        tenant(),
        hash(result.as_bytes())
    )
}

fn receipt_score(store: &Store<'_>, result: &str, id: &str) -> String {
    redis::cmd("ZSCORE")
        .arg(receipt_index(result))
        .arg(id)
        .query(&mut store.connection())
        .unwrap()
}

async fn put_snapshot(
    store: &Store<'_>,
    target: &SnapshotId,
    owner: &TenantId,
    now: WallClockTimestamp,
    logical_seconds: f64,
    physical_seconds: u64,
) {
    let snapshot = SearchSnapshot::new(
        target.clone(),
        "mixed checkpoint evidence".into(),
        QueryId::new("g04-mixed-query").unwrap(),
        vec![SearchResult {
            url: "https://example.invalid/mixed-evidence".into(),
            title: "retained private evidence".into(),
            engine: "wikipedia".into(),
            ..Default::default()
        }],
        ScopeDecision {
            selected_engines: vec!["wikipedia".into()],
            ..Default::default()
        },
        owner.clone(),
        now,
        Some(WallClockExpiry::new(now.seconds() + logical_seconds).unwrap()),
    )
    .unwrap();
    assert_eq!(
        ValkeySnapshots::new(store.native())
            .create(&snapshot, ttl(physical_seconds))
            .await
            .unwrap(),
        SnapshotWrite::Stored
    );
}

async fn put_receipt(
    store: &Store<'_>,
    result: &str,
    idem: &str,
    now: WallClockTimestamp,
) -> ssx_json::Value {
    let observation = ssx_json::json!({
        "contract":CONTRACT,"version":1,"result_id":result,
        "discovery":{"result_id":result,"verified":true},
        "attribution":{"retriever":"fixture","authenticated_tenant":tenant().as_str()},
        "observation":{"status":"failed","failure":{"code":"blocked","message":null},"passage_refs":[]},
        "observations_verified":false
    });
    let repository = ValkeyReceipts::new(store.native(), Arc::new(RandomReceiptIds));
    let Submission::Created(receipt) = repository
        .submit(Insert {
            tenant: &tenant(),
            result_id: result,
            idempotency_key: idem,
            digest: RECEIPT_DIGEST,
            receipt: &observation,
            now,
            cancellation: &Cancellation::default(),
        })
        .await
        .unwrap()
    else {
        panic!("mixed retrieval observation was not created");
    };
    receipt
}

async fn seed_receipt(store: &Store<'_>) -> (String, ssx_json::Value, Vec<Value>) {
    // Both samples come from an earlier whole second to avoid racing TIME.
    let epoch = (persistence::server_ms(&mut store.connection()) / 1000 - 2) as f64;
    let target = SnapshotId::new(SNAP).unwrap();
    put_snapshot(store, &target, &tenant(), at(epoch), 120.0, 420).await;
    let result = ResultId::new(target, 0).to_string();
    let mut written = Vec::new();
    let mut projections = Vec::new();
    for (idem, fraction, direction) in [
        (RECEIPT_IDEM, 0.123_443_3, "down"),
        (RECEIPT_SECOND_IDEM, 0.123_456_7, "up"),
    ] {
        let submitted = epoch + fraction;
        let row = put_receipt(store, &result, idem, at(submitted)).await;
        let id = row["receipt_id"].as_str().unwrap();
        let exact = receipt_score(store, &result, id);
        let encoded: String = redis::cmd("EVAL_RO")
            .arg("return cjson.encode(tonumber(ARGV[1]))")
            .arg(0)
            .arg(&exact)
            .query(&mut store.connection())
            .unwrap();
        let stored = row["submitted_at"].as_f64().unwrap();
        assert_eq!(exact.parse::<f64>().unwrap(), submitted);
        assert_eq!(encoded.parse::<f64>().unwrap(), stored);
        assert!(if direction == "down" {
            stored < submitted
        } else {
            stored > submitted
        });
        projections
            .push(json!({"direction": direction,"exact_score":exact,"stored_submitted_at":stored}));
        written.push(row);
    }
    let [receipt, _]: [ssx_json::Value; 2] = written.try_into().unwrap();
    (result, receipt, projections)
}

struct HistoricalReceipt {
    result: ResultId,
    data: ssx_json::Value,
    original_source_deadline: i64,
    durable: BTreeMap<String, (Vec<u8>, i64)>,
}

impl HistoricalReceipt {
    async fn seed(store: &Store<'_>) -> Self {
        let target = SnapshotId::new(RETIRED_SNAP).unwrap();
        let now = at((persistence::server_ms(&mut store.connection()) / 1000) as f64);
        // The private source expires naturally under a short fixture TTL.
        // The normal receipt producer still assigns its full retention.
        put_snapshot(store, &target, &tenant(), now, 1.0, 3).await;
        let original_source_deadline = deadline(store, &keys::snapshot(&tenant(), target.as_str()));
        assert!(original_source_deadline > persistence::server_ms(&mut store.connection()));
        let result = ResultId::new(target, 0);
        let result_id = result.to_string();
        let data = put_receipt(store, &result_id, RETIRED_RECEIPT_IDEM, now).await;
        let stem = format!("{}:{}", tenant(), hash(result_id.as_bytes()));
        let receipt = data["receipt_id"].as_str().unwrap();
        let idem = hash(RETIRED_RECEIPT_IDEM.as_bytes());
        let durable = [
            format!("mcp:retrieval-receipt:v1:horizon:{stem}"),
            receipt_index(&result_id),
            format!("mcp:retrieval-receipt:v1:receipt:{stem}:{receipt}"),
            format!("mcp:retrieval-receipt:v1:idem:{stem}:{idem}"),
        ]
        .into_iter()
        .map(|key| {
            let observed = image(store, &key);
            (key, observed)
        })
        .collect();
        Self {
            result,
            data,
            original_source_deadline,
            durable,
        }
    }

    async fn verify(&self, store: &Store<'_>) {
        let now = server_time(&mut store.connection());
        assert!(now.seconds() * 1000.0 >= self.original_source_deadline as f64);
        assert_eq!(
            deadline(
                store,
                &keys::snapshot(&tenant(), self.result.snapshot().as_str())
            ),
            -2
        );
        let reader = SnapshotService::new(
            Arc::new(ValkeySnapshots::new(store.native())),
            Arc::new(Clock(now)),
            Arc::new(RandomSnapshotIds),
            tenant(),
            SnapshotTtl::new(1).unwrap(),
        );
        assert!(matches!(
            reader.read_result(&self.result).await,
            SnapshotResultLookup::Missing
        ));
        let receipts = ValkeyReceipts::new(store.native(), Arc::new(RandomReceiptIds));
        assert_eq!(
            receipts
                .replay(
                    &tenant(),
                    &self.result.to_string(),
                    RETIRED_RECEIPT_IDEM,
                    RECEIPT_DIGEST,
                    now,
                    &Cancellation::default()
                )
                .await
                .unwrap(),
            Replay::Replayed(self.data.clone())
        );
        for (key, expected) in &self.durable {
            assert_eq!(&image(store, key), expected);
        }
    }

    fn reader_input(&self) -> Value {
        let physical_deadlines: BTreeMap<_, _> = self
            .durable
            .iter()
            .map(|(key, (_, expires))| (key, *expires))
            .collect();
        json!({
            "tenant":tenant().as_str(),"result_id":self.result.to_string(),
            "receipt_id":self.data["receipt_id"].as_str().unwrap(),
            "idem":RETIRED_RECEIPT_IDEM,"request_digest":RECEIPT_DIGEST,
            "expires_at":self.data["expires_at"].as_f64().unwrap(),
            "physical_deadlines":physical_deadlines,
            "original_snapshot_absolute_expiry_ms":self.original_source_deadline
        })
    }
}

async fn verify_clock(store: &Store<'_>, result: &str, receipt: &ssx_json::Value) {
    let target = SnapshotId::new(SNAP).unwrap();
    let snapshots = Arc::new(ValkeySnapshots::new(store.native()));
    let retained = snapshots.read(&tenant(), &target).await.unwrap().unwrap();
    let expires = retained.expires_at().unwrap().timestamp().seconds();
    let receipt_expires = receipt["expires_at"].as_f64().unwrap();
    let repository = ValkeyReceipts::new(store.native(), Arc::new(RandomReceiptIds));
    for (clock, expired) in [
        (expires - 1.0, false),
        (receipt_expires + 1.0, true),
        (expires - 1.0, false),
    ] {
        let reader = SnapshotService::new(
            snapshots.clone(),
            Arc::new(Clock(at(clock))),
            Arc::new(RandomSnapshotIds),
            tenant(),
            SnapshotTtl::new(120).unwrap(),
        );
        let snapshot = reader.read(&target).await;
        if expired {
            assert!(matches!(snapshot, SnapshotLookup::Expired { .. }));
        } else {
            assert!(
                matches!(snapshot,SnapshotLookup::Found(retained) if retained.id()==&target && retained.total()==1)
            );
        }
        let replay = repository
            .replay(
                &tenant(),
                result,
                RECEIPT_IDEM,
                RECEIPT_DIGEST,
                at(clock),
                &Cancellation::default(),
            )
            .await
            .unwrap();
        assert_eq!(
            replay,
            if expired {
                Replay::Missing
            } else {
                Replay::Replayed(receipt.clone())
            }
        );
    }
}

async fn resolved_old_writer_case(binary: &Binary) -> Value {
    let workspace = Workspace::new();
    let mut native = Store::start(binary, None);
    let mut native_peer = native.connection();
    let (authority, context) = mutation_authority(&native).await;
    let search = workflows::search_policy();
    let auth = BTreeMap::from([("wikipedia".into(), false)]);
    let limits = SavedLimits::default();
    let policy = SavedPolicy {
        search: &search,
        saved_granted: true,
        auth_configured: &auth,
        limits: &limits,
    };
    let saved = SavedStore::new(native.native(), workflows::tenant());
    let (report, _) = workflows::publish(&saved, &policy, SAVED).await;
    // The mixed profile requires a saved definition and its staged workflow family.
    let stage_epoch = saved.now().await.unwrap().floor() - 2.0 + 0.123_456_7;
    let stage = workflows::staged_record(&report, &search, stage_epoch, STAGED);
    workflows::legacy_stage(&native, &stage, stage_epoch, STAGE_IDEM);
    let id = SavedSearchId::new(SAVED).unwrap();
    let before = saved.load(&id).await.unwrap().unwrap();
    assert!(!before.paused);
    let grant = BrowserAuditAction::SavedControl.token();
    let idem = "g04-old-writer-pause-request";
    let digest = hash(
        format!(
            "saved_search\0{SAVED}\0pause\0{}\0\0\0triangulate",
            before.revision
        )
        .as_bytes(),
    );
    let BrowserAdmission::Claimed(claim) = authority
        .claim_mutation(&context, grant, idem, &digest)
        .await
        .unwrap()
    else {
        panic!("native writer must own the saved control claim");
    };
    let guard_keys: Vec<String> = redis::cmd("KEYS")
        .arg("portal:native:v1:*:mutation:*")
        .query(&mut native.connection())
        .unwrap();
    let [guard] = guard_keys.as_slice() else {
        panic!("one real native saved control guard required");
    };
    let authority_digest = guard.split(':').nth(3).unwrap();
    let witness = json!({
        "schema": 1, "authority_digest": authority_digest, "admission_key": FIXTURE_ADMISSION_KEY,
        "commands": [{"principal_id": context.principal_id, "tenant_id": context.tenant_id,
            "idempotency": idem, "saved_id": SAVED, "expected_revision": before.revision, "paused": true}]
    });
    workspace.write(
        "old-writer-witness.json",
        &serde_json::to_vec(&witness).unwrap(),
    );
    let witness_sha = workspace.sha("old-writer-witness.json");
    let witness_args = ["old-writer-witness.json", witness_sha.as_str()];
    workspace.write("pending.rdb", &native.checkpoint());
    workspace.run("mixed:export", "pending.rdb", &["pending.capsule"]);
    workspace.run(
        "mixed:migrate",
        "pending.capsule",
        &["rollback", "pending-reverse.capsule"],
    );
    workspace.refused(
        "mixed:check-old-writer",
        "pending-reverse.capsule",
        &witness_args,
        "old_writer_hold_unknown_native_outcome",
    );

    let principal = EventPrincipal::new(workflows::tenant(), context.principal_id.clone()).unwrap();
    let service = EventService::new(
        saved.clone(),
        &principal,
        EventPublisher {
            limits: EventLimits::default(),
            authority: Arc::new(StaticEventAuthority {
                search: workflows::search_policy(),
                events_granted: true,
                saved_granted: true,
            }),
            observer: Arc::new(NoopEventObserver),
        },
    );
    let request = SavedBrowserControl {
        id: &id,
        principal: principal.subject(),
        idempotency: idem,
        revision: before.revision,
        paused: true,
    };
    service
        .control_from_browser(&request, &policy)
        .await
        .unwrap();
    let outcome = saved.load(&id).await.unwrap().unwrap();
    service
        .control_from_browser(&request, &policy)
        .await
        .unwrap();
    assert_eq!(
        saved.load(&id).await.unwrap().unwrap().revision,
        outcome.revision
    );
    assert_eq!(outcome.revision, before.revision + 1);
    assert!(outcome.paused);
    let retained_run = before.latest_run_id.as_ref().unwrap();
    assert!(outcome.latest_run_id.is_none());
    assert_eq!(report["search_id"], SAVED);
    assert_eq!(report["run_id"].as_str(), Some(retained_run.as_str()));
    assert_eq!(report["revision"].as_u64(), Some(before.revision));
    // Even a durable outcome without an acknowledged guard completion stays held.
    workspace.write("unknown.rdb", &native.checkpoint());
    workspace.run("mixed:export", "unknown.rdb", &["unknown.capsule"]);
    let bad_expiry = workspace.reopen(binary, "unknown.capsule");
    let definition_index = keys::saved("definitions", &workflows::tenant(), None).unwrap();
    let changed: usize = redis::cmd("ZADD")
        .arg(&definition_index)
        .arg("XX")
        .arg("CH")
        .arg(outcome.expires_at.get() + 0.01)
        .arg(SAVED)
        .query(&mut bad_expiry.connection())
        .unwrap();
    assert_eq!(changed, 1);
    refused_image(
        &workspace,
        &bad_expiry,
        "retained-report-wrong-expiry.rdb",
        "saved_index_score_mismatch",
    );
    drop(bad_expiry);

    // A failed run may rewrite the expiry before any report has been published.
    let reportless = workspace.reopen(binary, "unknown.capsule");
    let store = SavedStore::new(reportless.native(), workflows::tenant());
    let reportless_id = SavedSearchId::new("g04-reportless-reset").unwrap();
    let prepared = prepare_create(
        &policy,
        workflows::tenant().as_str(),
        reportless_id.as_str(),
        &ssx_json::json!({"query":"unpublished synthetic run","engines":["wikipedia"],
            "interval_seconds":3600,"start_immediately":true,"expires_in_seconds":14400,
            "retention_seconds":7200}),
        stage_epoch,
    )
    .unwrap();
    assert!(store.create(&prepared).await.unwrap());
    let before_claim = store.load(&reportless_id).await.unwrap().unwrap();
    let schedule_claim = store.claim_fresh(&reportless_id).await.unwrap().unwrap();
    assert!(store.release(&schedule_claim).await.unwrap());
    let reset = store
        .pause(&reportless_id, before_claim.revision, true, &policy)
        .await
        .unwrap();
    assert!(reset.latest_run_id.is_none());
    assert_ne!(reset.expires_at.get(), before_claim.expires_at.get());
    let report_index = keys::saved(
        "reports",
        &workflows::tenant(),
        Some(reportless_id.as_str()),
    )
    .unwrap();
    let report_count: usize = redis::cmd("EXISTS")
        .arg(report_index)
        .query(&mut reportless.connection())
        .unwrap();
    assert_eq!(report_count, 0);
    let original_score: f64 = redis::cmd("ZSCORE")
        .arg(&definition_index)
        .arg(reportless_id.as_str())
        .query(&mut reportless.connection())
        .unwrap();
    assert_eq!(original_score, before_claim.expires_at.get());
    workspace.write("reportless-reset.rdb", &reportless.checkpoint());
    workspace.run(
        "mixed:export",
        "reportless-reset.rdb",
        &["reportless-reset.capsule"],
    );
    drop(reportless);
    workspace.run(
        "mixed:migrate",
        "unknown.capsule",
        &["rollback", "unknown-reverse.capsule"],
    );
    workspace.refused(
        "mixed:check-old-writer",
        "unknown-reverse.capsule",
        &witness_args,
        "old_writer_hold_unknown_native_outcome",
    );

    authority
        .finish_mutation(&context, grant, idem, &digest, &claim)
        .await
        .unwrap();
    let guard_image = image(&native, guard);
    let definition = keys::saved("definition", &workflows::tenant(), Some(SAVED)).unwrap();
    let saved_image = image(&native, &definition);
    let expiry_index_image = image(&native, &definition_index);
    let report_key = keys::saved(
        "report",
        &workflows::tenant(),
        Some(&format!("{SAVED}:{retained_run}")),
    )
    .unwrap();
    let report_image = image(&native, &report_key);
    let definition_bytes: Vec<u8> = redis::cmd("GET")
        .arg(&definition)
        .query(&mut native.connection())
        .unwrap();
    let receipt_keys: Vec<String> = redis::cmd("KEYS")
        .arg("portal:saved-control:v1:*")
        .query(&mut native.connection())
        .unwrap();
    let [durable_key] = receipt_keys.as_slice() else {
        panic!("one durable ordinary command receipt required");
    };
    let durable_image = image(&native, durable_key);
    let durable_bytes: Vec<u8> = redis::cmd("GET")
        .arg(durable_key)
        .query(&mut native.connection())
        .unwrap();
    let captured = native.checkpoint();
    native.stop();
    assert!(
        redis::cmd("PING")
            .query::<String>(&mut native_peer)
            .is_err()
    );
    workspace.write("resolved.rdb", &captured);
    workspace.run("mixed:export", "resolved.rdb", &["resolved.capsule"]);
    workspace.run(
        "mixed:migrate",
        "resolved.capsule",
        &["rollback", "resolved-reverse.capsule"],
    );
    let projection_sha = workspace.sha("resolved-reverse.capsule");
    let receipt = workspace.run(
        "mixed:check-old-writer",
        "resolved-reverse.capsule",
        &witness_args,
    );
    assert_eq!(receipt["status"], "retained_saved_pause_outcomes_resolved");
    assert_eq!(receipt["sha256"], projection_sha);
    assert_eq!(receipt["witness_sha256"], witness_sha);
    assert_eq!(workspace.sha("resolved-reverse.capsule"), projection_sha);
    let mut wrong = witness.clone();
    wrong["commands"][0]["idempotency"] = json!("not-the-captured-identity");
    workspace.write("wrong-witness.json", &serde_json::to_vec(&wrong).unwrap());
    workspace.refused(
        "mixed:check-old-writer",
        "resolved-reverse.capsule",
        &["wrong-witness.json", &workspace.sha("wrong-witness.json")],
        "old_writer_guard_identity_mismatch",
    );
    let mut wrong = witness;
    wrong["commands"][0]["expected_revision"] = json!(before.revision + 1);
    workspace.write("wrong-request.json", &serde_json::to_vec(&wrong).unwrap());
    workspace.refused(
        "mixed:check-old-writer",
        "resolved-reverse.capsule",
        &["wrong-request.json", &workspace.sha("wrong-request.json")],
        "old_writer_request_mismatch",
    );
    let reverse = workspace.reopen(binary, "resolved-reverse.capsule");
    assert_eq!(image(&reverse, guard), guard_image);
    assert_eq!(image(&reverse, &definition), saved_image);
    assert_eq!(image(&reverse, &definition_index), expiry_index_image);
    assert_eq!(image(&reverse, &report_key), report_image);
    assert_eq!(image(&reverse, durable_key), durable_image);
    let checkpoint = reverse.checkpoint();
    json!({"receipt":receipt,"witness_sha256":witness_sha,"old_native_channel_refused":true,
        "tenant":context.tenant_id,"principal_id":context.principal_id,"idempotency":idem,
        "saved_id":SAVED,"expected_revision":before.revision,"resolved_revision":outcome.revision,
        "checkpoint_sha256":hash(&checkpoint),"checkpoint_hex":persistence::checkpoint_hex(&checkpoint),
        "definition_sha256":hash(&definition_bytes),"guard_expiry_ms":guard_image.1,
        "command_receipt_key":durable_key,"command_receipt_sha256":hash(&durable_bytes),
        "command_receipt_expiry_ms":durable_image.1})
}

#[tokio::test]
#[ignore = "run the explicit G04 private mixed checkpoint operator gate"]
async fn mixed_checkpoint_operator_preserves_dispositions() {
    let binary = Binary::pinned();
    let authority_readiness = resolved_old_writer_case(&binary).await;
    let workspace = Workspace::new();
    let mut old = Store::start(&binary, None);
    let old_run = old.run_id();
    let mut old_peer = old.connection();
    let old_tenant = TenantId::new(CASE_TENANT).unwrap();
    let old_job = fixture_job(
        CASE_TENANT,
        OLD_JOB,
        OLD_IDEM,
        server_time(&mut old.connection()),
    );
    assert_eq!(
        legacy(&mut old.connection(), &old_job, false),
        (1, OLD_JOB.into())
    );
    let policy = workflows::search_policy();
    let auth = BTreeMap::from([("wikipedia".into(), false)]);
    let limits = SavedLimits::default();
    let saved_policy = SavedPolicy {
        search: &policy,
        saved_granted: true,
        auth_configured: &auth,
        limits: &limits,
    };
    let saved_tenant = workflows::tenant();
    let saved = SavedStore::new(old.native(), saved_tenant.clone());
    let (report, first) = workflows::publish(&saved, &saved_policy, SAVED).await;
    let stage_epoch = saved.now().await.unwrap().floor() - 2.0 + 0.123_456_7;
    let stage = workflows::staged_record(&report, &policy, stage_epoch, STAGED);
    assert_eq!(report["search_id"].as_str(), Some(SAVED));
    let source_run = report["run_id"].as_str().unwrap();
    let source_key = keys::saved(
        "report",
        &saved_tenant,
        Some(&format!("{SAVED}:{source_run}")),
    )
    .unwrap();
    let source_image = workflows::payload_and_deadline(&old, &source_key);
    assert_eq!(source_image.0, ssx_json::to_vec(&report).unwrap());
    assert_eq!(
        stage.value()["composition"]["source"]["details"]["search_id"].as_str(),
        Some(SAVED)
    );
    let staged_key = workflows::legacy_stage(&old, &stage, stage_epoch, STAGE_IDEM);
    let stream = keys::saved("events", &saved_tenant, None).unwrap();
    let legacy_ack = keys::saved("event-ack", &saved_tenant, Some(CONSUMER)).unwrap();
    workflows::legacy_ack(&old, &first, &legacy_ack, &stream);
    let original_ack = workflows::payload_and_deadline(&old, &legacy_ack);
    let (result, receipt, receipt_projections) = seed_receipt(&old).await;
    let historical_receipt = HistoricalReceipt::seed(&old).await;
    let receipt_key = format!(
        "mcp:retrieval-receipt:v1:receipt:{}:{}:{}",
        tenant(),
        hash(result.as_bytes()),
        receipt["receipt_id"].as_str().unwrap()
    );

    let cache = ValkeyCache::new(old.native());
    let search_key = format!("search:v2:{}", hash(b"mixed canonical"));
    let answer_key = format!("answer:v2:{}", hash(b"mixed answer"));
    let suggestion_key = format!("suggest:{}", hash(b"mixed suggestion"));
    let entry = CacheEntry::Negative {
        timestamp: Some(at(
            (persistence::server_ms(&mut old.connection()) / 1000) as f64
        )),
    };
    cache.write(&search_key, &entry, ttl(600)).await.unwrap();
    let answer = ssx_json::json!({"answer":"synthetic derived answer"});
    cache
        .write_answer(&answer_key, &answer, ttl(600))
        .await
        .unwrap();
    set_for(
        &old,
        &suggestion_key,
        r#"{"suggestions":["synthetic suggestion"]}"#,
        600,
    );
    let cooldown_key = "ratelimit:upstream-cooldown:wikipedia";
    let engine = EngineKey::new("wikipedia").unwrap();
    let quotas = DistributedQuota::new(old.native(), QuotaConfig::new(1.0, 2.5).unwrap());
    assert_eq!(quotas.publish_cooldown(&engine, 120.0).await.unwrap(), 120);
    let window = quotas.acquire(&engine, 1).await.unwrap();
    assert!(window.allowed);
    set_for(&old, OWNER, "legacy:1", 600);
    let identity = legacy_identity::Legacy::seed(&old, false).unwrap();
    let retained_observations = observations::seed_legacy(&old);
    let audit = retained_observations["stream"]["key"].as_str().unwrap();
    let stats = retained_observations["hash"]["key"].as_str().unwrap();
    let pending = format!(
        "portal:mutation:v1:{}",
        hash(b"mixed legacy uncertain portal")
    );
    let completed = format!(
        "portal:mutation:v1:{}",
        hash(b"mixed legacy completed portal")
    );
    for (guard, state) in [(&pending, "pending"), (&completed, "done")] {
        let value = json!({"state":state,"request_digest":hash(b"mixed mutation request"),
            "claim_id":"g04-mixed-claim","result":(state=="done").then(|| json!({"status":"acknowledged"}))});
        set_for(&old, guard, &value.to_string(), 600);
    }
    let stored_receipt_index = receipt_index(&result);
    let source_names: [&str; 11] = [
        &stored_receipt_index,
        &receipt_key,
        &search_key,
        &answer_key,
        &suggestion_key,
        &identity.audit,
        &pending,
        &completed,
        audit,
        stats,
        cooldown_key,
    ];
    let source_side = source_names.map(|key| image(&old, key));

    // Deliberately leave one incompatible family per refused image.
    let authority_archive = old.checkpoint();
    workspace.write("old-authorities.rdb", &authority_archive);
    workspace.refused(
        "mixed:export",
        "old-authorities.rdb",
        &[FORBIDDEN],
        "mixed_undrained_identity_authority",
    );

    let drain = drain_fixture_identity(&old, &identity);
    // Re-establish a deterministic live quota observation independent of scheduler latency.
    let renewed = quotas.acquire(&engine, 1).await.unwrap();
    refused_image(
        &workspace,
        &old,
        "live-window.rdb",
        "mixed_undrained_quota_window",
    );
    let retired_snapshot_key = keys::snapshot(&tenant(), RETIRED_SNAP);
    wait_for_expired_keys(
        &old,
        &[
            &window.bucket_key,
            &renewed.bucket_key,
            &identity.quota,
            &retired_snapshot_key,
        ],
    )
    .await;
    historical_receipt.verify(&old).await;

    workspace.write("legacy.rdb", &old.checkpoint());
    old.stop();
    let old_disconnected = disconnected(&mut old_peer);
    let source = workspace.run("mixed:export", "legacy.rdb", &["legacy.capsule"]);
    workspace.run("mixed:validate", "legacy.capsule", &[]);
    assert_eq!(source["observations"]["mixed"]["pending_mutations"], 1);
    assert_eq!(
        source["observations"]["mixed"]["retained_receipts_without_snapshot"],
        1
    );
    assert_eq!(
        source["observations"]["mixed"]["kinds"],
        json!({
            "retrieval_horizon":2,"retrieval_index":2,"retrieval_receipt":3,"retrieval_idempotency":3,
            "canonical_cache":1,"answer_cache":1,"suggestion_cache":1,"cooldown":1,
            "portal_mutation":2,"portal_audit":1,"query_audit":1,"engine_stats":1
        })
    );
    let start = Instant::now();
    let forward = workspace.run("mixed:migrate", "legacy.capsule", &["forward", FORWARD]);
    let forward_reconciled = workspace.run(
        "mixed:reconcile",
        "legacy.capsule",
        &[FORWARD, &workspace.sha(FORWARD)],
    );
    assert_eq!(forward["observations"], forward_reconciled["observations"]);
    assert_eq!(
        forward["observations"]["mixed"],
        source["observations"]["mixed"]
    );
    assert_eq!(forward["aliases_added"], 1);
    assert_eq!(forward["acknowledgement_aliases_projected"], 1);
    let mut native = workspace.reopen(&binary, FORWARD);
    assert_ne!(native.run_id(), old_run);
    assert_eq!(source_names.map(|key| image(&native, key)), source_side);
    assert!(identity.keys.iter().all(|key| !exists(&native, key)));
    let forward_us = elapsed(start);
    let native_ack = acknowledgement_key(&saved_tenant, &ConsumerId::new(CONSUMER).unwrap());
    assert_eq!(
        workflows::payload_and_deadline(&native, &native_ack),
        original_ack
    );
    verify_clock(&native, &result, &receipt).await;
    historical_receipt.verify(&native).await;
    let cache = ValkeyCache::new(native.native());
    assert!(matches!(
        cache.read(&search_key).await.unwrap(),
        Some(CacheEntry::Negative { .. })
    ));
    assert_eq!(cache.read_answer(&answer_key).await.unwrap(), Some(answer));
    assert!(matches!(
        DistributedQuota::new(native.native(), QuotaConfig::new(1.0, 2.5).unwrap())
            .cooldown(&engine)
            .await
            .unwrap(),
        SharedCooldown::Active { .. }
    ));
    let store = ResearchStore::new(native.native(), old_tenant.clone());
    assert!(
        matches!(store.find_by_idempotency(OLD_IDEM).await,JobRead::Found(job) if job.job_id == OLD_JOB)
    );
    let research = ResearchStore::new(native.native(), tenant());
    assert!(
        research
            .create(&fixture_job(
                TENANT,
                JOB,
                IDEM,
                server_time(&mut native.connection())
            ))
            .await
            .unwrap()
            .1
    );
    let writer_contest = interrupt_writer(&native, &research, &workspace).await;
    let _: bool = redis::cmd("PEXPIREAT")
        .arg(key("lease", JOB))
        .arg(1)
        .query(&mut native.connection())
        .unwrap();
    recover_and_publish(native.native(), server_time(&mut native.connection())).await;
    let charged = owned_job(&research).await;
    assert_eq!(charged.budget_used["attempts"], 2);
    assert_eq!(charged.queries[0].attempts[0].state, "interrupted");

    let backend = native.native();
    let staged = StagedStore::new(&backend);
    let read_time = at(stage_epoch);
    let RecordRead::Found(stage_replay) = staged
        .find_by_idempotency(&saved_tenant, STAGE_IDEM, read_time)
        .await
        .unwrap()
    else {
        panic!("mixed staged source not retained");
    };
    assert_eq!(stage_replay, stage);
    let owner = staged
        .claim(
            &saved_tenant,
            &StagedSearchId::new(STAGED).unwrap(),
            LeaseToken::new("g04-mixed-owner").unwrap(),
            "g04-mixed-attempt",
            read_time,
        )
        .await
        .unwrap()
        .unwrap();
    refused_image(
        &workspace,
        &native,
        "live-staged.rdb",
        "undrained_workflow_authority",
    );
    let completion = workflows::completed_stage(&owner);
    assert!(
        staged
            .save_owned(&owner, &completion, read_time)
            .await
            .unwrap()
    );
    assert!(
        !staged
            .save_owned(&owner, &completion, read_time)
            .await
            .unwrap()
    );
    let saved = SavedStore::new(native.native(), saved_tenant.clone());
    let (report, latest_cursor) = workflows::publish(&saved, &saved_policy, SAVED_LATEST).await;
    assert!(latest_cursor > first);
    let mutation_digest = hash(latest_cursor.as_str().as_bytes());
    let (authority, context) = mutation_authority(&native).await;
    let BrowserAdmission::Claimed(claim) = authority
        .claim_mutation(&context, MUTATION, MUTATION_DONE, &mutation_digest)
        .await
        .unwrap()
    else {
        panic!("new saved ack guard did not claim");
    };
    assert!(matches!(
        authority
            .claim_mutation(&context, MUTATION, MUTATION_PENDING, &mutation_digest)
            .await
            .unwrap(),
        BrowserAdmission::Claimed(_)
    ));
    let consumer = ConsumerId::new(CONSUMER).unwrap();
    assert_eq!(
        saved
            .acknowledge_event(&consumer, &latest_cursor, EventLimits::default())
            .await
            .unwrap()
            .cursor,
        latest_cursor
    );
    authority
        .finish_mutation(&context, MUTATION, MUTATION_DONE, &mutation_digest, &claim)
        .await
        .unwrap();
    check_mutation_replay(&native, &mutation_digest).await;
    let (ack_bytes, ack_deadline) = workflows::payload_and_deadline(&native, &native_ack);
    let run = report["run_id"].as_str().unwrap();
    let report_key = keys::saved(
        "report",
        &saved_tenant,
        Some(&format!("{SAVED_LATEST}:{run}")),
    )
    .unwrap();
    let native_stage = workflows::payload_and_deadline(&native, &staged_key);
    let native_report = workflows::payload_and_deadline(&native, &report_key);
    let charged_key = key("job", JOB);
    let native_job = image(&native, &charged_key);
    let later = observations::exercise(&native, &binary).await;
    let marker = "g04:uncertain-observation";
    assert_eq!(
        redis::cmd("DEL")
            .arg(marker)
            .query::<u8>(&mut native.connection())
            .unwrap(),
        1
    );
    let mut native_peer = native.connection();
    let native_run = native.run_id();
    workspace.write(LATEST, &native.checkpoint());
    native.stop();
    let native_disconnected = disconnected(&mut native_peer);
    native.launch();
    assert_ne!(native.run_id(), native_run);
    assert_eq!(image(&native, &charged_key), native_job);
    verify_clock(&native, &result, &receipt).await;
    historical_receipt.verify(&native).await;
    let restarted_run = native.run_id();
    native.stop();

    let latest = workspace.run("mixed:export", LATEST, &[SOURCE_CAPSULE]);
    assert_eq!(
        latest["observations"]["mixed"]["kinds"]["native_portal_mutation"],
        2
    );
    assert_eq!(latest["observations"]["mixed"]["pending_mutations"], 2);
    workspace.refused(
        "mixed:reconcile",
        SOURCE_CAPSULE,
        &[FORWARD, &workspace.sha(FORWARD)],
        "checkpoint_lineage_mismatch",
    );
    let start = Instant::now();
    let prepublication = interrupt_before_publish(&workspace);
    interrupt_after_publish(&workspace, "mixed:migrate");
    let rollback_digest = workspace.sha(ROLLBACK);
    let rollback = workspace.run("mixed:migrate", SOURCE_CAPSULE, &["rollback", ROLLBACK]);
    assert_eq!(rollback["status"], "already_reconciled");
    assert_eq!(rollback["sha256"], rollback_digest);
    assert_eq!(rollback["aliases_added"], 1);
    assert_eq!(rollback["acknowledgement_aliases_projected"], 1);
    assert_eq!(
        rollback["observations"]["mixed"],
        latest["observations"]["mixed"]
    );
    let reverse_receipt = workspace.run(
        "mixed:reconcile",
        SOURCE_CAPSULE,
        &[ROLLBACK, &rollback_digest],
    );
    assert_eq!(rollback["observations"], reverse_receipt["observations"]);
    assert_eq!(
        prepublication["private_projection"]["observations"],
        reverse_receipt["observations"]
    );
    assert_eq!(prepublication["input_capsule_sha256"], latest["sha256"]);
    let mut reverse = workspace.reopen(&binary, ROLLBACK);
    let rollback_us = elapsed(start);
    assert_ne!(reverse.run_id(), restarted_run);
    assert!(identity.keys.iter().all(|key| !exists(&reverse, key)));
    assert_eq!(source_names.map(|key| image(&reverse, key)), source_side);
    assert_eq!(image(&reverse, &charged_key), native_job);
    for field in ["native_streams", "native_stats"] {
        for (name, record) in later[field].as_object().unwrap() {
            assert_eq!(
                record["deadline_ms"].as_i64(),
                Some(deadline(&reverse, name))
            );
        }
    }
    assert_eq!(
        workflows::payload_and_deadline(&reverse, &source_key),
        source_image
    );
    assert_eq!(
        workflows::payload_and_deadline(&reverse, &staged_key),
        native_stage
    );
    assert_eq!(
        workflows::payload_and_deadline(&reverse, &report_key),
        native_report
    );
    assert_eq!(
        workflows::payload_and_deadline(&reverse, &legacy_ack),
        (ack_bytes, ack_deadline)
    );
    let duplicate = fixture_job(
        TENANT,
        "duplicate-job",
        IDEM,
        server_time(&mut reverse.connection()),
    );
    let read_only = legacy(&mut reverse.connection(), &duplicate, true);
    assert_eq!(read_only, (0, JOB.into()));
    verify_clock(&reverse, &result, &receipt).await;
    historical_receipt.verify(&reverse).await;
    check_mutation_replay(&reverse, &mutation_digest).await;
    let reverse_checkpoint = reverse.checkpoint();
    let reverse_run = reverse.run_id();
    let mut reverse_peer = reverse.connection();
    reverse.stop();
    let reverse_disconnected = disconnected(&mut reverse_peer);
    reverse.launch();
    let generations = BTreeMap::from([
        ("old", old_run),
        ("native", native_run),
        ("native_after_restart", restarted_run),
        ("reverse", reverse_run),
        ("reverse_after_restart", reverse.run_id()),
    ]);
    let generation_ids: BTreeSet<_> = generations.values().collect();
    assert_eq!(generation_ids.len(), 5);
    let disconnections = BTreeMap::from([
        ("old", old_disconnected),
        ("native", native_disconnected),
        ("reverse", reverse_disconnected),
    ]);
    assert_eq!(source_names.map(|key| image(&reverse, key)), source_side);
    verify_clock(&reverse, &result, &receipt).await;
    historical_receipt.verify(&reverse).await;
    reverse.stop();
    // Keep the valid report and indexes, but make both staged references
    // point to the same missing run. The census must resolve the exact link.
    let missing = workspace.reopen(&binary, ROLLBACK);
    let mut orphan = completion.value().clone();
    let absent_run = "g04-mixed-absent-run";
    let absent = ArtifactRef::new(
        ArtifactKind::SavedReport,
        composite_artifact_id(&[SAVED, absent_run]).unwrap(),
    )
    .unwrap()
    .to_value();
    orphan["composition"]["source"]["artifact"] = absent.clone();
    orphan["composition"]["source"]["details"]["run_id"] = ssx_json::json!(absent_run);
    orphan["lineage"].as_array_mut().unwrap()[0]["to"] = absent;
    let _: String = redis::cmd("SET")
        .arg(&staged_key)
        .arg(ssx_json::to_vec(&orphan).unwrap())
        .arg("KEEPTTL")
        .query(&mut missing.connection())
        .unwrap();
    refused_image(
        &workspace,
        &missing,
        "missing-saved-source.rdb",
        "linked_saved_report_missing",
    );
    drop(missing);

    // A malformed cross-tenant receipt and rewritten expiry are independent controls.
    // Reopen neither image for a writer.
    let bad = workspace.reopen(&binary, ROLLBACK);
    let mut wrong_receipt = receipt.clone();
    wrong_receipt["attribution"]["authenticated_tenant"] = ssx_json::json!("other-tenant");
    let _: String = redis::cmd("SET")
        .arg(&receipt_key)
        .arg(ssx_json::to_vec(&wrong_receipt).unwrap())
        .arg("KEEPTTL")
        .query(&mut bad.connection())
        .unwrap();
    refused_image(
        &workspace,
        &bad,
        "wrong-receipt.rdb",
        "mixed_retrieval_binding_mismatch",
    );
    drop(bad);
    let bad = workspace.reopen(&binary, ROLLBACK);
    let _: bool = redis::cmd("PEXPIREAT")
        .arg(&receipt_key)
        .arg(persistence::server_ms(&mut bad.connection()) + 60_000)
        .query(&mut bad.connection())
        .unwrap();
    refused_image(
        &workspace,
        &bad,
        "wrong-expiry.rdb",
        "mixed_retrieval_horizon_invalid",
    );
    drop(bad);
    let bad = workspace.reopen(&binary, ROLLBACK);
    let receipt_alias = format!(
        "mcp:retrieval-receipt:v1:idem:{}:{}:{}",
        tenant(),
        hash(result.as_bytes()),
        hash(RECEIPT_IDEM.as_bytes())
    );
    let deleted: u8 = redis::cmd("DEL")
        .arg(receipt_alias)
        .query(&mut bad.connection())
        .unwrap();
    assert_eq!(deleted, 1);
    refused_image(
        &workspace,
        &bad,
        "missing-retrieval-alias.rdb",
        "mixed_retrieval_alias_missing",
    );
    drop(bad);
    let bad = workspace.reopen(&binary, ROLLBACK);
    let id = receipt["receipt_id"].as_str().unwrap();
    let captured = receipt_score(&bad, &result, id).parse::<f64>().unwrap();
    let _: usize = redis::cmd("ZADD")
        .arg(&stored_receipt_index)
        .arg((captured + 0.005).to_string())
        .arg(id)
        .query(&mut bad.connection())
        .unwrap();
    refused_image(
        &workspace,
        &bad,
        "wrong-receipt-score.rdb",
        "mixed_retrieval_binding_mismatch",
    );
    drop(bad);
    // The absence disposition is only for an actually missing source.
    let malformed = workspace.reopen(&binary, ROLLBACK);
    set_for(
        &malformed,
        &retired_snapshot_key,
        "invalid-private-snapshot",
        60,
    );
    refused_image(
        &workspace,
        &malformed,
        "bad-retrieval-snapshot.rdb",
        "invalid_snapshot_payload",
    );
    drop(malformed);
    let foreign = workspace.reopen(&binary, ROLLBACK);
    put_snapshot(
        &foreign,
        &SnapshotId::new(RETIRED_SNAP).unwrap(),
        &TenantId::new("g04-receipt-foreign").unwrap(),
        server_time(&mut foreign.connection()),
        120.0,
        420,
    )
    .await;
    refused_image(
        &workspace,
        &foreign,
        "foreign-retrieval-snapshot.rdb",
        "mixed_retrieval_snapshot_foreign",
    );
    drop(foreign);
    let out_of_range = workspace.reopen(&binary, ROLLBACK);
    let invalid_result = ResultId::new(SnapshotId::new(SNAP).unwrap(), 1).to_string();
    let invalid_time = at((persistence::server_ms(&mut out_of_range.connection()) / 1000) as f64);
    put_receipt(
        &out_of_range,
        &invalid_result,
        "g04-bad-ordinal",
        invalid_time,
    )
    .await;
    refused_image(
        &workspace,
        &out_of_range,
        "out-of-range-retrieval.rdb",
        "mixed_retrieval_snapshot_ordinal_invalid",
    );
    drop(out_of_range);
    let tombstoned = workspace.reopen(&binary, ROLLBACK);
    let tombstone = keys::saved("deleted", &saved_tenant, Some("g04-mixed-retired")).unwrap();
    let _: String = redis::cmd("SET")
        .arg(tombstone)
        .arg("1")
        .arg("NX")
        .query(&mut tombstoned.connection())
        .unwrap();
    workspace.write("mixed-tombstone.rdb", &tombstoned.checkpoint());
    drop(tombstoned);
    let censused = workspace.run(
        "mixed:export",
        "mixed-tombstone.rdb",
        &["mixed-tombstone.capsule"],
    );
    assert_eq!(censused["observations"]["workflows"]["saved_tombstones"], 1);
    workspace.refused(
        "mixed:migrate",
        "mixed-tombstone.capsule",
        &["rollback", FORBIDDEN],
        "legacy_writer_hold_saved_tombstone",
    );
    assert!(!workspace.0.join(FORBIDDEN).exists());

    println!(
        "G04_MIXED_OPERATOR {}",
        json!({
            "schema":"g04-mixed-operator/1","scope":"private-mixed-state-checkpoint",
            "operator_sha256":hash(&fs::read(env!("CARGO_BIN_EXE_ssx-state-migrate")).unwrap()),
            "production_promotion":false,"external_provider_calls":0,
            "source":source,"forward":forward_reconciled,"latest":latest,"reverse":reverse_receipt,
            "forward_us":forward_us,"rollback_us":rollback_us,
            "prepublication_interruption":prepublication,
            "old_writer_readiness":authority_readiness,
            "rollback_checkpoint_sha256":hash(&reverse_checkpoint),
            "legacy_reader_input":{
                "checkpoint_hex":persistence::checkpoint_hex(&reverse_checkpoint),
                "tenant":saved_tenant.as_str(),"saved_id":SAVED,"native_saved_id":SAVED_LATEST,
                "run_id":run,"staged_id":STAGED,"staged_idempotency":STAGE_IDEM,
                "consumer_id":CONSUMER,"acknowledged":latest_cursor.as_str(),
                "ack_absolute_expiry_ms":ack_deadline,
                "staged_absolute_expiry_ms":native_stage.1,"staged_payload_sha256":hash(&native_stage.0),
                "report_absolute_expiry_ms":native_report.1,"report_payload_sha256":hash(&native_report.0),
                "observed_wall_seconds":stage_epoch
            },
            "identity_retired_count":drain["records"].as_array().unwrap().len(),
            "unknown_charged_attempts":charged.queries[0].attempts.iter().filter(|row|row.state=="interrupted").count(),
            "unknown_observation":later["unknown_transaction_count"],
            "fresh_generation_count":generation_ids.len(),"stale_channels_refused":disconnections.values().filter(|denied| **denied).count(),
        "generation_roles":generations,"disconnections":disconnections,"writer_contest":writer_contest,
        "rollback_native_mutation_replay":true,
        "retrieval_score_projections":receipt_projections,
        "original_observation":retained_observations,
        "native_observation":later,
        "retained_after_physical_expiry_reader_input":historical_receipt.reader_input(),
        "retrieval_reader_input":{
            "tenant":tenant().as_str(),"result_id":result,
            "receipt_id":receipt["receipt_id"].as_str().unwrap(),"idem":RECEIPT_IDEM,
            "request_digest":RECEIPT_DIGEST,"expires_at":receipt["expires_at"].as_f64().unwrap()
        },
            "controls":["source_identity_refused","identity_drain_compare_failed_atomically",
                "live_quota_refused","active_research_refused","active_staged_refused",
                "stale_lineage_refused","prepublication_interruption_retry",
                "lost_response_retry","wrong_retrieval_tenant_refused",
                "shortened_retrieval_deadline_refused","missing_retrieval_alias_refused",
            "logical_clock_forward_and_back","mixed_tombstone_blocks_legacy_writer",
            "receipt_cjson_rounds_down","receipt_cjson_rounds_up","unexpected_receipt_score_refused",
            "missing_mixed_saved_source_refused","retained_receipt_after_physical_snapshot_expiry",
            "malformed_retrieval_snapshot_refused","foreign_retrieval_snapshot_refused",
            "invalid_retrieval_ordinal_refused"],
            "reader_dispositions":["durable_exact","derived_preserved","live_quota_drained",
                "retired_credentials_not_restored","charged_unknown_preserved","same_lineage_only"]
        })
    );
}
