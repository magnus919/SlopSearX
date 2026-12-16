//! Staged composition over real TLS, immutable snapshots, and a native worker.
use super::{
    Fixture, fixture_workflows, index, reader_policy,
    research::{OfflineResearch, PausedResearchValkey, ResearchFixture, browser_context, worker},
    select_controls,
};
use ssx_application::{
    PortFuture,
    browser_identity::{
        BrowserMutation, BrowserWorkflow, BrowserWorkflowKind, BrowserWorkflowRead,
    },
    composition::Error,
    snapshot::SnapshotRepository,
    staged,
};
use ssx_domain::{
    QueryId, ScopeDecision, SearchResult, SearchSnapshot, SnapshotId, StagedSearchId, TenantId,
    WallClockExpiry, WallClockTimestamp, browser_identity::BrowserError, research::ResearchJob,
};
use ssx_infra::{
    browser_identity::BrowserWorkflows,
    research_runner::SourceValidator,
    valkey::{keys, saved::SavedStore, snapshot::ValkeySnapshots},
};
use ssx_json::json;
use std::{
    collections::BTreeMap,
    num::NonZeroU64,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};
use tokio::time::{sleep, timeout};

const STAGED: &str = "composable-staged";
const SNAPSHOT: &str = "composable-snapshot";
const STAGED_TITLE: &str = "Staged fixture <b>literal</b>";
const QUESTION: &str = "Research fixture <em>literal</em>";
const SELECTED: &str = "selected-fixture-attempt";

async fn seed(
    f: &ResearchFixture,
    tenant: &TenantId,
    id: &str,
    snapshot: &str,
    engine: &str,
    snapshot_ttl: f64,
) -> f64 {
    let now = SavedStore::new(f.backend.clone(), tenant.clone())
        .now()
        .await
        .unwrap();
    let expiry = now + snapshot_ttl;
    let plan = staged::Plan::build(
        &reader_policy(),
        &staged::Limits {
            granted: true,
            ..Default::default()
        },
        &staged::Input {
            query: STAGED_TITLE.into(),
            objectives: json!({"deadline_ms":1000, "max_engine_calls":1}),
            initial_scope: json!({"engines":[engine]}),
            fallback_scope: None,
            allow_scope_expansion: false,
            filters: None,
        },
    )
    .unwrap();
    let record = plan
        .record(tenant, &StagedSearchId::new(id).unwrap(), now - 2.0)
        .unwrap();
    let mut record = record.value().clone();
    record["state"] = json!("completed");
    record["selected_result_attempt_id"] = json!(SELECTED);
    record["budget"]["reserved"] = json!(1);
    record["budget"]["observed"] = json!(1);
    let stage = &mut record["stages"].as_array_mut().unwrap()[0];
    stage["state"] = json!("done");
    stage["attempts"] = json!([{
        "attempt_id":SELECTED,"cursor":snapshot,"query_id":"staged-fixture-query","state":"done",
        "started_at":now - 2.0,"finished_at":now - 1.0,"reserved_engine_calls":1,
        "observed_engine_calls":1,"engine_outcomes":[],"enforcement":stage["enforcement"]
    }]);
    let record = ssx_domain::staged::Record::from_value(record).unwrap();
    let snapshot = SearchSnapshot::new(
        SnapshotId::new(snapshot).unwrap(),
        STAGED_TITLE.into(),
        QueryId::new("staged-fixture-query").unwrap(),
        vec![SearchResult {
            title: "Captured staged <script>literal</script>".into(),
            url: "https://example.invalid/staged-fixture".into(),
            engine: engine.into(),
            ..Default::default()
        }],
        ScopeDecision {
            selected_engines: vec![engine.into()],
            ..Default::default()
        },
        tenant.clone(),
        WallClockTimestamp::new(now - 1.0).unwrap(),
        Some(WallClockExpiry::new(expiry).unwrap()),
    )
    .unwrap();
    ValkeySnapshots::new(f.backend.clone())
        .create(&snapshot, NonZeroU64::new(180).unwrap())
        .await
        .unwrap();
    let mut connection = f.portal.valkey.connection();
    let stage_key = keys::staged("record", tenant, Some(id)).unwrap();
    redis::cmd("SETEX")
        .arg(stage_key)
        .arg(180)
        .arg(ssx_json::to_vec(record.value()).unwrap())
        .query::<()>(&mut connection)
        .unwrap();
    redis::cmd("ZADD")
        .arg(keys::staged("index", tenant, None).unwrap())
        .arg(now - 2.0)
        .arg(id)
        .query::<()>(&mut connection)
        .unwrap();
    expiry
}

async fn form(portal: &Fixture, id: &str) -> BTreeMap<String, String> {
    let page = portal
        .get(&format!("/workflows/staged_search/{id}"))
        .await
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    let mut fields = select_controls(&page, "form[action$='/compose']");
    assert_eq!(fields.len(), 3);
    fields.insert("question".into(), QUESTION.into());
    fields.insert("strategy".into(), "broad".into());
    fields
}

async fn submit(
    portal: &Fixture,
    id: &str,
    fields: &BTreeMap<String, String>,
) -> reqwest::Response {
    portal
        .client
        .post(format!(
            "{}/workflows/staged_search/{id}/compose",
            portal.portal.url
        ))
        .header("origin", &portal.portal.url)
        .header("accept", "application/json")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(
            url::form_urlencoded::Serializer::new(String::new())
                .extend_pairs(fields)
                .finish(),
        )
        .send()
        .await
        .unwrap()
}

fn job_keys(f: &ResearchFixture) -> Vec<String> {
    redis::cmd("KEYS")
        .arg(keys::research("job", &f.tenant, "*").unwrap())
        .query(&mut f.portal.valkey.connection())
        .unwrap()
}

/// Use the same real read path and source validator as the protected console.
struct VerifyComposedSource(BrowserWorkflows);

impl SourceValidator for VerifyComposedSource {
    fn validate<'a>(
        &'a self,
        tenant: &'a TenantId,
        job: &'a ResearchJob,
    ) -> PortFuture<'a, Result<(), Error>> {
        Box::pin(async move {
            self.0
                .read(
                    &browser_context(tenant),
                    BrowserWorkflowRead::Detail {
                        kind: BrowserWorkflowKind::Research,
                        id: &job.job_id,
                        event_cursor: None,
                    },
                )
                .await
                .map(|_| ())
                .map_err(|_| Error::new("source_policy_denied", "fixture source rejected"))
        })
    }
}

#[tokio::test]
#[ignore = "run the explicit W10 gate with real TLS browser and native research worker"]
async fn w10_staged_composition_keyboard_reaches_worker() {
    let f = ResearchFixture::new().await;
    seed(&f, &f.tenant, STAGED, SNAPSHOT, "wikipedia", 120.0).await;

    index::browser_journey(&f.portal, "compose-submit", "compose-submit").await;
    let jobs = f.jobs.list_recent(None, 20).await.unwrap();
    assert_eq!(jobs.len(), 1);
    let job = &jobs[0];
    assert_eq!(job.state, "queued");
    assert_eq!(job.strategy, "broad");
    assert_eq!(job.question, QUESTION);
    assert!(!job.queries.is_empty());
    assert!(
        job.queries
            .iter()
            .all(|query| query.engines == ["wikipedia"])
    );
    assert!(
        job.warnings
            .iter()
            .any(|warning| warning.contains("No permitted engines"))
    );
    let source = &job.workflow["composition"]["source"];
    assert_eq!(source["details"]["selected_attempt_id"], SELECTED);
    assert_eq!(source["details"]["selected_snapshot"], SNAPSHOT);
    assert_eq!(source["result_ids"], json!([format!("{SNAPSHOT}:0")]));
    assert_eq!(job.workflow["lineage"][0]["relation"], "derived_from");
    assert_eq!(job.workflow["lineage"][0]["to"]["id"], STAGED);

    let engine = Arc::new(OfflineResearch::default());
    let workflows = fixture_workflows(f.backend.clone(), reader_policy(), BTreeMap::new());
    let runner =
        worker(&f, engine.clone()).with_source_validator(Arc::new(VerifyComposedSource(workflows)));
    let (_stop_guard, stop) = tokio::sync::watch::channel(false);
    runner.run_once(stop).await.unwrap();
    assert_eq!(f.fetch(&job.job_id).await.state, "succeeded");
    assert!(!engine.0.lock().unwrap().is_empty());
    assert_eq!(job_keys(&f).len(), 1);
    index::browser_journey(&f.portal, "compose-finished", "compose-finished").await;
}

#[tokio::test]
#[ignore = "run the explicit W10 gate with real TLS, authority and durable replay"]
async fn w10_staged_composition_rechecks_authority_and_replays() {
    let f = ResearchFixture::new().await;
    seed(&f, &f.tenant, STAGED, SNAPSHOT, "wikipedia", 120.0).await;
    seed(
        &f,
        &TenantId::new("b").unwrap(),
        "foreign-stage",
        "foreign-snapshot",
        "wikipedia",
        120.0,
    )
    .await;
    seed(
        &f,
        &f.tenant,
        "unavailable-stage",
        "unavailable-snapshot",
        "brave",
        120.0,
    )
    .await;
    assert_eq!(f.portal.login().await.status(), 303);
    index::choose(&f.portal, "a").await;
    let fields = form(&f.portal, STAGED).await;
    for (key, value, expected) in [
        ("csrf", "invalid", 403),
        ("expected_revision", "0", 409),
        ("question", "", 409),
        ("strategy", "unbounded", 409),
    ] {
        let mut invalid = fields.clone();
        invalid.insert(key.into(), value.into());
        assert_eq!(submit(&f.portal, STAGED, &invalid).await.status(), expected);
    }
    let denied = submit(&f.portal, "missing-stage", &fields).await;
    assert_eq!(denied.status(), 404);
    let denied = denied.text().await.unwrap();
    for id in ["foreign-stage", "unavailable-stage"] {
        let response = submit(&f.portal, id, &fields).await;
        assert_eq!(response.status(), 404);
        assert_eq!(response.text().await.unwrap(), denied);
    }
    assert!(job_keys(&f).is_empty());

    f.portal.workflows.fail.store(true, Ordering::SeqCst);
    let (first, second) = tokio::join!(
        submit(&f.portal, STAGED, &fields),
        submit(&f.portal, STAGED, &fields)
    );
    let mut outcomes = [first.status().as_u16(), second.status().as_u16()];
    outcomes.sort_unstable();
    assert_eq!(outcomes, [303, 503]);
    let jobs = f.jobs.list_recent(None, 20).await.unwrap();
    assert_eq!(jobs.len(), 1);
    let job = &jobs[0];
    let mapping = keys::research_idempotency_v2(&f.tenant, job.idempotency_key.as_deref().unwrap());
    let mapping_deadline = || {
        redis::cmd("PEXPIRETIME")
            .arg(&mapping)
            .query::<i64>(&mut f.portal.valkey.connection())
            .unwrap()
    };
    let deadline = mapping_deadline();
    assert!(deadline > 0);
    let (one, two) = tokio::join!(
        submit(&f.portal, STAGED, &fields),
        submit(&f.portal, STAGED, &fields)
    );
    for response in [one, two] {
        assert_eq!(response.status(), 303);
        assert_eq!(response.headers()["location"], "/workflows");
    }
    let mut changed = fields.clone();
    changed.insert("question".into(), "A different question".into());
    assert_eq!(submit(&f.portal, STAGED, &changed).await.status(), 409);
    assert_eq!(mapping_deadline(), deadline);
    assert_eq!(job_keys(&f).len(), 1);
    assert_eq!(
        f.fetch(&job.job_id).await.to_payload().unwrap(),
        job.to_payload().unwrap()
    );

    let snapshot = keys::snapshot(&f.tenant, SNAPSHOT);
    let mut changed_snapshot: Vec<u8> = redis::cmd("GET")
        .arg(&snapshot)
        .query(&mut f.portal.valkey.connection())
        .unwrap();
    changed_snapshot.push(b' ');
    redis::cmd("SET")
        .arg(&snapshot)
        .arg(changed_snapshot)
        .arg("KEEPTTL")
        .query::<()>(&mut f.portal.valkey.connection())
        .unwrap();
    assert_eq!(submit(&f.portal, STAGED, &fields).await.status(), 409);
    assert_eq!(mapping_deadline(), deadline);
    redis::cmd("DEL")
        .arg(snapshot)
        .query::<usize>(&mut f.portal.valkey.connection())
        .unwrap();
    let gone = submit(&f.portal, STAGED, &fields).await;
    assert_eq!(gone.status(), 404);
    assert_eq!(gone.text().await.unwrap(), denied);
    f.portal.directory.0.lock().unwrap().memberships[0]
        .grants
        .remove("workflow.compose");
    assert_eq!(submit(&f.portal, STAGED, &fields).await.status(), 403);
    assert_eq!(job_keys(&f).len(), 1);
}

#[tokio::test]
#[ignore = "run the explicit W10 gate with deterministic source drift and expiry"]
async fn w10_staged_composition_checks_witness_at_atomic_write() {
    let f = ResearchFixture::new().await;
    assert_eq!(f.portal.login().await.status(), 303);
    index::choose(&f.portal, "a").await;
    let mut proxy = PausedResearchValkey::start_before(
        &f.portal.valkey,
        3,
        b"-- Prefix of the shared idempotent research create transaction.",
        Some(b"*2\r\n:-3\r\n$0\r\n\r\n"),
    )
    .await;
    let workflows = proxy.workflows();
    let mut context = browser_context(&f.tenant);
    context.grants.insert("workflow.compose".into());

    for (id, snapshot, error) in [
        (STAGED, SNAPSHOT, BrowserError::Conflict),
        (
            "snapshot-drift",
            "drifting-snapshot",
            BrowserError::Conflict,
        ),
        ("logical-expiry", "expiring-snapshot", BrowserError::Missing),
    ] {
        let expiry = seed(
            &f,
            &f.tenant,
            id,
            snapshot,
            "wikipedia",
            if id == "logical-expiry" { 3.0 } else { 120.0 },
        )
        .await;
        let controls = form(&f.portal, id).await;
        let revision = controls["expected_revision"].parse().unwrap();
        let fields = vec![
            ("question".into(), QUESTION.into()),
            ("strategy".into(), "broad".into()),
        ];
        let mut operation = workflows.mutate(
            &context,
            BrowserMutation {
                kind: "staged_search",
                id,
                action: "compose",
                revision,
                idempotency: &controls["idempotency_key"],
                fields: &fields,
            },
        );
        let resume = timeout(Duration::from_secs(5), async {
            tokio::select! {
                resume = proxy.reached.recv() => resume.unwrap(),
                result = &mut operation => panic!("composition completed before its write fence: {result:?}"),
            }
        }).await.unwrap();
        assert!(job_keys(&f).is_empty());
        if id == "logical-expiry" {
            let clock = SavedStore::new(f.backend.clone(), f.tenant.clone());
            timeout(Duration::from_secs(5), async {
                while clock.now().await.unwrap() <= expiry {
                    sleep(Duration::from_millis(25)).await;
                }
            })
            .await
            .unwrap();
            let raw_still_present = redis::cmd("EXISTS")
                .arg(keys::snapshot(&f.tenant, snapshot))
                .query::<usize>(&mut f.portal.valkey.connection())
                .unwrap();
            assert_eq!(raw_still_present, 1);
        } else {
            let key = if id == STAGED {
                keys::staged("record", &f.tenant, Some(id)).unwrap()
            } else {
                keys::snapshot(&f.tenant, snapshot)
            };
            // Whitespace preserves the decoded evidence while changing the exact witness.
            let mut connection = f.portal.valkey.connection();
            let mut bytes: Vec<u8> = redis::cmd("GET").arg(&key).query(&mut connection).unwrap();
            bytes.push(b' ');
            redis::cmd("SET")
                .arg(key)
                .arg(bytes)
                .arg("KEEPTTL")
                .query::<()>(&mut connection)
                .unwrap();
        }
        resume.send(()).unwrap();
        if id == "logical-expiry" {
            // The Redis client may time out while real server time advances.
            // Observe the exact atomic missing reply before polling the caller.
            timeout(
                Duration::from_secs(3),
                proxy.observed_reply.wait_for(|seen| *seen),
            )
            .await
            .unwrap()
            .unwrap();
            assert!(matches!(
                operation.await,
                Err(BrowserError::Missing | BrowserError::Unavailable)
            ));
        } else {
            assert_eq!(operation.await, Err(error));
        }
        assert!(job_keys(&f).is_empty());
    }
}

#[tokio::test]
#[ignore = "run the explicit W10 gate with a source but no executable research scope"]
async fn w10_staged_composition_denies_an_empty_authorized_plan() {
    let f = ResearchFixture::new().await;
    seed(&f, &f.tenant, STAGED, SNAPSHOT, "pypi", 120.0).await;
    assert_eq!(f.portal.login().await.status(), 303);
    index::choose(&f.portal, "a").await;
    let controls = form(&f.portal, STAGED).await;
    let mut policy = reader_policy();
    policy.catalog = ssx_application::scope::CatalogSnapshot::new(vec![
        policy.catalog.get("pypi").unwrap().clone(),
    ])
    .unwrap();
    let workflows = fixture_workflows(f.backend.clone(), policy, BTreeMap::new());
    let mut context = browser_context(&f.tenant);
    context.grants.insert("workflow.compose".into());
    let fields = vec![
        ("question".into(), QUESTION.into()),
        ("strategy".into(), "fresh".into()),
    ];
    assert_eq!(
        workflows
            .mutate(
                &context,
                BrowserMutation {
                    kind: "staged_search",
                    id: STAGED,
                    action: "compose",
                    revision: controls["expected_revision"].parse().unwrap(),
                    idempotency: &controls["idempotency_key"],
                    fields: &fields,
                }
            )
            .await,
        Err(BrowserError::Missing),
    );
    assert!(job_keys(&f).is_empty());
}
