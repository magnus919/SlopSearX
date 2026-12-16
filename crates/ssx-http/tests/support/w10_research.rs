//! Browser resource actions, native worker turn, and exact Valkey state.
use super::{Fixture, PrivateValkey, fixture_workflows, index, reader_policy, select_controls};
use ssx_application::{
    NoopSink, PortFuture, SearchEngine,
    browser_identity::{
        BrowserMutation, BrowserWorkflow, BrowserWorkflowKind, BrowserWorkflowPage,
        BrowserWorkflowRead,
    },
    cache::RoutingIdentity,
    snapshot::{SnapshotRepository, SnapshotService, SnapshotTtl},
};
use ssx_domain::{
    AdapterResponse, FiniteF64, JobId, SearchRequest, SearchResult, TenantId, WallClockTimestamp,
    browser_identity::{BrowserContext, BrowserError, BrowserSecret},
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

pub(super) struct ResearchFixture {
    pub(super) portal: Fixture,
    pub(super) backend: Arc<Valkey>,
    pub(super) jobs: ResearchStore,
    pub(super) tenant: TenantId,
    now: WallClockTimestamp,
}

impl ResearchFixture {
    pub(super) async fn new() -> Self {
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

    pub(super) async fn fetch(&self, id: &str) -> ResearchJob {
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
pub(super) struct OfflineResearch(pub(super) Mutex<Vec<String>>);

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

pub(super) fn worker(fixture: &ResearchFixture, engine: Arc<dyn SearchEngine>) -> ResearchRunner {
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

pub(super) fn browser_context(tenant: &TenantId) -> BrowserContext {
    BrowserContext {
        principal_id: "principal".into(),
        tenant_id: tenant.to_string(),
        tenant_label: "Tenant A".into(),
        grants: [
            "workflow.read",
            "workflow.research.retry",
            "workflow.research.cancel",
        ]
        .map(str::to_owned)
        .into_iter()
        .collect(),
        principal_revision: 1,
        membership_revision: 1,
        generation: 1,
        csrf: BrowserSecret::new("w10-fixture-only-csrf".into()).unwrap(),
    }
}

/// Pause selected EVAL requests before sending them to the real Valkey. The
/// fixture's worker uses a separate, direct connection while the browser waits.
pub(super) struct PausedResearchValkey {
    backend: Arc<Valkey>,
    pub(super) reached: tokio::sync::mpsc::Receiver<tokio::sync::oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<()>,
    pub(super) observed_reply: tokio::sync::watch::Receiver<bool>,
}

impl PausedResearchValkey {
    async fn start(server: &PrivateValkey, pauses: usize) -> Self {
        Self::start_before(server, pauses, b"\r\nEVAL\r\n", None).await
    }

    pub(super) async fn start_before(
        server: &PrivateValkey,
        pauses: usize,
        marker: &'static [u8],
        expected_reply: Option<&'static [u8]>,
    ) -> Self {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let socket = server.dir.join("s.sock");
        let (reached_tx, reached) = tokio::sync::mpsc::channel(1);
        let (observed, observed_reply) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(async move {
            let (client, _) = listener.accept().await.unwrap();
            let upstream = tokio::net::UnixStream::connect(socket).await.unwrap();
            let (mut read, mut reply) = client.into_split();
            let (mut results, mut write) = upstream.into_split();
            let requests = async move {
                let mut tail = Vec::new();
                let mut buffer = [0; 8192];
                let mut remaining = pauses;
                loop {
                    let count = read.read(&mut buffer).await.unwrap();
                    if count == 0 {
                        break;
                    }
                    tail.extend_from_slice(&buffer[..count]);
                    if remaining > 0 && tail.windows(marker.len()).any(|part| part == marker) {
                        let (resume, paused) = tokio::sync::oneshot::channel();
                        reached_tx.send(resume).await.unwrap();
                        paused.await.unwrap();
                        remaining -= 1;
                        tail.clear();
                    } else if tail.len() >= marker.len() {
                        tail.drain(..tail.len() + 1 - marker.len());
                    }
                    write.write_all(&buffer[..count]).await.unwrap();
                }
            };
            let responses = async move {
                let Some(expected) = expected_reply else {
                    tokio::io::copy(&mut results, &mut reply).await.unwrap();
                    return;
                };
                let mut buffer = [0; 8192];
                let mut tail = Vec::new();
                loop {
                    let count = results.read(&mut buffer).await.unwrap();
                    if count == 0 {
                        break;
                    }
                    tail.extend_from_slice(&buffer[..count]);
                    if tail.windows(expected.len()).any(|bytes| bytes == expected) {
                        observed.send_replace(true);
                    }
                    if tail.len() >= expected.len() {
                        tail.drain(..tail.len() + 1 - expected.len());
                    }
                    reply.write_all(&buffer[..count]).await.unwrap();
                }
            };
            tokio::select! {
                _ = requests => (),
                _ = responses => (),
            }
        });
        Self {
            backend: Arc::new(
                Valkey::new(&format!("redis://{address}"), Duration::from_secs(5)).unwrap(),
            ),
            reached,
            task,
            observed_reply,
        }
    }

    pub(super) fn workflows(&self) -> ssx_infra::browser_identity::BrowserWorkflows {
        fixture_workflows(
            self.backend.clone(),
            reader_policy(),
            BTreeMap::from([("wikipedia".into(), false)]),
        )
    }
}

impl Drop for PausedResearchValkey {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[tokio::test]
#[ignore = "run the explicit W10 gate with deterministic native worker interleaving"]
async fn w10_research_replay_rechecks_worker_drift() {
    let f = ResearchFixture::new().await;
    f.create(&f.job(RETRY, "partial")).await;
    assert_eq!(f.portal.login().await.status(), 303);
    index::choose(&f.portal, "a").await;
    let form = f.form(RETRY, "retry").await;
    assert_eq!(f.submit(RETRY, "retry", &form, true).await.status(), 202);
    let receipts = f.receipt_deadlines();
    let context = browser_context(&f.tenant);
    let mut proxy = PausedResearchValkey::start(&f.portal.valkey, 1).await;
    let browser = proxy.workflows();
    let engine = Arc::new(OfflineResearch::default());
    let runner = worker(&f, engine.clone());
    let (_shutdown, stop) = tokio::sync::watch::channel(false);
    let action = BrowserMutation {
        kind: "research",
        id: RETRY,
        action: "retry",
        revision: form["expected_revision"].parse().unwrap(),
        idempotency: &form["idempotency_key"],
        fields: &[],
    };
    let advance = async {
        let resume = proxy.reached.recv().await.unwrap();
        let finished = runner.run_once(stop).await.unwrap().unwrap();
        assert_eq!(finished.state, "succeeded");
        resume.send(()).unwrap();
        finished.to_payload().unwrap()
    };
    let (replay, finished) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(browser.mutate(&context, action), advance)
    })
    .await
    .unwrap();
    assert_eq!(replay, Ok(()));
    assert_eq!(f.fetch(RETRY).await.to_payload().unwrap(), finished);
    assert_eq!(f.receipt_deadlines(), receipts);
    assert_eq!(*engine.0.lock().unwrap(), [FAILED_QUERY]);
    assert_eq!(
        browser
            .mutate(
                &context,
                BrowserMutation {
                    kind: "research",
                    id: RETRY,
                    action: "retry",
                    revision: form["expected_revision"].parse().unwrap(),
                    idempotency: "different-key-for-stale-form",
                    fields: &[],
                }
            )
            .await,
        Err(BrowserError::Conflict),
    );

    // A progressing owner can exhaust the bounded rereads. The cancel signal
    // and receipt must remain absent when every authorized snapshot changes.
    f.create(&f.job(CANCEL, "queued")).await;
    let id = JobId::new(CANCEL).unwrap();
    let claim = f
        .jobs
        .claim(
            &id,
            "w10-worker-drift",
            NonZeroU64::new(30).unwrap(),
            &mut index::ResearchTokens,
            f.now,
            || ssx_domain::AttemptId::new("w10-drift-recovery").unwrap(),
        )
        .await
        .unwrap()
        .unwrap();
    let form = f.form(CANCEL, "cancel").await;
    let mut proxy = PausedResearchValkey::start(&f.portal.valkey, 3).await;
    let browser = proxy.workflows();
    let ongoing = async {
        for turn in 0..3 {
            let resume = proxy.reached.recv().await.unwrap();
            f.jobs
                .mutate(&id, &claim.token, |job| {
                    job.stop_reason = Some(format!("worker progress {turn}"));
                    Ok(())
                })
                .await
                .unwrap();
            resume.send(()).unwrap();
        }
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(
            browser.mutate(
                &context,
                BrowserMutation {
                    kind: "research",
                    id: CANCEL,
                    action: "cancel",
                    revision: form["expected_revision"].parse().unwrap(),
                    idempotency: &form["idempotency_key"],
                    fields: &[],
                }
            ),
            ongoing
        )
    })
    .await
    .unwrap();
    assert_eq!(result, Err(BrowserError::Unavailable));
    assert!(!f.fetch(CANCEL).await.cancel_requested);
    assert_eq!(f.receipt_deadlines(), receipts);
}

#[derive(Default)]
struct HeldOfflineResearch {
    engine: OfflineResearch,
    entered: tokio::sync::Notify,
    resume: tokio::sync::Notify,
}

impl SearchEngine for HeldOfflineResearch {
    fn search<'a>(&'a self, request: &'a SearchRequest) -> PortFuture<'a, AdapterResponse> {
        Box::pin(async move {
            self.entered.notify_one();
            self.resume.notified().await;
            self.engine.search(request).await
        })
    }
}

#[tokio::test]
#[ignore = "run the explicit W10 gate with real Valkey leases and the protected TLS console"]
async fn w10_research_retry_form_requires_free_lease() {
    let f = ResearchFixture::new().await;
    let mut job = f.job(RETRY, "queued");
    job.queries[0].state = "failed".into();
    job.queries.push(ResearchQuery {
        index: 1,
        query: "Later pending query".into(),
        intent: "web".into(),
        engines: vec!["wikipedia".into()],
        ..Default::default()
    });
    f.create(&job).await;
    assert_eq!(f.portal.login().await.status(), 303);
    index::choose(&f.portal, "a").await;

    let engine = Arc::new(HeldOfflineResearch::default());
    let runner = worker(&f, engine.clone());
    let (_shutdown, stop) = tokio::sync::watch::channel(false);
    let inspect = async {
        engine.entered.notified().await;
        let running = f.fetch(RETRY).await;
        assert_eq!(running.state, "running");
        assert!(running.queries[0].retryable());
        assert_eq!(running.queries[1].state, "running");
        let html = f
            .portal
            .get(&detail(RETRY))
            .await
            .error_for_status()
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(select_controls(&html, "form[action$='/retry']").is_empty());
        assert_eq!(select_controls(&html, "form[action$='/cancel']").len(), 3);
        engine.resume.notify_one();
    };
    let (completed, ()) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(runner.run_once(stop), inspect)
    })
    .await
    .unwrap();
    let completed = completed.unwrap().unwrap();
    assert_eq!(completed.state, "partial");
    assert_eq!(*engine.engine.0.lock().unwrap(), ["Later pending query"]);
    let form = f.form(RETRY, "retry").await;
    assert!(f.receipt_deadlines().is_empty());

    // A denied lease probe cannot enable the form, even when the job and its
    // evidence remain readable. Only this private test account lacks EXISTS.
    assert_eq!(
        redis::cmd("ACL")
            .arg("SETUSER")
            .arg("w10-no-lease-probe")
            .arg("on")
            .arg(">fixture-only-password")
            .arg("~*")
            .arg("+@read")
            .arg("+client|setinfo")
            .arg("+time")
            .arg("+ping")
            .arg("-exists")
            .query::<String>(&mut f.portal.valkey.connection())
            .unwrap(),
        "OK"
    );
    let restricted = Valkey::new(
        &format!(
            "{}?user=w10-no-lease-probe&pass=fixture-only-password",
            f.portal.valkey.url
        ),
        Duration::from_secs(2),
    )
    .unwrap();
    let browser = fixture_workflows(
        Arc::new(restricted),
        reader_policy(),
        BTreeMap::from([("wikipedia".into(), false)]),
    );
    let page = browser
        .read(
            &browser_context(&f.tenant),
            BrowserWorkflowRead::Detail {
                kind: BrowserWorkflowKind::Research,
                id: RETRY,
                event_cursor: None,
            },
        )
        .await
        .unwrap();
    let BrowserWorkflowPage::Detail(page) = page else {
        panic!("expected readable research detail")
    };
    assert_eq!(page.item.state, "partial");
    assert!(!page.evidence.is_empty());
    assert!(!page.research_control.unwrap().can_retry);

    // Represent a worker between acquiring its lease and updating the job.
    // An unchanged form revision cannot bypass the submit-time lease check.
    let id = JobId::new(RETRY).unwrap();
    let token = f
        .backend
        .acquire(
            &keys::research("lease", &f.tenant, RETRY).unwrap(),
            &mut index::ResearchTokens,
            NonZeroU64::new(20).unwrap(),
        )
        .await
        .unwrap()
        .unwrap();
    let unchanged = f.fetch(RETRY).await.to_payload().unwrap();
    assert_eq!(f.submit(RETRY, "retry", &form, true).await.status(), 409);
    assert_eq!(f.fetch(RETRY).await.to_payload().unwrap(), unchanged);
    assert!(f.receipt_deadlines().is_empty());
    assert_eq!(
        f.jobs.release(&id, &token).await.unwrap(),
        ssx_infra::valkey::Ownership::Applied
    );
    assert_eq!(f.submit(RETRY, "retry", &form, true).await.status(), 202);
    assert_eq!(f.fetch(RETRY).await.state, "queued");
    assert_eq!(f.receipt_deadlines().len(), 1);
}
