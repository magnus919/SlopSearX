//! Production browser admission and workflow calls with synthetic authority.
use super::persistence::{Store, server_ms, sha256};
use ssx_application::{
    browser_identity::{
        BrowserIdentity, BrowserMutation, BrowserWorkflow, BrowserWorkflowDetail,
        BrowserWorkflowKind, BrowserWorkflowPage, BrowserWorkflowRead,
    },
    policy::{PolicyService, SearchPolicy},
    saved::{SavedLimits, SavedPolicy, prepare_create},
    scope::{CatalogSnapshot, EngineCapability, ScopeResolver},
    snapshot::SnapshotRepository,
    staged,
};
use ssx_domain::{
    AttemptId, JobId, LeaseToken, QueryId, ScopeDecision, SearchResult, SearchSnapshot, SnapshotId,
    StagedSearchId, TenantId, WallClockExpiry, WallClockTimestamp,
    browser_identity::{
        BrowserAdmission, BrowserContext, BrowserError, BrowserMembership, BrowserPrincipal,
        BrowserSecret,
    },
    research::{ResearchCeilings, ResearchJob},
};
use ssx_infra::{
    browser_identity::{
        BrowserAuthority, BrowserAuthorityConfig, BrowserKeys, BrowserWorkflows, OidcSettings,
        StaticBrowserDirectory,
    },
    saved_events::{
        EventPublisher, StaticEventAuthority,
        codec::{Event, EventType},
        observations::NoopEventObserver,
    },
    valkey::{
        TokenSource, Valkey,
        browser_identity::BrowserStore,
        keys,
        research::{JobRead, ResearchStore},
        saved::SavedStore,
        snapshot::ValkeySnapshots,
    },
};
use ssx_json::json;
use std::{collections::BTreeMap, num::NonZeroU64, sync::Arc};

const TENANT: &str = "g04-final-tenant";
const PRINCIPAL: &str = "g04-final-principal";
const RESEARCH: &str = "g04-unknown-dispatch";
const SAVED: &str = "g04-saved";
const STAGED: &str = "g04-staged";
const SNAPSHOT: &str = "g04-selected-snapshot";
const GUARD_ACTION: &str = "workflow.saved.ack";
const GUARD_PENDING: &str = "g04-pending-guard";
const GUARD_DONE: &str = "g04-saved-ack-once";
const REQUEST_DIGEST: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

pub fn tenant() -> TenantId {
    TenantId::new(TENANT).unwrap()
}

fn secret(value: &str) -> BrowserSecret {
    BrowserSecret::new(value.into()).unwrap()
}

pub fn context() -> BrowserContext {
    BrowserContext {
        principal_id: PRINCIPAL.into(),
        tenant_id: TENANT.into(),
        tenant_label: "G04 fixture".into(),
        grants: [
            "workflow.read",
            "workflow.research.cancel",
            GUARD_ACTION,
            "workflow.compose",
        ]
        .map(str::to_owned)
        .into_iter()
        .collect(),
        principal_revision: 1,
        membership_revision: 1,
        generation: 1,
        csrf: secret("g04-fixture-only"),
    }
}

fn policy() -> PolicyService {
    let mut policy = SearchPolicy::default();
    policy.grants.extend(
        [
            "research",
            "saved_searches",
            "saved_search_events",
            "staged_search",
        ]
        .map(str::to_owned),
    );
    let engine = EngineCapability {
        name: "wikipedia".into(),
        categories: vec!["general".into()],
        active: true,
        enabled: true,
        available: true,
        auth_ready: true,
        circuit_open: false,
        cost_class: "free".into(),
        health_status: "unknown".into(),
        health_stale: true,
        media_types: vec![],
        enforced_filters: BTreeMap::new(),
    };
    PolicyService {
        policy,
        catalog: CatalogSnapshot::new(vec![engine]).unwrap(),
        resolver: ScopeResolver::default(),
    }
}

fn staged_limits() -> staged::Limits {
    staged::Limits {
        granted: true,
        ..Default::default()
    }
}

fn workflows(backend: Arc<Valkey>) -> BrowserWorkflows {
    let policy = policy();
    let publisher = EventPublisher {
        authority: Arc::new(StaticEventAuthority {
            search: policy.clone(),
            saved_granted: true,
            events_granted: true,
        }),
        limits: Default::default(),
        observer: Arc::new(NoopEventObserver),
    };
    BrowserWorkflows::new(
        backend,
        policy,
        BTreeMap::from([("wikipedia".into(), true)]),
        publisher,
        staged_limits(),
        secret("g04-final-fixture-cursor-key-over-32-bytes"),
    )
}

async fn authority(store: &Store<'_>) -> BrowserAuthority {
    let issuer = "https://issuer.example.invalid";
    let directory = StaticBrowserDirectory::new(vec![BrowserPrincipal {
        principal_id: PRINCIPAL.into(),
        issuer: issuer.into(),
        subject: "g04-final-subject".into(),
        revision: 1,
        enabled: true,
        memberships: vec![BrowserMembership {
            tenant_id: TENANT.into(),
            display_name: "G04 fixture".into(),
            grants: context().grants,
            revision: 1,
            enabled: true,
        }],
    }])
    .unwrap();
    let config = BrowserAuthorityConfig::new(
        OidcSettings::new(
            issuer.into(),
            "g04-final-fixture".into(),
            secret("g04-idp-fixture-only"),
            "https://portal.example.invalid/auth/callback".into(),
        )
        .unwrap(),
        BrowserKeys::new(secret("g04-final-fixture-browser-key-over-32-bytes"), None).unwrap(),
        secret("g04-final-fixture-audit-key-over-32-bytes"),
        Vec::new(),
    );
    BrowserAuthority::new(
        BrowserStore::new(store.native()),
        Arc::new(directory),
        config,
    )
    .await
    .unwrap()
}

fn seconds(value: u64) -> NonZeroU64 {
    NonZeroU64::new(value).unwrap()
}

fn at(value: f64) -> WallClockTimestamp {
    WallClockTimestamp::new(value).unwrap()
}

struct Token;
impl TokenSource<JobId> for Token {
    fn next_token(&mut self) -> LeaseToken<JobId> {
        LeaseToken::new("g04-final-interrupted-worker").unwrap()
    }
}

async fn seed_research(store: &Store<'_>, now: f64) {
    let research = ResearchStore::new(store.native(), tenant());
    let job = ResearchJob::from_payload(json!({
        "job_id":RESEARCH, "tenant":TENANT, "question":"Synthetic unknown outcome",
        "created_at":now, "deadline":now+600.0, "strategy":"broad",
        "queries":[{"index":0,"query":"fixture","intent":"general","engines":["wikipedia"]}]
    }))
    .unwrap();
    assert!(research.create(&job).await.unwrap().1);
    let id = JobId::new(RESEARCH).unwrap();
    let owner = research
        .claim(
            &id,
            "g04-final-owner",
            seconds(120),
            &mut Token,
            at(now),
            || AttemptId::new("g04-recovered-unknown-attempt").unwrap(),
        )
        .await
        .unwrap()
        .unwrap();
    research
        .mutate(&id, &owner.token, |job| {
            job.initialize_budget(ResearchCeilings {
                queries: 2,
                engines_per_query: 1,
                results: 2,
            })?;
            assert!(job.reserve_attempt(0, AttemptId::new("g04-dispatch-unknown")?, at(now))?);
            Ok(())
        })
        .await
        .unwrap();
}

async fn seed_saved(store: &Store<'_>, now: f64) {
    let search = policy();
    let auth = BTreeMap::from([("wikipedia".into(), true)]);
    let limits = SavedLimits::default();
    let policy = SavedPolicy {
        search: &search,
        saved_granted: true,
        auth_configured: &auth,
        limits: &limits,
    };
    let prepared = prepare_create(
        &policy,
        TENANT,
        SAVED,
        &json!({"query":"G04 saved fixture","engines":["wikipedia"],"interval_seconds":60}),
        now,
    )
    .unwrap();
    assert!(
        SavedStore::new(store.native(), tenant())
            .create(&prepared)
            .await
            .unwrap()
    );
    let event = Event::definition(
        prepared.definition(),
        EventType::DefinitionPaused,
        now,
        "event-g04-saved-retained",
    )
    .unwrap();
    let key = keys::saved("events", &tenant(), None).unwrap();
    let _: String = redis::cmd("XADD")
        .arg(&key)
        .arg("*")
        .arg("payload")
        .arg(event.bytes().unwrap())
        .query(&mut store.connection())
        .unwrap();
    let expiry: u64 = redis::cmd("EXPIRE")
        .arg(&key)
        .arg(300)
        .query(&mut store.connection())
        .unwrap();
    assert_eq!(expiry, 1);
}

async fn seed_staged(store: &Store<'_>, now: f64) {
    let query = "G04 source fixture";
    let plan = staged::Plan::build(
        &policy(),
        &staged_limits(),
        &staged::Input {
            query: query.into(),
            objectives: json!({"deadline_ms":1000,"max_engine_calls":1}),
            initial_scope: json!({"engines":["wikipedia"]}),
            fallback_scope: None,
            allow_scope_expansion: false,
            filters: None,
        },
    )
    .unwrap();
    let tenant = tenant();
    let record = plan
        .record(&tenant, &StagedSearchId::new(STAGED).unwrap(), now - 2.0)
        .unwrap();
    let mut record = record.value().clone();
    record["state"] = json!("completed");
    record["selected_result_attempt_id"] = json!("g04-staged-attempt");
    record["budget"]["reserved"] = json!(1);
    record["budget"]["observed"] = json!(1);
    let stage = &mut record["stages"].as_array_mut().unwrap()[0];
    stage["state"] = json!("done");
    stage["attempts"] = json!([{
        "attempt_id":"g04-staged-attempt","cursor":SNAPSHOT,"query_id":"g04-staged-query",
        "state":"done","started_at":now-2.0,"finished_at":now-1.0,
        "reserved_engine_calls":1,"observed_engine_calls":1,
        "engine_outcomes":[],"enforcement":stage["enforcement"]
    }]);
    let record = ssx_domain::staged::Record::from_value(record).unwrap();
    let snapshot = SearchSnapshot::new(
        SnapshotId::new(SNAPSHOT).unwrap(),
        query.into(),
        QueryId::new("g04-staged-query").unwrap(),
        vec![SearchResult {
            title: "Synthetic captured result".into(),
            url: "https://example.invalid/g04-staged".into(),
            engine: "wikipedia".into(),
            ..Default::default()
        }],
        ScopeDecision {
            selected_engines: vec!["wikipedia".into()],
            ..Default::default()
        },
        tenant.clone(),
        at(now - 1.0),
        Some(WallClockExpiry::new(now + 180.0).unwrap()),
    )
    .unwrap();
    ValkeySnapshots::new(store.native())
        .create(&snapshot, seconds(180))
        .await
        .unwrap();
    redis::cmd("SETEX")
        .arg(keys::staged("record", &tenant, Some(STAGED)).unwrap())
        .arg(180)
        .arg(ssx_json::to_vec(record.value()).unwrap())
        .query::<()>(&mut store.connection())
        .unwrap();
    redis::cmd("ZADD")
        .arg(keys::staged("index", &tenant, None).unwrap())
        .arg(now - 2.0)
        .arg(STAGED)
        .query::<()>(&mut store.connection())
        .unwrap();
}

async fn detail(
    workflow: &BrowserWorkflows,
    context: &BrowserContext,
    kind: BrowserWorkflowKind,
    id: &str,
) -> BrowserWorkflowDetail {
    let BrowserWorkflowPage::Detail(view) = workflow
        .read(
            context,
            BrowserWorkflowRead::Detail {
                kind,
                id,
                event_cursor: None,
            },
        )
        .await
        .unwrap()
    else {
        panic!("expected retained fixture detail");
    };
    view
}

pub struct Commands {
    research_revision: u64,
    saved_revision: u64,
    saved_fields: [(String, String); 1],
    staged_revision: u64,
}

impl Commands {
    fn cancel(&self) -> BrowserMutation<'_> {
        BrowserMutation {
            kind: "research",
            id: RESEARCH,
            action: "cancel",
            revision: self.research_revision,
            idempotency: "g04-research-cancel-once",
            fields: &[],
        }
    }

    fn ack(&self) -> BrowserMutation<'_> {
        BrowserMutation {
            kind: "saved_search",
            id: SAVED,
            action: "ack",
            revision: self.saved_revision,
            idempotency: GUARD_DONE,
            fields: &self.saved_fields,
        }
    }

    fn ack_digest(&self) -> String {
        let revision = self.saved_revision;
        let cursor = &self.saved_fields[0].1;
        sha256(
            format!("saved_search\0{SAVED}\0ack\0{revision}\0{cursor}\0\0triangulate").as_bytes(),
        )
    }

    fn compose<'a>(&self, fields: &'a [(String, String)]) -> BrowserMutation<'a> {
        BrowserMutation {
            kind: "staged_search",
            id: STAGED,
            action: "compose",
            revision: self.staged_revision,
            idempotency: "g04-staged-compose-once",
            fields,
        }
    }
}

fn compose_fields(question: &str) -> [(String, String); 2] {
    [
        ("question".into(), question.into()),
        ("strategy".into(), "broad".into()),
    ]
}

pub async fn admit(store: &Store<'_>) -> Commands {
    let now = server_ms(&mut store.connection()) as f64 / 1000.0;
    seed_research(store, now).await;
    seed_saved(store, now).await;
    seed_staged(store, now).await;
    let workflow = workflows(store.native());
    let auth = authority(store).await;
    let context = context();
    let research = detail(&workflow, &context, BrowserWorkflowKind::Research, RESEARCH).await;
    assert!(research.research_control.as_ref().unwrap().can_cancel);
    let saved = detail(&workflow, &context, BrowserWorkflowKind::SavedSearch, SAVED).await;
    let staged = detail(
        &workflow,
        &context,
        BrowserWorkflowKind::StagedSearch,
        STAGED,
    )
    .await;
    let commands = Commands {
        research_revision: research.research_control.unwrap().revision,
        saved_revision: saved.saved_control.unwrap().revision,
        saved_fields: [(
            "cursor".into(),
            saved.saved_inbox.unwrap().acknowledgement.unwrap(),
        )],
        staged_revision: staged.staged_compose.unwrap().revision,
    };

    let digest = commands.ack_digest();
    // Exercise the outer W10 generic guard too. One claim is deliberately
    // left pending to represent an interrupted unknown outcome.
    assert!(matches!(
        auth.claim_mutation(&context, GUARD_ACTION, GUARD_PENDING, &digest)
            .await
            .unwrap(),
        BrowserAdmission::Claimed(_)
    ));
    let BrowserAdmission::Claimed(claim) = auth
        .claim_mutation(&context, GUARD_ACTION, GUARD_DONE, &digest)
        .await
        .unwrap()
    else {
        panic!("expected one initial acknowledgement claim");
    };
    workflow.mutate(&context, commands.ack()).await.unwrap();
    auth.finish_mutation(&context, GUARD_ACTION, GUARD_DONE, &digest, &claim)
        .await
        .unwrap();
    workflow.mutate(&context, commands.cancel()).await.unwrap();
    workflow
        .mutate(
            &context,
            commands.compose(&compose_fields("G04 compose once")),
        )
        .await
        .unwrap();
    let _ = verify_record(store).await;
    commands
}

pub async fn verify_record(store: &Store<'_>) -> String {
    let research = ResearchStore::new(store.native(), tenant());
    let JobRead::Found(job) = research.load(&JobId::new(RESEARCH).unwrap()).await else {
        panic!("charged synthetic job missing");
    };
    assert!(job.cancel_requested);
    assert_eq!(job.budget_used["attempts"], 1);
    assert_eq!(job.queries[0].attempts.len(), 1);
    assert_eq!(
        job.queries[0].attempts[0].attempt_id,
        "g04-dispatch-unknown"
    );
    assert_eq!(job.queries[0].attempts[0].state, "running");
    let jobs: Vec<String> = redis::cmd("KEYS")
        .arg(keys::research("job", &tenant(), "*").unwrap())
        .query(&mut store.connection())
        .unwrap();
    assert_eq!(jobs.len(), 2, "one existing job and one composed job");
    let composed = research
        .list_recent(None, 20)
        .await
        .unwrap()
        .into_iter()
        .find(|job| job.job_id != RESEARCH)
        .unwrap();
    assert_eq!(composed.question, "G04 compose once");
    let alias =
        keys::research_idempotency_v2(&tenant(), composed.idempotency_key.as_deref().unwrap());
    let alias: String = redis::cmd("GET")
        .arg(alias)
        .query(&mut store.connection())
        .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&alias).unwrap()["job_id"],
        composed.job_id
    );
    let stream: u64 = redis::cmd("XLEN")
        .arg(keys::saved("events", &tenant(), None).unwrap())
        .query(&mut store.connection())
        .unwrap();
    assert_eq!(stream, 1, "the acknowledgement publishes nothing");
    let entries: redis::streams::StreamRangeReply = redis::cmd("XRANGE")
        .arg(keys::saved("events", &tenant(), None).unwrap())
        .arg("-")
        .arg("+")
        .query(&mut store.connection())
        .unwrap();
    let positions: Vec<String> = redis::cmd("KEYS")
        .arg("mcp:saved:v2:event-ack:*")
        .query(&mut store.connection())
        .unwrap();
    assert_eq!(positions.len(), 1);
    let position: String = redis::cmd("GET")
        .arg(&positions[0])
        .query(&mut store.connection())
        .unwrap();
    assert_eq!(
        position, entries.ids[0].id,
        "the acknowledged position is the retained event"
    );
    composed.job_id
}

pub async fn replay_unchanged(store: &Store<'_>, commands: &Commands) {
    let workflow = workflows(store.native());
    let auth = authority(store).await;
    let digest = commands.ack_digest();
    let mut context = context();
    assert!(matches!(
        auth.claim_mutation(&context, GUARD_ACTION, GUARD_DONE, &digest)
            .await
            .unwrap(),
        BrowserAdmission::Replay
    ));
    assert!(matches!(
        auth.claim_mutation(&context, GUARD_ACTION, GUARD_PENDING, &digest)
            .await,
        Err(BrowserError::Conflict)
    ));
    assert!(matches!(
        auth.claim_mutation(&context, GUARD_ACTION, GUARD_DONE, REQUEST_DIGEST)
            .await,
        Err(BrowserError::Conflict)
    ));
    let wrong = secret("g04-wrong-finishing-claim");
    assert_eq!(
        auth.finish_mutation(&context, GUARD_ACTION, GUARD_PENDING, &digest, &wrong)
            .await,
        Err(BrowserError::Conflict)
    );
    workflow.mutate(&context, commands.cancel()).await.unwrap();
    workflow.mutate(&context, commands.ack()).await.unwrap();
    let mut changed = commands.cancel();
    changed.revision = changed.revision.wrapping_add(1);
    assert_eq!(
        workflow.mutate(&context, changed).await,
        Err(BrowserError::Conflict)
    );
    context.tenant_id = "g04-other-tenant".into();
    assert_eq!(
        workflow.mutate(&context, commands.cancel()).await,
        Err(BrowserError::Missing)
    );
    assert_eq!(
        workflow.mutate(&context, commands.ack()).await,
        Err(BrowserError::Missing)
    );
}

pub async fn replay_composition(store: &Store<'_>, commands: &Commands) {
    workflows(store.native())
        .mutate(
            &context(),
            commands.compose(&compose_fields("G04 compose once")),
        )
        .await
        .unwrap();
}

pub async fn deny_changed_composition(store: &Store<'_>, commands: &Commands) {
    assert_eq!(
        workflows(store.native())
            .mutate(
                &context(),
                commands.compose(&compose_fields("G04 changed question"))
            )
            .await,
        Err(BrowserError::Conflict)
    );
}

pub fn seed_legacy(store: &Store<'_>) -> serde_json::Value {
    let mut records = Vec::new();
    for (state, nonce) in [("pending", "g04-old-pending"), ("done", "g04-old-done")] {
        let key_digest =
            sha256(format!("{PRINCIPAL}\0{TENANT}\0{GUARD_ACTION}\0{nonce}").as_bytes());
        let key = format!("portal:mutation:v1:{key_digest}");
        let mut record = serde_json::json!({
            "state":state, "request_digest":REQUEST_DIGEST, "claim_id":format!("g04-old-{state}-claim")
        });
        if state == "done" {
            record["result"] = serde_json::json!({"status":"acknowledged"});
        }
        let raw = record.to_string();
        let mut connection = store.connection();
        let start = server_ms(&mut connection);
        let result: String = redis::cmd("SET")
            .arg(&key)
            .arg(&raw)
            .arg("NX")
            .arg("EX")
            .arg(600)
            .query(&mut connection)
            .unwrap();
        assert_eq!(result, "OK");
        let expiry: i64 = redis::cmd("PEXPIRETIME")
            .arg(&key)
            .query(&mut connection)
            .unwrap();
        assert!((start + 600_000..=server_ms(&mut connection) + 600_000).contains(&expiry));
        records.push(serde_json::json!({
            "key":key,"nonce":nonce,"state":state,"sha256":sha256(raw.as_bytes()),
            "raw":raw,"deadline_ms":expiry
        }));
    }
    serde_json::json!({
        "tenant":TENANT,"principal":PRINCIPAL,"action":GUARD_ACTION,
        "request_digest":REQUEST_DIGEST,"records":records
    })
}
