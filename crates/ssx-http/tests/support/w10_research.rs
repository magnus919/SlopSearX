//! Browser resource actions, native worker turn, and exact Valkey state.
use super::{Fixture, index, reader_policy, select_controls};
use ssx_application::{
    NoopSink, PortFuture, SearchEngine,
    cache::RoutingIdentity,
    snapshot::{SnapshotRepository, SnapshotService, SnapshotTtl},
};
use ssx_domain::{
    AdapterResponse, FiniteF64, JobId, SearchRequest, SearchResult, TenantId, WallClockTimestamp,
    research::{ResearchJob, ResearchQuery},
};
use ssx_infra::{
    research_runner::{ResearchRunner, RunnerConfig},
    search::{EngineBinding, SearchConfig, SearchDependencies, SearchService, SystemSearchClock},
    valkey::{
        Valkey, keys,
        research::{JobRead, NATIVE_RESEARCH_CEILINGS, ResearchStore},
        saved::SavedStore,
        snapshot::{RandomSnapshotIds, SystemSnapshotClock, ValkeySnapshots},
    },
};
use std::{
    collections::BTreeMap,
    num::NonZeroU64,
    sync::{Arc, Mutex},
    time::Duration,
};

const RETRY: &str = "research-retry";
const CANCEL: &str = "research-cancel";
const FAILED_QUERY: &str = "Retry failed fixture search";

fn detail(id: &str) -> String {
    format!("/workflows/research/{id}")
}

struct ResearchFixture {
    portal: Fixture,
    backend: Arc<Valkey>,
    jobs: ResearchStore,
    tenant: TenantId,
    now: WallClockTimestamp,
}

impl ResearchFixture {
    async fn new() -> Self {
        let portal = Fixture::with_saved(true, true).await;
        let backend = Arc::new(portal.valkey.store());
        let tenant = TenantId::new("a").unwrap();
        let jobs = ResearchStore::new(backend.clone(), tenant.clone());
        let now = SavedStore::new(backend.clone(), tenant.clone())
            .now()
            .await
            .unwrap();
        Self {
            portal,
            backend,
            jobs,
            tenant,
            now: WallClockTimestamp::new(now).unwrap(),
        }
    }

    fn job(&self, id: &str, state: &str) -> ResearchJob {
        ResearchJob {
            job_id: id.into(),
            tenant: self.tenant.as_str().into(),
            question: if id == RETRY {
                "Retry fixture <em>literal</em>"
            } else {
                "Cancel fixture"
            }
            .into(),
            state: state.into(),
            deadline: FiniteF64::new(self.now.seconds() + 100.0).unwrap(),
            created_at: FiniteF64::new(self.now.seconds()).unwrap(),
            queries: vec![ResearchQuery {
                query: FAILED_QUERY.into(),
                intent: "web".into(),
                engines: vec!["wikipedia".into()],
                state: if state == "partial" {
                    "failed"
                } else {
                    "pending"
                }
                .into(),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    async fn create(&self, job: &ResearchJob) {
        assert!(self.jobs.create(job).await.unwrap().1);
    }

    async fn fetch(&self, id: &str) -> ResearchJob {
        match self.jobs.load(&JobId::new(id).unwrap()).await {
            JobRead::Found(job) => *job,
            other => panic!("expected retained job: {other:?}"),
        }
    }

    async fn form(&self, id: &str, action: &str) -> BTreeMap<String, String> {
        let html = self
            .portal
            .get(&detail(id))
            .await
            .error_for_status()
            .unwrap()
            .text()
            .await
            .unwrap();
        let controls = select_controls(&html, &format!("form[action$='/{action}']"));
        assert_eq!(controls.len(), 3);
        controls
    }

    async fn submit(
        &self,
        id: &str,
        action: &str,
        fields: &BTreeMap<String, String>,
        machine: bool,
    ) -> reqwest::Response {
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(fields)
            .finish();
        self.portal
            .client
            .post(format!("{}{}/{action}", self.portal.portal.url, detail(id)))
            .header("origin", &self.portal.portal.url)
            .header(
                "accept",
                if machine {
                    "application/json"
                } else {
                    "text/html"
                },
            )
            .header("content-type", "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await
            .unwrap()
    }

    fn receipt_deadlines(&self) -> Vec<(String, i64)> {
        let mut connection = self.portal.valkey.connection();
        let keys: Vec<String> = redis::cmd("KEYS")
            .arg("mcp:browser-research-action:v1:*")
            .query(&mut connection)
            .unwrap();
        keys.into_iter()
            .map(|key| {
                let expiry = redis::cmd("PEXPIRETIME")
                    .arg(&key)
                    .query(&mut connection)
                    .unwrap();
                (key, expiry)
            })
            .collect()
    }
}

#[derive(Default)]
struct OfflineResearch(Mutex<Vec<String>>);

impl SearchEngine for OfflineResearch {
    fn search<'a>(&'a self, request: &'a SearchRequest) -> PortFuture<'a, AdapterResponse> {
        Box::pin(async move {
            self.0.lock().unwrap().push(request.query.clone());
            AdapterResponse {
                results: vec![SearchResult {
                    title: "Fresh retry <script>literal</script>".into(),
                    url: "https://example.invalid/research-retry".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }
        })
    }
}

fn worker(fixture: &ResearchFixture, engine: Arc<OfflineResearch>) -> ResearchRunner {
    let policy = reader_policy();
    let search = SearchService::new(
        SearchConfig::default(),
        SearchDependencies {
            routing_identity: RoutingIdentity {
                catalog: None,
                sensitive: policy.policy.sensitive_engines.clone(),
                tier1: policy.resolver.tier1.clone(),
                budget: None,
                ranking_strategy: "presence".into(),
                work_group_version: "scholarly-work-v3".into(),
                rerank_identity: None,
                routing_extension: None,
            },
            policy,
            engines: BTreeMap::from([(
                "wikipedia".into(),
                EngineBinding {
                    engine,
                    generation: "w10-offline-research".into(),
                    timeout: Duration::from_secs(3),
                    scrape: false,
                },
            )]),
            cache: None,
            client_admission: None,
            suggestions: None,
            jev: None,
            routing_cache: None,
            metrics: Arc::new(NoopSink),
            supervisor: Arc::new(NoopSink),
            audit: Arc::new(NoopSink),
            cooldowns: None,
            owned_http: vec![],
            owned_stores: vec![],
            clock: Arc::new(SystemSearchClock),
            reranker: None,
        },
    )
    .unwrap();
    let snapshots = SnapshotService::new(
        Arc::new(ValkeySnapshots::new(fixture.backend.clone())),
        Arc::new(SystemSnapshotClock),
        Arc::new(RandomSnapshotIds),
        fixture.tenant.clone(),
        SnapshotTtl::new(120).unwrap(),
    );
    ResearchRunner::new(
        fixture.jobs.clone(),
        search,
        snapshots,
        RunnerConfig {
            owner: "w10-offline-research".into(),
            lease_seconds: NonZeroU64::new(5).unwrap(),
            poll_interval: Duration::from_millis(20),
            workers: NonZeroU64::new(1).unwrap(),
            ceilings: NATIVE_RESEARCH_CEILINGS,
        },
    )
    .unwrap()
}

#[tokio::test]
#[ignore = "run the explicit W10 gate with real TLS browser and native research worker"]
async fn w10_research_keyboard_actions_reach_worker() {
    let f = ResearchFixture::new().await;
    let mut retry = f.job(RETRY, "partial");
    let prior = index::attempt_snapshot(
        &f.tenant,
        "prior-research-action",
        "prior-research-action",
        f.now,
        "wikipedia",
        "Prior retry <b>literal</b>",
    );
    ValkeySnapshots::new(f.backend.clone())
        .create(&prior, NonZeroU64::new(120).unwrap())
        .await
        .unwrap();
    retry.queries[0].cursor = Some(prior.id().to_string());
    retry.queries[0].query_id = Some(prior.query_id().to_string());
    retry.queries[0].result_count = 1;
    retry.queries[0].error = Some("Recorded failure".into());
    let mut successful = retry.queries[0].clone();
    successful.index = 1;
    successful.state = "done".into();
    successful.query = "Already successful search".into();
    successful.error = None;
    retry.queries.push(successful.clone());
    f.create(&retry).await;
    f.create(&f.job(CANCEL, "queued")).await;

    index::browser_journey(&f.portal, "research-submit", "research-submit").await;
    let queued = f.fetch(RETRY).await;
    assert_eq!(queued.state, "queued");
    assert_eq!(queued.queries[0].state, "pending");
    assert_eq!(
        queued.queries[0].attempts[0].cursor,
        retry.queries[0].cursor
    );
    assert_eq!(queued.queries[1].cursor, successful.cursor);
    assert_eq!(queued.budget_used["attempts"], 2);
    let cancelled = f.fetch(CANCEL).await;
    assert_eq!(cancelled.state, "queued");
    assert!(cancelled.cancel_requested);

    let engine = Arc::new(OfflineResearch::default());
    let runner = worker(&f, engine.clone());
    let (_shutdown, stop) = tokio::sync::watch::channel(false);
    for _ in 0..3 {
        runner.run_once(stop.clone()).await.unwrap();
        if f.fetch(RETRY).await.state == "succeeded" && f.fetch(CANCEL).await.state == "cancelled" {
            break;
        }
    }
    let retried = f.fetch(RETRY).await;
    assert_eq!(retried.state, "succeeded");
    assert_eq!(retried.queries[0].attempts.len(), 2);
    assert_eq!(
        retried.queries[0].attempts[0].cursor,
        retry.queries[0].cursor
    );
    assert_ne!(
        retried.queries[0].cursor,
        retried.queries[0].attempts[0].cursor
    );
    assert_eq!(retried.queries[1].cursor, successful.cursor);
    assert_eq!(retried.budget_used["attempts"], 3);
    assert_eq!(f.fetch(CANCEL).await.state, "cancelled");
    assert_eq!(*engine.0.lock().unwrap(), [FAILED_QUERY]);
    index::browser_journey(&f.portal, "research-finished", "research-finished").await;
}

#[tokio::test]
#[ignore = "run the explicit W10 gate with real TLS and Valkey research races"]
async fn w10_research_actions_fence_replay_and_reauthorize() {
    let f = ResearchFixture::new().await;
    f.create(&f.job(RETRY, "partial")).await;
    f.create(&f.job(CANCEL, "queued")).await;
    let mut exhausted = f.job("exhausted", "partial");
    exhausted.queries[0].result_count = 1;
    exhausted
        .initialize_budget(ssx_domain::research::ResearchCeilings {
            queries: 1,
            engines_per_query: 1,
            results: 1,
        })
        .unwrap();
    f.create(&exhausted).await;
    let mut credential_denied = f.job("denied-scope", "queued");
    credential_denied.queries[0].engines.push("brave".into());
    f.create(&credential_denied).await;
    assert_eq!(f.portal.login().await.status(), 303);
    index::choose(&f.portal, "a").await;
    let cancel = f.form(CANCEL, "cancel").await;
    let retry = f.form(RETRY, "retry").await;
    let body = f
        .portal
        .get(&detail("exhausted"))
        .await
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(select_controls(&body, "form[action$='/retry']").is_empty());
    let mut forged = cancel.clone();
    forged.insert("csrf".into(), "wrong".into());
    assert_eq!(
        f.submit(CANCEL, "cancel", &forged, true).await.status(),
        403
    );
    assert!(f.receipt_deadlines().is_empty());
    let (one, two) = tokio::join!(
        f.submit(CANCEL, "cancel", &cancel, true),
        f.submit(CANCEL, "cancel", &cancel, true)
    );
    let statuses = [one.status().as_u16(), two.status().as_u16()];
    assert!(statuses.contains(&202));
    assert!(statuses.iter().all(|code| matches!(code, 202 | 409)));
    let receipts = f.receipt_deadlines();
    assert_eq!(receipts.len(), 1);
    assert!(f.fetch(CANCEL).await.cancel_requested);
    let marker_id = keys::research("cancel", &f.tenant, CANCEL).unwrap();
    let marker = |command| {
        redis::cmd(command)
            .arg(&marker_id)
            .query::<Vec<u8>>(&mut f.portal.valkey.connection())
            .unwrap()
    };
    let before = marker("DUMP");
    let mut stale = cancel.clone();
    stale.insert("idempotency_key".into(), "marker-only-stale-action".into());
    assert_eq!(f.submit(CANCEL, "cancel", &stale, true).await.status(), 409);
    assert_eq!(
        f.submit(CANCEL, "cancel", &cancel, false).await.status(),
        303
    );
    assert_eq!(f.receipt_deadlines(), receipts);
    assert_eq!(marker("DUMP"), before);
    let mut mismatch = cancel.clone();
    mismatch.insert("expected_revision".into(), "0".into());
    assert_eq!(
        f.submit(CANCEL, "cancel", &mismatch, true).await.status(),
        409
    );
    let lease = keys::research("lease", &f.tenant, RETRY).unwrap();
    assert_eq!(
        redis::cmd("SET")
            .arg(&lease)
            .arg("occupied")
            .arg("EX")
            .arg(60)
            .query::<String>(&mut f.portal.valkey.connection())
            .unwrap(),
        "OK"
    );
    assert_eq!(f.submit(RETRY, "retry", &retry, true).await.status(), 409);
    assert_eq!(f.fetch(RETRY).await.state, "partial");
    assert_eq!(
        redis::cmd("DEL")
            .arg(&lease)
            .query::<u64>(&mut f.portal.valkey.connection())
            .unwrap(),
        1
    );
    f.portal
        .workflows
        .fail
        .store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(f.submit(RETRY, "retry", &retry, true).await.status(), 503);
    let accepted = f.fetch(RETRY).await;
    assert_eq!(accepted.state, "queued");
    let replay = f.submit(RETRY, "retry", &retry, true).await;
    assert_eq!(replay.status(), 202);
    assert_eq!(replay.headers()["location"], detail(RETRY));
    assert_eq!(
        f.fetch(RETRY).await.to_payload().unwrap(),
        accepted.to_payload().unwrap()
    );

    // The cancellation receipt still matches when the retained job has passed
    // its logical deadline. Test Valkey state directly so no clock sleep is needed.
    let mut current = f.fetch(CANCEL).await;
    current.deadline = FiniteF64::new(f.now.seconds() - 1.0).unwrap();
    let key = keys::research("job", &f.tenant, CANCEL).unwrap();
    assert_eq!(
        redis::cmd("SET")
            .arg(&key)
            .arg(ssx_json::to_string(&current.to_payload().unwrap()).unwrap())
            .arg("KEEPTTL")
            .query::<String>(&mut f.portal.valkey.connection())
            .unwrap(),
        "OK"
    );
    assert_eq!(
        f.submit(CANCEL, "cancel", &cancel, true).await.status(),
        202
    );
    assert_eq!(marker("DUMP"), before);
    // Replayed authority is still denied once the underlying record disappears.
    assert_eq!(
        redis::cmd("PEXPIREAT")
            .arg(&key)
            .arg(1)
            .query::<u64>(&mut f.portal.valkey.connection())
            .unwrap(),
        1
    );
    let gone = f.submit(CANCEL, "cancel", &cancel, true).await;
    assert_eq!(gone.status(), 404);
    let denial = gone.text().await.unwrap();
    for id in ["unknown-job", "denied-scope"] {
        let response = f.submit(id, "cancel", &cancel, true).await;
        assert_eq!(response.status(), 404);
        assert_eq!(response.text().await.unwrap(), denial);
    }
    f.portal.directory.0.lock().unwrap().memberships[0]
        .grants
        .remove("workflow.research.retry");
    assert_eq!(f.submit(RETRY, "retry", &retry, true).await.status(), 403);
    assert_eq!(
        f.fetch(RETRY).await.to_payload().unwrap(),
        accepted.to_payload().unwrap()
    );
}
