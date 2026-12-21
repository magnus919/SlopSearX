//! Private original/native saved-report publication and recovery.
#![cfg(unix)]

#[allow(dead_code)]
#[path = "support/g04_persistent_valkey.rs"]
mod persistence;

use persistence::{Binary, Store, sha256};
use serde_json::{Value, json};
use ssx_application::{
    policy::{PolicyService, SearchPolicy},
    saved::{SavedLimits, SavedPolicy, compare_observations, observe, prepare_create},
    scope::{CatalogSnapshot, EngineCapability, ScopeResolver},
};
use ssx_domain::{
    EngineOutcome, SavedSearchId, ScopeDecision, SearchResponse, SearchResult, TenantId,
};
use ssx_infra::valkey::{
    keys,
    saved::{Claim, SavedStore},
};
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Write},
    os::unix::process::ExitStatusExt,
    path::{Path, PathBuf},
    process::{Child, ChildStdout, Command, Stdio},
};

const TENANT: &str = "g04:report";
const OTHER_TENANT: &str = "g04:other";
const SAVED: &str = "saved-g04-report";

fn runtime() -> PolicyService {
    PolicyService {
        policy: SearchPolicy::default(),
        resolver: ScopeResolver::default(),
        catalog: CatalogSnapshot::new(vec![EngineCapability {
            name: "brave".into(),
            enabled: true,
            active: true,
            available: false,
            categories: vec!["general".into()],
            media_types: vec![],
            auth_ready: true,
            circuit_open: false,
            cost_class: "free".into(),
            health_status: "ok".into(),
            health_stale: false,
            enforced_filters: BTreeMap::new(),
        }])
        .unwrap(),
    }
}

fn key(kind: &str, member: &str) -> String {
    keys::saved(kind, &TenantId::new(TENANT).unwrap(), Some(member)).unwrap()
}

fn image(store: &Store<'_>, key: &str) -> (Vec<u8>, i64) {
    let mut connection = store.connection();
    let payload = redis::cmd("GET").arg(key).query(&mut connection).unwrap();
    let deadline = redis::cmd("PEXPIRETIME")
        .arg(key)
        .query(&mut connection)
        .unwrap();
    (payload, deadline)
}

fn ids(store: &Store<'_>) -> Vec<String> {
    redis::cmd("ZRANGE")
        .arg(key("reports", SAVED))
        .arg(0)
        .arg(-1)
        .query(&mut store.connection())
        .unwrap()
}

fn proposal(claim: &Claim, time: f64, title: &str) -> (ssx_json::Value, ssx_json::Value, f64) {
    let definition = claim.definition();
    let slot = definition.slot(time).unwrap();
    let observation = observe(
        definition,
        &SearchResponse {
            scope: ScopeDecision {
                selected_engines: definition.engines.clone(),
                ..Default::default()
            },
            engine_outcomes: vec![EngineOutcome {
                engine: "brave".into(),
                status: "ok".into(),
                ..Default::default()
            }],
            results: vec![SearchResult {
                url: "https://fixture.invalid/saved".into(),
                engine: "brave".into(),
                title: title.into(),
                ..Default::default()
            }],
            ..Default::default()
        },
        time,
    )
    .unwrap();
    let (mut report, baseline) = compare_observations(
        definition,
        observation,
        &slot.run_id,
        slot.scheduled_at.get(),
        time,
        time,
        slot.missed_slots,
    )
    .unwrap();
    report["slot"] = ssx_json::json!(slot.slot);
    (report, baseline.unwrap(), slot.following_due.get())
}

struct Original(Child, BufReader<ChildStdout>);

impl Original {
    fn start(store: &Store<'_>, tenant: &str, action: &str, input: Option<&Value>) -> Self {
        let python = PathBuf::from(std::env::var_os("G04_ORIGINAL_PYTHON").unwrap());
        let peer = PathBuf::from(std::env::var_os("G04_ORIGINAL_REPORT_PEER").unwrap());
        assert!(python.is_absolute() && peer.is_absolute());
        assert_eq!(
            sha256(&std::fs::read(&peer).unwrap()),
            std::env::var("G04_ORIGINAL_REPORT_PEER_SHA256").unwrap()
        );
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .unwrap();
        let mut child = Command::new(python)
            .args(["-I", "-B"])
            .arg(peer)
            .arg(root)
            .arg(store.socket())
            .args([tenant, SAVED, action])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        if let Some(value) = input {
            writeln!(child.stdin.as_mut().unwrap(), "{value}").unwrap();
        }
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Self(child, stdout)
    }

    fn line(&mut self) -> String {
        let mut line = String::new();
        assert!(self.1.read_line(&mut line).unwrap() > 0);
        line.trim_end().to_owned()
    }

    fn kill(&mut self) {
        self.0.kill().unwrap();
        assert_eq!(self.0.wait().unwrap().signal(), Some(9));
    }

    fn finish(mut self) -> Value {
        let value = serde_json::from_str(&self.line()).unwrap();
        assert!(self.0.wait().unwrap().success());
        value
    }
}

impl Drop for Original {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn json_value(value: &ssx_json::Value) -> Value {
    serde_json::from_slice(&ssx_json::to_vec(value).unwrap()).unwrap()
}

#[tokio::test]
#[ignore = "requires private Valkey and the pinned original Python runtime"]
async fn saved_report_handover() {
    let binary = Binary::pinned();
    let mut primary = Store::start(&binary, None);
    let search = runtime();
    let limits = SavedLimits::default();
    let auth = BTreeMap::from([("brave".into(), false)]);
    let policy = SavedPolicy {
        search: &search,
        saved_granted: true,
        auth_configured: &auth,
        limits: &limits,
    };
    let tenant = TenantId::new(TENANT).unwrap();
    let saved = SavedSearchId::new(SAVED).unwrap();
    let store = SavedStore::new(primary.native(), tenant.clone());
    let origin = store.now().await.unwrap().floor() - 3602.0;
    let prepared = prepare_create(
        &policy,
        TENANT,
        SAVED,
        &ssx_json::json!({"query":"fixture query","engines":["brave"],"interval_seconds":3600,
            "start_immediately":true,"expires_in_seconds":14400,"retention_seconds":7200}),
        origin,
    )
    .unwrap();
    assert!(store.create(&prepared).await.unwrap());
    let first = store.claim_fresh(&saved).await.unwrap().unwrap();
    let (earlier, baseline, next) = proposal(&first, origin + 1.0, "initial source");
    assert!(
        store
            .commit(
                &first,
                &earlier,
                Some(&baseline),
                next,
                &first.definition().policy_fingerprint
            )
            .await
            .unwrap()
    );
    let first_id = earlier["run_id"].as_str().unwrap();
    let first_key = key("report", &format!("{SAVED}:{first_id}"));
    let baseline_key = key("baseline", SAVED);
    let definition_key = key("definition", SAVED);
    let original_baseline = image(&primary, &baseline_key);
    let earlier_image = image(&primary, &first_key);
    assert_eq!(earlier_image.0, ssx_json::to_vec(&earlier).unwrap());
    assert_eq!(original_baseline.0, ssx_json::to_vec(&baseline).unwrap());
    assert_eq!(ids(&primary), [first_id]);
    assert_eq!(
        Original::start(&primary, TENANT, "read", None).finish(),
        json!({"latest_run_id":first_id,"baseline":json_value(&baseline),"reports":[json_value(&earlier)]})
    );

    let second = store.claim_fresh(&saved).await.unwrap().unwrap();
    assert_eq!(second.definition().latest_run_id.as_deref(), Some(first_id));
    assert_eq!(second.definition().baseline.as_ref(), Some(&baseline));
    let (later, replacement, next) =
        proposal(&second, store.now().await.unwrap(), "changed source");
    let second_id = later["run_id"].as_str().unwrap();
    assert_ne!(first_id, second_id);
    assert_ne!(earlier, later);
    assert_ne!(baseline, replacement);
    assert_eq!(later["revision"], earlier["revision"]);
    assert_eq!(later["events"].as_array().unwrap().len(), 1);
    let second_key = key("report", &format!("{SAVED}:{second_id}"));
    let claim_image = image(&primary, &definition_key);
    let input = json!({"claim":serde_json::from_slice::<Value>(&claim_image.0).unwrap(),
        "report":json_value(&later),"baseline":json_value(&replacement),"next_due":next});
    let before_generation = primary.run_id();
    let before_checkpoint = primary.checkpoint();
    let mut interrupted = Original::start(&primary, TENANT, "interrupt", Some(&input));
    assert_eq!(interrupted.line(), "ready-before-publication");
    interrupted.kill();
    assert_eq!(ids(&primary), [first_id]);
    assert_eq!(image(&primary, &baseline_key), original_baseline);
    assert_eq!(image(&primary, &definition_key), claim_image);
    assert!(
        !redis::cmd("EXISTS")
            .arg(&second_key)
            .query::<bool>(&mut primary.connection())
            .unwrap()
    );

    primary.stop();
    primary.launch();
    let restart_generation = primary.run_id();
    assert_ne!(restart_generation, before_generation);
    assert_eq!(image(&primary, &definition_key), claim_image);
    assert_eq!(image(&primary, &first_key), earlier_image);
    assert_eq!(image(&primary, &baseline_key), original_baseline);
    assert_eq!(ids(&primary), [first_id]);
    let mut retry = Original::start(&primary, TENANT, "interrupt", Some(&input));
    assert_eq!(retry.line(), "ready-before-publication");
    writeln!(retry.0.stdin.as_mut().unwrap(), "publish").unwrap();
    assert_eq!(retry.line(), "durable-before-acknowledgement");
    retry.kill();
    assert_eq!(ids(&primary), [first_id, second_id]);
    assert_eq!(image(&primary, &first_key), earlier_image);
    let completed =
        [&definition_key, &first_key, &second_key, &baseline_key].map(|key| image(&primary, key));
    assert_eq!(
        serde_json::from_slice::<Value>(&completed[2].0).unwrap(),
        json_value(&later)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&completed[3].0).unwrap(),
        json_value(&replacement)
    );
    assert!(completed.iter().all(|(_, deadline)| *deadline > 0));

    let rollback_checkpoint = primary.checkpoint();
    primary.stop();
    let rollback = Store::start(&binary, Some(&rollback_checkpoint));
    let rollback_generation = rollback.run_id();
    assert_ne!(rollback_generation, restart_generation);
    assert_ne!(rollback_generation, before_generation);
    let reverse = SavedStore::new(rollback.native(), tenant);
    let restored = || {
        [&definition_key, &first_key, &second_key, &baseline_key].map(|key| image(&rollback, key))
    };
    assert_eq!(restored(), completed);
    assert_eq!(ids(&rollback), [first_id, second_id]);
    assert_eq!(
        Original::start(&rollback, TENANT, "retry", Some(&input)).finish(),
        json!({"committed":false})
    );
    assert!(
        !reverse
            .commit(
                &second,
                &later,
                Some(&replacement),
                next,
                &second.definition().policy_fingerprint
            )
            .await
            .unwrap()
    );
    assert_eq!(restored(), completed);
    assert_eq!(ids(&rollback), [first_id, second_id]);

    let recovered = reverse.load(&saved).await.unwrap().unwrap();
    assert_eq!(recovered.latest_run_id.as_deref(), Some(second_id));
    assert_eq!(recovered.baseline, Some(replacement.clone()));
    assert_eq!(
        reverse.report(&saved, first_id, &policy).await.unwrap(),
        Some(earlier.clone())
    );
    assert_eq!(
        reverse.report(&saved, second_id, &policy).await.unwrap(),
        Some(later.clone())
    );
    assert!(
        reverse
            .for_tenant(TenantId::new(OTHER_TENANT).unwrap())
            .report(&saved, second_id, &policy)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        Original::start(&rollback, TENANT, "read", None).finish(),
        json!({"latest_run_id":second_id,"baseline":json_value(&replacement),"reports":[json_value(&later),json_value(&earlier)]})
    );
    assert_eq!(
        Original::start(&rollback, OTHER_TENANT, "read", None).finish(),
        json!({"latest_run_id":null,"baseline":null,"reports":[]})
    );
    assert_eq!(restored(), completed);
    let evidence =
        |image: &(Vec<u8>, i64)| json!({"sha256":sha256(&image.0),"deadline_ms":image.1});
    println!(
        "G04_SAVED_REPORT_HANDOVER {}",
        json!({
            "schema":"g04-saved-report-handover/1","tenant":TENANT,"saved_id":SAVED,"revision":recovered.revision,
            "generations":[before_generation,restart_generation,rollback_generation],
            "before_checkpoint_sha256":sha256(&before_checkpoint),"rollback_checkpoint_sha256":sha256(&rollback_checkpoint),
            "reports":[{"run_id":first_id,"image":evidence(&completed[1])},{"run_id":second_id,"image":evidence(&completed[2])}],
            "initial_baseline":evidence(&original_baseline),"retained_baseline":evidence(&completed[3]),
            "report_index_count":ids(&rollback).len(),"latest_run_id":second_id,
            "before_commit_signal":9,"before_acknowledgement_signal":9,"original_and_native_retries_refused":true,
            "native_and_original_readback":true,"all_images_and_deadlines_unchanged":true,"foreign_tenant_refused":true,
            "external_provider_calls":0,"production_promotion":false
        })
    );
}
