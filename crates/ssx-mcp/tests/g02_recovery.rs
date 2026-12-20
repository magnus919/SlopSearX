#![cfg(target_os = "linux")]

#[allow(dead_code)] // Other packaged fixtures use the same guard's self-launch path.
#[path = "../../ssx-infra/tests/support/packaged_loopback.rs"]
mod packaged_loopback;

#[path = "g02_support/fault.rs"]
mod fault;
#[path = "g02_support/fixtures.rs"]
mod fixtures;

use fixtures::{CASE_DEADLINE, Fixture, OWNER, Upstream, until};
use rmcp::{
    ServiceExt,
    model::CallToolRequestParams,
    transport::{
        StreamableHttpClientTransport, streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use serde_json::json;
use ssx_application::saved::{SavedPolicy, prepare_create};
use ssx_domain::{
    FiniteF64, JobId, LeaseToken, SavedSearchId, TenantId,
    oauth::{ClientRegistration, CodeGrant, OAuthSettings, OAuthTtls, Secret},
    research::{ResearchJob, ResearchQuery},
    saved::{SavedDefinition, SavedSlot},
};
use ssx_infra::valkey::{
    Valkey, keys,
    oauth::OAuthStore,
    research::{Error as ResearchError, JobRead, ResearchStore},
    saved::SavedStore,
};
use std::{
    collections::BTreeMap,
    sync::{Arc, atomic::AtomicBool},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::time::timeout;

const EXHAUSTED: &str = "g02-exhausted";
const RETRY: &str = "g02-retry";
const SCHEDULE: &str = "g02-schedule";
const NEXT_SCHEDULE: &str = "g02-next-schedule";
const AUTHORITY: &str = "g02-scheduler";
const ISSUER: &str = "http://127.0.0.1";
const CJSON_ROUND_TRIP: &str = "return cjson.encode(cjson.decode(ARGV[1]))";

fn tenant() -> TenantId {
    TenantId::new(OWNER).unwrap()
}

fn job(id: &JobId, attempts: u64) -> ResearchJob {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64();
    ResearchJob {
        job_id: id.as_str().into(),
        tenant: OWNER.into(),
        question: id.as_str().into(),
        strategy: "triangulate".into(),
        created_at: FiniteF64::new(now).unwrap(),
        deadline: FiniteF64::new(now + 115.0).unwrap(),
        budget_limits: BTreeMap::from([
            ("queries".into(), 1),
            ("engines_per_query".into(), 1),
            ("attempts".into(), attempts),
            ("engine_attempts".into(), attempts),
            ("results".into(), 10),
        ]),
        budget_used: BTreeMap::from([
            ("attempts".into(), 0),
            ("engine_attempts".into(), 0),
            ("results".into(), 0),
        ]),
        queries: vec![ResearchQuery {
            query: id.as_str().into(),
            intent: "web".into(),
            engines: vec!["openlibrary".into()],
            ..Default::default()
        }],
        ..Default::default()
    }
}

async fn read_job(store: &ResearchStore, id: &JobId) -> ResearchJob {
    let JobRead::Found(record) = store.load(id).await else {
        panic!("private research record unavailable")
    };
    *record
}

#[tokio::test]
#[ignore = "requires the protected G02 runner and exact O04 executable witnesses"]
async fn packaged_research_worker_recovers_charged_attempts() {
    let fixture = Fixture::start("worker").await;
    let mut provider = Upstream::start().await;
    let environment = fixture.environment(provider.address);
    let store = ResearchStore::new(fixture.valkey.clone(), tenant());
    let exhausted = JobId::new(EXHAUSTED).unwrap();
    let retry = JobId::new(RETRY).unwrap();
    store.create(&job(&exhausted, 1)).await.unwrap();
    store.create(&job(&retry, 2)).await.unwrap();

    let mut first = fixture.worker(&environment, provider.address).await;
    let a = provider.next().await;
    let b = provider.next().await;
    let mut dispatched = [a.query.as_str(), b.query.as_str()];
    dispatched.sort_unstable();
    assert_eq!(dispatched, [EXHAUSTED, RETRY]);

    let mut interrupted = Vec::new();
    for id in [&exhausted, &retry] {
        let before = read_job(&store, id).await;
        assert_eq!(before.state, "running");
        assert_eq!(before.budget_used["attempts"], 1);
        assert_eq!(before.budget_used["engine_attempts"], 1);
        assert_eq!(before.budget_used["results"], 0);
        assert_eq!(before.queries[0].attempts.len(), 1);
        let attempt = &before.queries[0].attempts[0];
        assert_eq!(attempt.state, "running");
        assert!(!attempt.attempt_id.is_empty());
        interrupted.push((before.lease_token.unwrap(), attempt.attempt_id.clone()));
    }
    let mut replacement = fixture.worker(&environment, provider.address).await;
    replacement.assert_running();
    // Both upstream responses are still held, so this is process loss after
    // dispatch, rather than graceful cancellation or a fabricated store record.
    first.crash().await;
    a.peer_closed().await;
    b.peer_closed().await;

    for id in [&exhausted, &retry] {
        let lease = keys::research("lease", &tenant(), id.as_str()).unwrap();
        let ttl: i64 = fixture.redis(redis::cmd("PTTL").arg(&lease)).await;
        assert!(
            (1..=30_000).contains(&ttl),
            "worker's live lease disappeared or exceeded its contract"
        );
    }
    provider.quiet(Duration::from_secs(2)).await;
    for id in [&exhausted, &retry] {
        assert_eq!(read_job(&store, id).await.state, "running");
    }

    let request = provider.next().await;
    assert_eq!(request.query, RETRY);
    let resumed = read_job(&store, &retry).await;
    assert_ne!(
        resumed.lease_token.as_deref(),
        Some(interrupted[1].0.as_str())
    );
    assert_eq!(resumed.queries[0].attempts.len(), 2);
    assert_eq!(resumed.queries[0].attempts[1].state, "running");
    assert_eq!(resumed.budget_used["attempts"], 2);
    assert_eq!(resumed.budget_used["engine_attempts"], 2);
    let former_owner = LeaseToken::new(interrupted[1].0.clone()).unwrap();
    assert_eq!(
        store
            .mutate(&retry, &former_owner, |_| panic!(
                "stale owner entered the active claim"
            ))
            .await,
        Err(ResearchError::OwnershipLost)
    );
    assert_eq!(read_job(&store, &retry).await, resumed);
    request.success().await;

    let (limited, recovered) = until("worker recovery terminal records", async || {
        let limited = read_job(&store, &exhausted).await;
        let recovered = read_job(&store, &retry).await;
        (limited.state == "failed"
            && recovered.state == "succeeded"
            && limited.lease_token.is_none()
            && recovered.lease_token.is_none())
        .then_some((limited, recovered))
    })
    .await;
    assert!(matches!(
        limited.stop_reason.as_deref(),
        Some("attempt_budget_exhausted" | "engine_budget_exhausted")
    ));
    assert_eq!(limited.queries[0].attempts.len(), 1);
    assert_eq!(recovered.queries[0].attempts.len(), 2);
    assert_eq!(limited.budget_used["attempts"], 1);
    assert_eq!(limited.budget_used["engine_attempts"], 1);
    assert_eq!(limited.budget_used["results"], 0);
    assert_eq!(recovered.budget_used["attempts"], 2);
    assert_eq!(recovered.budget_used["engine_attempts"], 2);
    assert_eq!(recovered.budget_used["results"], 1);
    let completed_cursor = recovered.queries[0].attempts[1].cursor.clone().unwrap();
    assert_eq!(
        recovered.queries[0].attempts[1].admitted_result_ids,
        [format!("{completed_cursor}:0")]
    );
    for (record, (lease, attempt_id)) in [limited, recovered].iter().zip(interrupted) {
        let id = JobId::new(&record.job_id).unwrap();
        let old = &record.queries[0].attempts[0];
        assert_eq!(old.attempt_id, attempt_id);
        assert_eq!(old.state, "interrupted");
        assert!(old.admitted_result_ids.is_empty() && old.cursor.is_none());
        let lease_key = keys::research("lease", &tenant(), id.as_str()).unwrap();
        let ttl: i64 = fixture.redis(redis::cmd("PTTL").arg(lease_key)).await;
        assert_eq!(ttl, -2, "retired job still has a lease");
        let token = LeaseToken::new(lease).unwrap();
        assert_eq!(
            store
                .mutate(&id, &token, |_| panic!("stale research owner admitted"))
                .await,
            Err(ResearchError::OwnershipLost)
        );
        assert_eq!(&read_job(&store, &id).await, record);
    }
    let snapshots: Vec<String> = fixture
        .redis(redis::cmd("KEYS").arg(format!("mcp:snapshot:{OWNER}:*")))
        .await;
    assert_eq!(
        snapshots,
        [keys::snapshot(&tenant(), &completed_cursor)],
        "exactly one succeeded attempt snapshot"
    );
    provider.quiet(Duration::from_secs(2)).await;
    replacement.shutdown().await;
    provider.finish(3).await;
    fixture.finish().await;
    println!(
        "G02_RESEARCH_RECOVERY_OK exhausted_attempts=1 retry_attempts=2 accepted_requests=3 snapshots=1 stale_owner=denied"
    );
}

async fn seed_schedule(
    fixture: &Fixture,
    environment: &BTreeMap<String, String>,
    store: &SavedStore,
    id: &str,
) -> SavedDefinition {
    // Resolve the packaged policy using a separate connection to the same
    // private Valkey. The temporary runtime owns this connection's shutdown.
    let policy_store = Arc::new(Valkey::new(&fixture.valkey_url, Duration::from_secs(2)).unwrap());
    let (_, runtime, _) = ssx_mcp::workflow_runtime::assemble(
        policy_store.clone(),
        [tenant()].into(),
        Arc::new(AtomicBool::new(true)),
        environment,
    )
    .await
    .unwrap();
    let auth = [("openlibrary".to_owned(), false)].into();
    let policy = SavedPolicy {
        search: &runtime.policy,
        saved_granted: true,
        auth_configured: &auth,
        limits: &Default::default(),
    };
    // Use an actual fractional Valkey clock sample whose due time changes
    // when the claim's cjson encoding rounds it.
    let now = until(
        "private Valkey clock sample with cjson rounding",
        async || {
            let now = store.now().await.unwrap();
            let due = (now - 61.0) + 60.0;
            let rounded: Vec<u8> = fixture
                .redis(
                    redis::cmd("EVAL")
                        .arg(CJSON_ROUND_TRIP)
                        .arg(0)
                        .arg(ssx_json::to_vec(&due).unwrap()),
                )
                .await;
            let rounded: f64 = ssx_json::from_slice(&rounded).unwrap();
            (rounded != due).then_some(now)
        },
    )
    .await;
    let definition = prepare_create(
        &policy, OWNER, id,
        &ssx_json::json!({"query":id,"engines":["openlibrary"],"interval_seconds":60,"expires_in_seconds":600}),
        now - 61.0,
    ).unwrap();
    assert!(store.create(&definition).await.unwrap());
    let key = keys::saved("definition", &tenant(), Some(id)).unwrap();
    let original: Vec<u8> = fixture.redis(redis::cmd("GET").arg(key)).await;
    let original_value = ssx_json::from_slice(&original).unwrap();
    assert_eq!(
        &SavedDefinition::from_payload(&original_value).unwrap(),
        definition.definition()
    );
    let normalized: Vec<u8> = fixture
        .redis(
            redis::cmd("EVAL")
                .arg(CJSON_ROUND_TRIP)
                .arg(0)
                .arg(original),
        )
        .await;
    let normalized =
        SavedDefinition::from_payload(&ssx_json::from_slice(&normalized).unwrap()).unwrap();
    assert_ne!(
        normalized.next_due.get(),
        definition.definition().next_due.get(),
        "fixture did not exercise the claim's fractional due-time transformation"
    );
    normalized.validate_binding(OWNER, id).unwrap();
    assert_ne!(
        normalized.slot(now).unwrap().run_id,
        definition.definition().slot(now).unwrap().run_id,
        "provisional and durable slot identities must differ in this fixture"
    );
    runtime.shutdown().await.unwrap();
    assert_eq!(
        policy_store.ping().await,
        Err(ssx_infra::valkey::Failure::Closed)
    );
    fixture.valkey.ping().await.unwrap();
    normalized
}

struct HeldSchedule {
    slot: SavedSlot,
    target: fault::CommitTarget,
}

async fn held_schedule(
    fixture: &Fixture,
    store: &SavedStore,
    expected: SavedDefinition,
    previous_events: i64,
) -> HeldSchedule {
    let search_id = expected.search_id.as_str();
    let tenant = tenant();
    let definition_key = keys::saved("definition", &tenant, Some(search_id)).unwrap();
    let lease_key = keys::saved("lease", &tenant, Some(search_id)).unwrap();
    let (raw, lease): (Vec<u8>, Vec<u8>) = fixture
        .redis(redis::cmd("MGET").arg(&definition_key).arg(&lease_key))
        .await;
    let mut claimed = SavedDefinition::from_payload(&ssx_json::from_slice(&raw).unwrap()).unwrap();
    claimed.validate_binding(OWNER, search_id).unwrap();
    let token = claimed
        .lease_token
        .take()
        .expect("scheduler did not hold a lease");
    assert!(
        !lease.is_empty() && token.as_bytes() == lease.as_slice(),
        "claimed definition and live lease disagree"
    );
    let now = store.now().await.unwrap();
    let ttl: i64 = fixture.redis(redis::cmd("PTTL").arg(&lease_key)).await;
    assert!((1..=60_000).contains(&ttl) && claimed.lease_expires_at.get() > now);
    claimed.lease_expires_at = expected.lease_expires_at.clone();
    assert_eq!(claimed.next_due.get(), expected.next_due.get());
    assert_eq!(
        claimed, expected,
        "durable claim drifted beyond lease fields"
    );
    assert!(claimed.latest_run_id.is_none());
    assert_eq!(claimed.last_slot, -1);
    let slot = claimed.slot(now).unwrap();
    assert_eq!(slot.slot, 1);
    assert_eq!(slot.scheduled_at.get(), expected.next_due.get());

    let report_key = keys::saved(
        "report",
        &tenant,
        Some(&format!("{search_id}:{}", slot.run_id)),
    )
    .unwrap();
    let reports = keys::saved("reports", &tenant, Some(search_id)).unwrap();
    let baseline = keys::saved("baseline", &tenant, Some(search_id)).unwrap();
    let published: i64 = fixture
        .redis(
            redis::cmd("EXISTS")
                .arg(&report_key)
                .arg(reports)
                .arg(baseline),
        )
        .await;
    assert_eq!(published, 0, "held schedule already published results");
    let events_key = keys::saved("events", &tenant, None).unwrap();
    let events: i64 = fixture.redis(redis::cmd("XLEN").arg(events_key)).await;
    assert_eq!(events, previous_events);
    println!("G02 verified held claim for {search_id}, prior events={previous_events}");
    HeldSchedule {
        slot,
        target: fault::CommitTarget {
            report_key,
            raw,
            lease,
        },
    }
}

async fn bearer(store: Arc<Valkey>) -> Secret {
    let ttls = OAuthTtls::default();
    let settings = OAuthSettings::new(ISSUER, ttls).unwrap();
    let store = OAuthStore::new(store, AUTHORITY, ttls).unwrap();
    store.register_client(ClientRegistration {
        client_id: OWNER.into(), client_secret: None,
        metadata: json!({"redirect_uris":["http://127.0.0.1/callback"],"token_endpoint_auth_method":"none"}).as_object().unwrap().clone(),
    }).await.unwrap();
    let grant = CodeGrant {
        client_id: OWNER.into(),
        scopes: vec![],
        code_challenge: "a".repeat(43),
        redirect_uri: "http://127.0.0.1/callback".into(),
        redirect_uri_provided_explicitly: true,
        resource: Some(settings.resource_server_url),
        subject: Some(OWNER.into()),
    };
    let code = store.create_code(grant.clone()).await.unwrap();
    store
        .redeem_code(&code.code, &grant)
        .await
        .unwrap()
        .access_token
}

async fn durable_schedule(fixture: &Fixture, search_id: &str, run_id: &str) -> [Vec<u8>; 2] {
    let report = keys::saved("report", &tenant(), Some(&format!("{search_id}:{run_id}"))).unwrap();
    let baseline = keys::saved("baseline", &tenant(), Some(search_id)).unwrap();
    [
        fixture.redis(redis::cmd("GET").arg(report)).await,
        fixture.redis(redis::cmd("GET").arg(baseline)).await,
    ]
}

async fn assert_publication(
    fixture: &Fixture,
    search_id: &str,
    run_id: &str,
    slot: i64,
    following_due: f64,
) -> [Vec<u8>; 2] {
    let store = SavedStore::new(fixture.valkey.clone(), tenant());
    let definition = store
        .load(&SavedSearchId::new(search_id).unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(definition.latest_run_id.as_deref(), Some(run_id));
    assert_eq!(definition.last_slot, slot);
    assert_eq!(definition.next_due.get(), following_due);
    assert_eq!(definition.revision, 1);
    assert!(definition.lease_token.is_none());

    let reports = keys::saved("reports", &tenant(), Some(search_id)).unwrap();
    let ids: Vec<String> = fixture
        .redis(redis::cmd("ZRANGE").arg(reports).arg(0).arg(-1))
        .await;
    assert_eq!(ids, [run_id]);
    let bytes = durable_schedule(fixture, search_id, run_id).await;
    let report: serde_json::Value = serde_json::from_slice(&bytes[0]).unwrap();
    let baseline: serde_json::Value = serde_json::from_slice(&bytes[1]).unwrap();
    assert_eq!(report["run_id"], run_id);
    assert_eq!(report["slot"], slot);
    assert_eq!(report["search_id"], search_id);
    assert_eq!(report["revision"], 1);
    assert_eq!(report["status"], "baseline_initialized");
    assert_eq!(report["observation"]["coverage"]["openlibrary"], "ok");
    assert_eq!(baseline["window"], report["observation"]["window"]);
    assert_eq!(
        baseline["observed_at"],
        report["observation"]["observed_at"]
    );
    assert_eq!(baseline["records"].as_object().unwrap().len(), 1);
    bytes
}

#[tokio::test]
#[ignore = "requires the protected G02 runner and exact O04 executable witnesses"]
async fn packaged_mcp_scheduler_deduplicates_committed_lost_reply() {
    let fixture = Fixture::start("scheduler").await;
    let mut provider = Upstream::start().await;
    let mut environment = fixture.environment(provider.address);
    environment.extend([
        ("MCP_HOST".into(), "127.0.0.1".into()),
        ("MCP_PORT".into(), "0".into()),
        ("MCP_OAUTH_ISSUER_URL".into(), ISSUER.into()),
        ("MCP_NATIVE_OAUTH_AUTHORITY".into(), AUTHORITY.into()),
        ("MCP_GRANT_SAVED_SEARCHES".into(), "1".into()),
        ("MCP_GRANT_SAVED_SEARCH_EVENTS".into(), "1".into()),
    ]);

    let store = SavedStore::new(fixture.valkey.clone(), tenant());
    let first_seed = seed_schedule(&fixture, &environment, &store, SCHEDULE).await;
    let token = bearer(fixture.valkey.clone()).await;
    let event_key = keys::saved("events", &tenant(), None).unwrap();
    let mut relay = fault::CommitReplyLoss::start(&fixture.socket).await;
    let (mut first, _) = fixture
        .mcp(&environment, provider.address, &relay.url)
        .await;
    let request = provider.next().await;
    assert_eq!(request.query, SCHEDULE);
    let held = held_schedule(&fixture, &store, first_seed, 0).await;
    relay.arm(held.target);
    let first_run = held.slot.run_id;
    let first_slot = held.slot.slot;
    let first_due = held.slot.following_due.get();
    request.success().await;
    let cursor = relay.lost_acknowledgement().await;
    let committed = assert_publication(&fixture, SCHEDULE, &first_run, first_slot, first_due).await;
    let first_event: redis::streams::StreamRangeReply = fixture
        .redis(redis::cmd("XRANGE").arg(&event_key).arg("-").arg("+"))
        .await;
    assert_eq!(first_event.ids.len(), 1);
    assert_eq!(first_event.ids[0].id, cursor);
    let committed_event: Vec<u8> = first_event.ids[0].get("payload").unwrap();
    first.crash().await;
    relay.finish().await;

    let next_seed = seed_schedule(&fixture, &environment, &store, NEXT_SCHEDULE).await;
    let (mut replacement, address) = fixture
        .mcp(&environment, provider.address, &fixture.valkey_url)
        .await;
    let request = provider.next().await;
    assert_eq!(
        request.query, NEXT_SCHEDULE,
        "restart dispatched the already published slot"
    );
    let held = held_schedule(&fixture, &store, next_seed, 1).await;
    let next_run = held.slot.run_id;
    let next_slot = held.slot.slot;
    let next_due = held.slot.following_due.get();
    request.success().await;
    until(
        "replacement scheduler publishes a new due definition",
        async || {
            let definition = store
                .load(&SavedSearchId::new(NEXT_SCHEDULE).unwrap())
                .await
                .unwrap()
                .unwrap();
            (definition.latest_run_id.as_deref() == Some(next_run.as_str())).then_some(())
        },
    )
    .await;
    assert_publication(&fixture, NEXT_SCHEDULE, &next_run, next_slot, next_due).await;
    assert_eq!(
        assert_publication(&fixture, SCHEDULE, &first_run, first_slot, first_due).await,
        committed,
        "restart changed the already-authoritative report or baseline"
    );
    let events: redis::streams::StreamRangeReply = fixture
        .redis(redis::cmd("XRANGE").arg(event_key).arg("-").arg("+"))
        .await;
    assert_eq!(events.ids.len(), 2);
    for (entry, (id, run)) in events
        .ids
        .iter()
        .zip([(SCHEDULE, &first_run), (NEXT_SCHEDULE, &next_run)])
    {
        let bytes: Vec<u8> = entry.get("payload").unwrap();
        let payload: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(payload["saved_search_id"], id);
        assert_eq!(payload["run_id"], run.as_str());
        assert_eq!(payload["event_type"], "report_created");
    }
    assert_eq!(events.ids[0].id, cursor);
    assert_eq!(
        events.ids[0].get::<Vec<u8>>("payload").unwrap(),
        committed_event
    );

    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        reqwest::header::AUTHORIZATION,
        format!("Bearer {}", token.expose()).parse().unwrap(),
    );
    let http = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(CASE_DEADLINE)
        .default_headers(headers)
        .build()
        .unwrap();
    let client = timeout(
        CASE_DEADLINE,
        ().serve(StreamableHttpClientTransport::with_client(
            http,
            StreamableHttpClientTransportConfig::with_uri(format!("http://{address}/mcp")),
        )),
    )
    .await
    .unwrap()
    .unwrap();
    let wire = timeout(
        CASE_DEADLINE,
        client.call_tool(
            CallToolRequestParams::new("slopsearx_read_saved_search_reports").with_arguments(
                json!({"search_id":SCHEDULE,"limit":10})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert_ne!(wire.is_error, Some(true));
    let wire = wire
        .structured_content
        .expect("wire tool omitted canonical structured payload");
    let reports = wire["reports"].as_array().unwrap();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0]["run_id"], first_run);
    timeout(CASE_DEADLINE, client.cancel())
        .await
        .unwrap()
        .unwrap();

    // Leave time for a full additional packaged scheduler poll without
    // reaching the following intended slot.
    provider.quiet(Duration::from_secs(6)).await;
    replacement.shutdown().await;
    provider.finish(2).await;
    fixture.finish().await;
    println!(
        "G02_SCHEDULER_RECOVERY_OK lost_commit_reply=1 preserved_reports=1 preserved_events=1 fresh_schedule=passed accepted_requests=2 wire_reread=passed"
    );
}
