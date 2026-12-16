//! W10 protocol and browser receipts using the T09 TLS/IdP fixture.
#[path = "w10_acceptance.rs"]
mod acceptance;
#[path = "w10_compose.rs"]
mod compose;
#[path = "w10_index.rs"]
mod index;
#[path = "w10_research.rs"]
mod research;

use super::{Fixture, PrivateValkey, csrf, t03_peer};
use scraper::{Html, Selector};
use ssx_application::{
    PortFuture,
    browser_identity::{
        BrowserMutation, BrowserWorkflow, BrowserWorkflowPage, BrowserWorkflowRead,
    },
    policy::{PolicyService, SearchPolicy},
    saved::{SavedLimits, SavedPolicy, prepare_create},
    scope::{CatalogSnapshot, EngineCapability, ScopeResolver},
    staged::Limits as StagedLimits,
};
use ssx_domain::{
    FiniteF64, SavedSearchId, TenantId,
    browser_identity::{BrowserContext, BrowserError},
};
use ssx_infra::{
    browser_identity::BrowserWorkflows,
    saved_events::{
        EventPublisher, StaticEventAuthority,
        codec::{ConsumerId, Cursor, Event, EventType},
        observations::NoopEventObserver,
    },
    valkey::{
        browser_identity::BrowserStore,
        keys,
        saved::{
            SavedStore,
            events::{EventLimits, acknowledgement_key},
        },
        search_runtime::{native_staged_limits, native_workflow_grants},
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

const FIRST: &str = "/workflows/saved_search/a%2Fsearch";
const FOREIGN: &str = "/workflows/saved_search/b-search";
const QUERY: &str = "Saved <script>literal</script> & text";
const OBJECT_DENIAL_BOUND: Duration = Duration::from_secs(2);

pub(super) async fn seed_and_open(
    valkey: &PrivateValkey,
    lose_reply: Arc<AtomicBool>,
) -> SavedFixtureWorkflows {
    let store = Arc::new(valkey.store());
    let now = BrowserStore::new(store.clone()).now().await.unwrap() as f64 / 1_000.0;
    let policy = reader_policy();
    let auth = BTreeMap::from([("wikipedia".into(), false)]);
    let limits = SavedLimits::default();
    let saved_policy = SavedPolicy {
        search: &policy,
        saved_granted: true,
        auth_configured: &auth,
        limits: &limits,
    };
    for (tenant, id, query) in [
        ("a", "a/search", QUERY),
        ("b", "b-search", "Other workspace"),
    ] {
        let prepared = prepare_create(
            &saved_policy,
            tenant,
            id,
            &ssx_json::json!({"query":query, "engines":["wikipedia"], "interval_seconds":60}),
            now,
        )
        .unwrap();
        assert!(
            SavedStore::new(store.clone(), TenantId::new(tenant).unwrap())
                .create(&prepared)
                .await
                .unwrap()
        );
    }
    SavedFixtureWorkflows {
        inner: fixture_workflows(store, policy, auth),
        lose_reply,
    }
}

fn fixture_workflows(
    store: Arc<ssx_infra::valkey::Valkey>,
    policy: PolicyService,
    auth: BTreeMap<String, bool>,
) -> BrowserWorkflows {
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
        store,
        policy,
        auth,
        publisher,
        ssx_application::staged::Limits {
            granted: true,
            ..Default::default()
        },
        ssx_domain::browser_identity::BrowserSecret::new(
            "test-w10-workflow-cursor-key-with-over-32-bytes".into(),
        )
        .unwrap(),
    )
}

fn reader_policy() -> PolicyService {
    let mut policy = SearchPolicy::default();
    policy.grants.extend(
        [
            "saved_searches",
            "saved_search_events",
            "research",
            "staged_search",
            "dependency_dossier",
            "security",
        ]
        .map(str::to_owned),
    );
    PolicyService {
        policy,
        catalog: CatalogSnapshot::new(
            [
                ("wikipedia", "general"),
                ("pypi", "packages"),
                ("nvd", "security"),
                ("brave", "general"),
            ]
            .into_iter()
            .map(|(name, category)| EngineCapability {
                name: name.into(),
                categories: vec![category.into()],
                active: true,
                enabled: true,
                available: true,
                auth_ready: name != "brave",
                circuit_open: false,
                cost_class: "free".into(),
                health_status: "unknown".into(),
                health_stale: true,
                media_types: vec![],
                enforced_filters: BTreeMap::new(),
            })
            .collect(),
        )
        .unwrap(),
        resolver: ScopeResolver::default(),
    }
}

pub(super) struct SavedFixtureWorkflows {
    inner: BrowserWorkflows,
    lose_reply: Arc<AtomicBool>,
}

impl BrowserWorkflow for SavedFixtureWorkflows {
    fn atomic_staged_composition(&self) -> bool {
        self.inner.atomic_staged_composition()
    }

    fn atomic_research_actions(&self) -> bool {
        self.inner.atomic_research_actions()
    }

    fn read<'a>(
        &'a self,
        context: &'a BrowserContext,
        request: BrowserWorkflowRead<'a>,
    ) -> PortFuture<'a, Result<BrowserWorkflowPage, BrowserError>> {
        self.inner.read(context, request)
    }

    fn mutate<'a>(
        &'a self,
        context: &'a BrowserContext,
        command: BrowserMutation<'a>,
    ) -> PortFuture<'a, Result<(), BrowserError>> {
        Box::pin(async move {
            self.inner.mutate(context, command).await?;
            if self.lose_reply.swap(false, Ordering::SeqCst) {
                return Err(BrowserError::CompletionUnknown);
            }
            Ok(())
        })
    }
}

fn form_controls(html: &str) -> BTreeMap<String, String> {
    select_controls(html, "form[action$='/pause'], form[action$='/resume']")
}

fn select_controls(html: &str, form: &str) -> BTreeMap<String, String> {
    let doc = Html::parse_document(html);
    doc.select(&Selector::parse(form).unwrap())
        .flat_map(|form| {
            form.select(&Selector::parse("input[type=hidden]").unwrap())
                .collect::<Vec<_>>()
        })
        .map(|input| {
            (
                input.value().attr("name").unwrap().to_owned(),
                input.value().attr("value").unwrap().to_owned(),
            )
        })
        .collect()
}

fn form_fields(controls: &BTreeMap<String, String>) -> Vec<(&str, &str)> {
    controls
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect()
}

async fn definition(fixture: &Fixture) -> ssx_domain::saved::SavedDefinition {
    SavedStore::new(
        Arc::new(fixture.valkey.store()),
        TenantId::new("a").unwrap(),
    )
    .load(&SavedSearchId::new("a/search").unwrap())
    .await
    .unwrap()
    .unwrap()
}

fn events(fixture: &Fixture) -> usize {
    let key = keys::saved("events", &TenantId::new("a").unwrap(), None).unwrap();
    redis::cmd("XLEN")
        .arg(key)
        .query(&mut fixture.valkey.connection())
        .unwrap()
}

fn delete_private_keys(fixture: &Fixture, pattern: &str) {
    let mut connection = fixture.valkey.connection();
    let keys: Vec<String> = redis::cmd("KEYS")
        .arg(pattern)
        .query(&mut connection)
        .unwrap();
    assert!(!keys.is_empty());
    for key in keys {
        assert_eq!(
            redis::cmd("EXPIRE")
                .arg(key)
                .arg(0)
                .query::<usize>(&mut connection)
                .unwrap(),
            1
        );
    }
}

#[tokio::test]
#[ignore = "run the explicit W10 gate with the private fixture executables"]
async fn w10_saved_protocol_transition_and_replay() {
    let f = Fixture::with_saved(true, true).await;
    let machine = f
        .client
        .get(format!("{}/workflows", f.portal.url))
        .header("accept", "application/json")
        .send()
        .await
        .unwrap();
    assert_eq!(machine.status(), 401);
    assert!(machine.headers().contains_key("www-authenticate"));
    assert_eq!(
        machine.json::<serde_json::Value>().await.unwrap()["status"],
        401
    );
    let authenticated = f.login().await;
    assert_eq!(authenticated.status(), 303);
    let valid_workflow_cookie = authenticated
        .headers()
        .get_all("set-cookie")
        .iter()
        .find_map(|header| {
            header
                .to_str()
                .ok()
                .filter(|value| value.starts_with("__Host-slopsearx_session="))
        })
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    t03_peer::public_cookie_equivalence(valid_workflow_cookie).await;
    let chooser = f.get("/auth/tenant").await.text().await.unwrap();
    assert_eq!(
        f.post(
            "/auth/tenant",
            &[("csrf", &csrf(&chooser)), ("tenant", "a")],
            &f.portal.url
        )
        .await
        .status(),
        303
    );
    let list = f.get("/workflows").await.text().await.unwrap();
    assert!(list.contains(FIRST));
    assert!(!list.contains("b-search"));
    assert!(list.contains("&lt;script&gt;literal&lt;/script&gt;"));
    for accept in ["text/html", "application/json"] {
        let mut samples = Vec::new();
        for target in ["missing", "b-search"] {
            let start = Instant::now();
            let response = f
                .client
                .get(format!("{}/workflows/saved_search/{target}", f.portal.url))
                .header("accept", accept)
                .send()
                .await
                .unwrap();
            let cache = response.headers()["cache-control"].clone();
            let content_type = response.headers()["content-type"].clone();
            let status = response.status();
            let body = response.bytes().await.unwrap();
            let elapsed = start.elapsed();
            assert!(
                elapsed < OBJECT_DENIAL_BOUND,
                "object denial exceeded bounded local fixture class"
            );
            println!(
                "W10 object denial {accept} class=local-bounded elapsed_us={}",
                elapsed.as_micros()
            );
            samples.push((status, cache, content_type, body));
        }
        assert_eq!(samples[0], samples[1]);
        assert_eq!(samples[0].0, 404);
        if accept == "application/json" {
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&samples[0].3).unwrap()["status"],
                404
            );
        }
    }
    let detail = f.get(FIRST).await.text().await.unwrap();
    let controls = form_controls(&detail);
    assert_eq!(controls["expected_revision"], "1");
    let fields = form_fields(&controls);
    let pause = format!("{FIRST}/pause");
    // Same authenticated form, invalid origin. No transition reaches the store.
    assert_eq!(
        f.post(&pause, &fields, "https://other.invalid")
            .await
            .status(),
        403
    );
    assert_eq!(definition(&f).await.revision, 1);
    let (one, two) = tokio::join!(
        f.post(&pause, &fields, &f.portal.url),
        f.post(&pause, &fields, &f.portal.url)
    );
    assert!([one.status(), two.status()].contains(&reqwest::StatusCode::SEE_OTHER));
    assert!(
        [one.status(), two.status()]
            .iter()
            .all(|status| matches!(status.as_u16(), 303 | 409))
    );
    assert!(definition(&f).await.paused);
    assert_eq!(definition(&f).await.revision, 2);
    assert_eq!(events(&f), 1);

    // Model expiration of T09's ephemeral claim in only this private Valkey.
    // The independent durable receipt must reconstruct success without an outbox write.
    delete_private_keys(&f, "portal:native:v1:*:mutation:*");
    assert_eq!(f.post(&pause, &fields, &f.portal.url).await.status(), 303);
    assert_eq!(events(&f), 1);
    let mut stale = controls.clone();
    stale.insert("idempotency_key".into(), "separate-stale-request".into());
    assert_eq!(
        f.post(&pause, &form_fields(&stale), &f.portal.url)
            .await
            .status(),
        409
    );
    let resume = format!("{FIRST}/resume");
    let next = form_controls(&f.get(FIRST).await.text().await.unwrap());
    let mut mismatched = next.clone();
    mismatched.insert(
        "idempotency_key".into(),
        controls["idempotency_key"].clone(),
    );
    delete_private_keys(&f, "portal:native:v1:*:mutation:*");
    assert_eq!(
        f.post(&resume, &form_fields(&mismatched), &f.portal.url)
            .await
            .status(),
        409
    );
    assert!(definition(&f).await.paused);
    assert_eq!(
        f.post(&resume, &form_fields(&next), &f.portal.url)
            .await
            .status(),
        303
    );
    assert!(!definition(&f).await.paused);
    assert_eq!(definition(&f).await.revision, 3);
    assert_eq!(events(&f), 1);

    // Discard the test workflow's reply after the actual Valkey transition commits.
    let pausing = form_controls(&f.get(FIRST).await.text().await.unwrap());
    let fields = form_fields(&pausing);
    f.workflows.fail.store(true, Ordering::SeqCst);
    let lost = f.post(&pause, &fields, &f.portal.url).await;
    assert_eq!(lost.status(), 503);
    let problem = lost.json::<serde_json::Value>().await.unwrap();
    assert_eq!(problem["title"], "Action outcome temporarily unavailable");
    assert_eq!(problem["status"], 503);
    assert!(definition(&f).await.paused);
    assert_eq!(definition(&f).await.revision, 4);
    assert_eq!(events(&f), 2);
    assert_eq!(f.post(&pause, &fields, &f.portal.url).await.status(), 409);
    delete_private_keys(&f, "portal:native:v1:*:mutation:*");
    assert_eq!(f.post(&pause, &fields, &f.portal.url).await.status(), 303);
    assert_eq!(definition(&f).await.revision, 4);
    assert_eq!(events(&f), 2);
    println!("W10 lost reply: service failure after commit, guarded retry, durable replay");

    let old_form = form_controls(&f.get(FIRST).await.text().await.unwrap());
    let chooser = f.get("/auth/tenant").await.text().await.unwrap();
    assert_eq!(
        f.post(
            "/auth/tenant",
            &[("csrf", &csrf(&chooser)), ("tenant", "b")],
            &f.portal.url
        )
        .await
        .status(),
        303
    );
    let foreign_detail = f.get(FOREIGN).await.text().await.unwrap();
    assert!(foreign_detail.contains("Other workspace"));
    assert!(form_controls(&foreign_detail).is_empty());
    assert_eq!(f.get(FIRST).await.status(), 404);
    assert_eq!(
        f.post(&pause, &form_fields(&old_form), &f.portal.url)
            .await
            .status(),
        403
    );
    let chooser = f.get("/auth/tenant").await.text().await.unwrap();
    assert_eq!(
        f.post(
            "/auth/tenant",
            &[("csrf", &csrf(&chooser)), ("tenant", "a")],
            &f.portal.url
        )
        .await
        .status(),
        303
    );
    let expiring = form_controls(&f.get(FIRST).await.text().await.unwrap());
    delete_private_keys(&f, "portal:native:v1:*:session:*");
    let denied = f.post(&pause, &form_fields(&expiring), &f.portal.url).await;
    assert_eq!(denied.status(), 303);
    assert!(
        denied.headers()["location"]
            .to_str()
            .unwrap()
            .starts_with("/auth/login?")
    );
    assert_eq!(definition(&f).await.revision, 4);
    assert_eq!(events(&f), 2);
}

async fn select_tenant(fixture: &Fixture, tenant: &str) {
    let chooser = fixture.get("/auth/tenant").await.text().await.unwrap();
    assert_eq!(
        fixture
            .post(
                "/auth/tenant",
                &[("csrf", &csrf(&chooser)), ("tenant", tenant)],
                &fixture.portal.url
            )
            .await
            .status(),
        303
    );
}

async fn saved_form(fixture: &Fixture, action: &str) -> BTreeMap<String, String> {
    let page = fixture
        .get(FIRST)
        .await
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    select_controls(&page, &format!("form[action$='/{action}']"))
}

async fn submit_saved(
    fixture: &Fixture,
    action: &str,
    form: &BTreeMap<String, String>,
) -> reqwest::Response {
    fixture
        .post(
            &format!("{FIRST}/{action}"),
            &form_fields(form),
            &fixture.portal.url,
        )
        .await
}

fn workspace_ack_key() -> String {
    let hashed = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, b"principal");
    let suffix = hashed.as_ref()[..12]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    acknowledgement_key(
        &TenantId::new("a").unwrap(),
        &ConsumerId::new(format!("portal-{suffix}")).unwrap(),
    )
}

fn newest_event(fixture: &Fixture) -> String {
    let stream = keys::saved("events", &TenantId::new("a").unwrap(), None).unwrap();
    let rows = redis::cmd("XREVRANGE")
        .arg(stream)
        .arg("+")
        .arg("-")
        .arg("COUNT")
        .arg(1)
        .query::<Vec<(String, Vec<Vec<u8>>)>>(&mut fixture.valkey.connection())
        .unwrap();
    rows.into_iter().next().unwrap().0
}

#[tokio::test]
#[ignore = "run the explicit W10 gate with private TLS, Valkey and Chromium"]
async fn w10_saved_acknowledgement_fences_and_replays() {
    let f = Fixture::with_saved(true, true).await;
    assert_eq!(f.login().await.status(), 303);
    select_tenant(&f, "a").await;
    assert!(saved_form(&f, "ack").await.is_empty());
    assert_eq!(
        submit_saved(&f, "pause", &saved_form(&f, "pause").await)
            .await
            .status(),
        303
    );
    let first_event = newest_event(&f);
    let ack_key = workspace_ack_key();
    let read_ack = || {
        redis::cmd("GET")
            .arg(&ack_key)
            .query::<Option<String>>(&mut f.valkey.connection())
            .unwrap()
    };
    let stale = saved_form(&f, "ack").await;
    assert_eq!(stale["expected_revision"], "2");
    assert!(!stale["cursor"].contains(&first_event));
    assert_eq!(
        f.post(
            &format!("{FIRST}/ack"),
            &form_fields(&stale),
            "https://foreign.invalid"
        )
        .await
        .status(),
        403
    );
    assert_eq!(read_ack(), None);
    assert_eq!(
        submit_saved(&f, "resume", &saved_form(&f, "resume").await)
            .await
            .status(),
        303
    );
    assert_eq!(submit_saved(&f, "ack", &stale).await.status(), 409);
    assert_eq!(read_ack(), None);

    let valid = saved_form(&f, "ack").await;
    assert_eq!(valid["expected_revision"], "3");
    let mut revoked = valid.clone();
    revoked.insert("idempotency_key".into(), "read-grant-removed".into());
    f.directory.0.lock().unwrap().memberships[0]
        .grants
        .remove("workflow.read");
    assert_eq!(submit_saved(&f, "ack", &revoked).await.status(), 404);
    assert_eq!(read_ack(), None);
    f.directory.0.lock().unwrap().memberships[0]
        .grants
        .insert("workflow.read".into());
    let mut forged = valid.clone();
    forged.insert("cursor".into(), format!("{}z", forged["cursor"]));
    for (target, form) in [
        (format!("{FIRST}/ack"), forged),
        (
            "/workflows/saved_search/nonexistent/ack".into(),
            valid.clone(),
        ),
        (format!("{FOREIGN}/ack"), valid.clone()),
    ] {
        let mut form = form;
        form.insert(
            "idempotency_key".into(),
            format!("negative-{target}-control"),
        );
        let response = f
            .client
            .post(format!("{}{target}", f.portal.url))
            .header("origin", &f.portal.url)
            .header("accept", "application/json")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(
                url::form_urlencoded::Serializer::new(String::new())
                    .extend_pairs(form.iter())
                    .finish(),
            )
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 404);
        assert_eq!(
            response.json::<serde_json::Value>().await.unwrap()["status"],
            404
        );
    }
    assert_eq!(read_ack(), None);
    select_tenant(&f, "b").await;
    let mut other_workspace = valid.clone();
    other_workspace.insert(
        "csrf".into(),
        csrf(&f.get(FOREIGN).await.text().await.unwrap()),
    );
    assert_eq!(
        f.post(
            &format!("{FOREIGN}/ack"),
            &form_fields(&other_workspace),
            &f.portal.url
        )
        .await
        .status(),
        403
    );
    assert_eq!(read_ack(), None);
    select_tenant(&f, "a").await;
    let valid = saved_form(&f, "ack").await;
    let (one, two) = tokio::join!(
        submit_saved(&f, "ack", &valid),
        submit_saved(&f, "ack", &valid)
    );
    assert!(
        [one.status(), two.status()]
            .iter()
            .any(|status| status.as_u16() == 303)
    );
    assert!(
        [one.status(), two.status()]
            .iter()
            .all(|status| matches!(status.as_u16(), 303 | 409))
    );
    assert_eq!(read_ack().as_deref(), Some(first_event.as_str()));
    assert_eq!(events(&f), 1);
    assert!(saved_form(&f, "ack").await.is_empty());
    assert_eq!(definition(&f).await.revision, 3);

    assert_eq!(
        submit_saved(&f, "pause", &saved_form(&f, "pause").await)
            .await
            .status(),
        303
    );
    let second_event = newest_event(&f);
    let second = saved_form(&f, "ack").await;
    f.workflows.fail.store(true, Ordering::SeqCst);
    let lost = submit_saved(&f, "ack", &second).await;
    assert_eq!(lost.status(), 503);
    assert_eq!(
        lost.json::<serde_json::Value>().await.unwrap()["title"],
        "Action outcome temporarily unavailable"
    );
    assert_eq!(read_ack().as_deref(), Some(second_event.as_str()));
    assert_eq!(submit_saved(&f, "ack", &second).await.status(), 409);
    let expires = || {
        redis::cmd("PEXPIRETIME")
            .arg(&ack_key)
            .query::<i64>(&mut f.valkey.connection())
            .unwrap()
    };
    let after_commit = expires();
    delete_private_keys(&f, "portal:native:v1:*:mutation:*");
    assert_eq!(submit_saved(&f, "ack", &second).await.status(), 303);
    assert_eq!(
        expires(),
        after_commit,
        "durable replay must not rewrite the workspace acknowledgement"
    );
    assert_eq!(events(&f), 2);
    assert_eq!(definition(&f).await.revision, 4);

    assert_eq!(
        submit_saved(&f, "resume", &saved_form(&f, "resume").await)
            .await
            .status(),
        303
    );
    assert_eq!(
        submit_saved(&f, "pause", &saved_form(&f, "pause").await)
            .await
            .status(),
        303
    );
    let last_event = newest_event(&f);
    let expiring = saved_form(&f, "ack").await;
    delete_private_keys(&f, "portal:native:v1:*:session:*");
    let denied = submit_saved(&f, "ack", &expiring).await;
    assert_eq!(denied.status(), 303);
    assert!(
        denied.headers()["location"]
            .to_str()
            .unwrap()
            .starts_with("/auth/login?")
    );
    assert_eq!(read_ack().as_deref(), Some(second_event.as_str()));
    index::browser_journey(&f, "inbox-ack", "inbox-ack").await;
    assert_eq!(read_ack().as_deref(), Some(last_event.as_str()));
    assert_eq!(events(&f), 3);
}

fn acknowledgement_receipts(fixture: &Fixture) -> Vec<String> {
    redis::cmd("KEYS")
        .arg("portal:saved-ack:v1:*")
        .query(&mut fixture.valkey.connection())
        .unwrap()
}

fn saved_key_state(fixture: &Fixture, key: &str) -> (Option<String>, i64) {
    redis::pipe()
        .cmd("GET")
        .arg(key)
        .cmd("PEXPIRETIME")
        .arg(key)
        .query(&mut fixture.valkey.connection())
        .unwrap()
}

#[tokio::test]
#[ignore = "run the explicit W10 gate with private TLS and Valkey"]
async fn w10_saved_acknowledgement_replays_during_definition_grace() {
    let f = Fixture::with_saved(true, true).await;
    assert_eq!(f.login().await.status(), 303);
    select_tenant(&f, "a").await;
    assert_eq!(
        submit_saved(&f, "pause", &saved_form(&f, "pause").await)
            .await
            .status(),
        303
    );
    let tenant = TenantId::new("a").unwrap();
    let store = SavedStore::new(Arc::new(f.valkey.store()), tenant.clone());
    let mut definition = definition(&f).await;
    let now = store.now().await.unwrap();
    // Accelerate the private definition's logical expiry. Keep its real
    // physical 300-second grace and observe the authoritative clock below.
    let expiry = now + 5.0;
    definition.expires_at = FiniteF64::new(expiry).unwrap();
    let definition_key = keys::saved("definition", &tenant, Some("a/search")).unwrap();
    redis::cmd("SET")
        .arg(&definition_key)
        .arg(ssx_json::to_vec(&definition.stored_payload().unwrap()).unwrap())
        .arg("PXAT")
        .arg(((expiry + 300.0) * 1000.0) as u64)
        .query::<()>(&mut f.valkey.connection())
        .unwrap();
    let first = saved_form(&f, "ack").await;
    let first_cursor = newest_event(&f);
    f.workflows.fail.store(true, Ordering::SeqCst);
    assert_eq!(submit_saved(&f, "ack", &first).await.status(), 503);
    let [receipt]: [String; 1] = acknowledgement_receipts(&f).try_into().unwrap();
    let ack_key = workspace_ack_key();
    let ack_snapshot = saved_key_state(&f, &ack_key);
    assert_eq!(ack_snapshot.0.as_deref(), Some(first_cursor.as_str()));
    let receipt_snapshot = saved_key_state(&f, &receipt);
    assert!(receipt_snapshot.0.is_some());
    assert!(receipt_snapshot.1 > (expiry * 1000.0) as i64);

    let next = Event::definition(
        &definition,
        EventType::DefinitionPaused,
        now,
        "event-grace-next",
    )
    .unwrap();
    let stream = keys::saved("events", &tenant, None).unwrap();
    redis::cmd("XADD")
        .arg(&stream)
        .arg("*")
        .arg("payload")
        .arg(next.bytes().unwrap())
        .query::<String>(&mut f.valkey.connection())
        .unwrap();
    let second = saved_form(&f, "ack").await;
    assert_ne!(second["cursor"], first["cursor"]);
    tokio::time::timeout(Duration::from_secs(8), async {
        while store.now().await.unwrap() < expiry {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert!(saved_key_state(&f, &definition_key).0.is_some());
    assert_eq!(f.get(FIRST).await.status(), 404);

    let snapshot_stream = || {
        redis::cmd("DUMP")
            .arg(&stream)
            .query::<Vec<u8>>(&mut f.valkey.connection())
            .unwrap()
    };
    let retained_stream = snapshot_stream();
    delete_private_keys(&f, "portal:native:v1:*:mutation:*");
    assert_eq!(submit_saved(&f, "ack", &second).await.status(), 404);
    delete_private_keys(&f, "portal:native:v1:*:mutation:*");
    let mut changed = second.clone();
    changed.insert("idempotency_key".into(), first["idempotency_key"].clone());
    let mismatch = submit_saved(&f, "ack", &changed).await;
    assert_eq!(mismatch.status(), 409);
    assert_eq!(
        mismatch.json::<serde_json::Value>().await.unwrap()["title"],
        "Action already submitted or changed"
    );
    delete_private_keys(&f, "portal:native:v1:*:mutation:*");

    f.directory.0.lock().unwrap().memberships[0]
        .grants
        .remove("workflow.read");
    assert_eq!(submit_saved(&f, "ack", &first).await.status(), 404);
    f.directory.0.lock().unwrap().memberships[0]
        .grants
        .insert("workflow.read".into());
    delete_private_keys(&f, "portal:native:v1:*:mutation:*");
    let replay = submit_saved(&f, "ack", &first).await;
    assert_eq!(replay.status(), 303);
    assert_eq!(replay.headers()["location"], "/workflows");
    assert_eq!(saved_key_state(&f, &ack_key), ack_snapshot);
    assert_eq!(saved_key_state(&f, &receipt), receipt_snapshot);
    assert_eq!(acknowledgement_receipts(&f), [receipt]);
    assert_eq!(snapshot_stream(), retained_stream);
}

#[tokio::test]
#[ignore = "run the explicit W10 gate with private TLS and Valkey"]
async fn w10_saved_acknowledgement_distinguishes_consumer_capacity() {
    let f = Fixture::with_saved(true, true).await;
    assert_eq!(f.login().await.status(), 303);
    select_tenant(&f, "a").await;
    assert_eq!(
        submit_saved(&f, "pause", &saved_form(&f, "pause").await)
            .await
            .status(),
        303
    );
    let tenant = TenantId::new("a").unwrap();
    let store = SavedStore::new(Arc::new(f.valkey.store()), tenant.clone());
    let event = Cursor::new(newest_event(&f)).unwrap();
    let occupants = (0..100)
        .map(|n| ConsumerId::new(format!("capacity-fixture-{n}")).unwrap())
        .collect::<Vec<_>>();
    for consumer in &occupants {
        let ack = store
            .acknowledge_event(consumer, &event, EventLimits::default())
            .await
            .unwrap();
        assert_eq!(ack.cursor, event);
    }
    let consumers = keys::saved("event-consumers", &tenant, None).unwrap();
    let mut conn = f.valkey.connection();
    assert_eq!(
        redis::cmd("ZCARD")
            .arg(&consumers)
            .query::<usize>(&mut conn)
            .unwrap(),
        occupants.len()
    );
    let form = saved_form(&f, "ack").await;
    let capacity = submit_saved(&f, "ack", &form).await;
    assert_eq!(capacity.status(), 409);
    let capacity_id = capacity.headers()["x-request-id"]
        .to_str()
        .unwrap()
        .to_owned();
    let problem = capacity.json::<serde_json::Value>().await.unwrap();
    assert_eq!(problem["title"], "Workspace inbox consumer limit reached");
    assert!(
        problem["detail"]
            .as_str()
            .unwrap()
            .contains("ask an administrator")
    );
    assert!(acknowledgement_receipts(&f).is_empty());
    let ack_key = workspace_ack_key();
    assert_eq!(saved_key_state(&f, &ack_key), (None, -2));

    assert_eq!(
        submit_saved(&f, "resume", &saved_form(&f, "resume").await)
            .await
            .status(),
        303
    );
    let mut stale = form;
    stale.insert("idempotency_key".into(), "stale-under-capacity".into());
    let stale = submit_saved(&f, "ack", &stale).await;
    assert_eq!(stale.status(), 409);
    let problem = stale.json::<serde_json::Value>().await.unwrap();
    assert_eq!(problem["title"], "Action already submitted or changed");
    assert!(problem.get("detail").is_none());
    assert_eq!(saved_key_state(&f, &ack_key), (None, -2));
    assert!(acknowledgement_receipts(&f).is_empty());

    let audit_keys: Vec<String> = redis::cmd("KEYS")
        .arg("portal:native:v1:*:audit:*")
        .query(&mut conn)
        .unwrap();
    let reasons = audit_keys
        .into_iter()
        .flat_map(|key| {
            let rows = redis::cmd("XRANGE")
                .arg(key)
                .arg("-")
                .arg("+")
                .query::<redis::streams::StreamRangeReply>(&mut conn)
                .unwrap();
            rows.ids.into_iter()
        })
        .filter_map(|row| {
            let raw = redis::from_redis_value::<String>(row.map.get("event")?.clone()).unwrap();
            let event = serde_json::from_str::<serde_json::Value>(&raw).unwrap();
            (event["request_id"] == capacity_id && event["action"] == "workflow.saved.ack")
                .then(|| event["reason"].as_str().unwrap().to_owned())
        })
        .collect::<Vec<_>>();
    assert_eq!(reasons, ["saved_event_consumer_capacity"]);

    // An expired consumer frees a slot through the shared native maintenance.
    redis::cmd("ZADD")
        .arg(&consumers)
        .arg(0)
        .arg(occupants[0].as_str())
        .query::<()>(&mut conn)
        .unwrap();
    redis::cmd("PEXPIREAT")
        .arg(acknowledgement_key(&tenant, &occupants[0]))
        .arg(1)
        .query::<()>(&mut conn)
        .unwrap();
    assert_eq!(
        submit_saved(&f, "ack", &saved_form(&f, "ack").await)
            .await
            .status(),
        303
    );
    assert_eq!(
        saved_key_state(&f, &ack_key).0.as_deref(),
        Some(event.as_str())
    );
    assert_eq!(acknowledgement_receipts(&f).len(), 1);
    assert_eq!(events(&f), 1);
}

#[tokio::test]
#[ignore = "run the explicit W10 gate with the locked Chromium harness"]
async fn w10_saved_keyboard_browser_journey() {
    let fixture = Fixture::with_saved(true, true).await;
    let playwright = std::env::var("SLOPSEARX_W10_PLAYWRIGHT_MODULE")
        .expect("W10 requires the absolute path to the lock-matched playwright-core index.mjs");
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/w10-browser.mjs");
    let mut command = tokio::process::Command::new("node");
    command
        .arg(script)
        .arg(&fixture.portal.url)
        .arg(&fixture.idp.issuer)
        .arg(playwright)
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(90), command.output())
        .await
        .unwrap()
        .unwrap();
    assert!(
        output.status.success(),
        "Chromium journey failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("W10 saved Chromium journey passed"));
    print!("{}", String::from_utf8_lossy(&output.stdout));
    assert_eq!(definition(&fixture).await.revision, 2);
    assert!(definition(&fixture).await.paused);
    assert_eq!(events(&fixture), 1);
}

#[test]
#[ignore = "run the explicit W10 gate for native workflow policy"]
fn w10_native_workflow_policy_preserves_operator_flag_and_limit_grammar() {
    let mut env = BTreeMap::from([
        ("MCP_GRANT_STAGED_SEARCH".into(), " YES ".into()),
        ("MCP_GRANT_SAVED_SEARCHES".into(), "TrUe".into()),
        ("MCP_GRANT_SAVED_SEARCH_EVENTS".into(), "on".into()),
        ("MCP_GRANT_RESEARCH".into(), "1".into()),
        ("MCP_GRANT_JOBS".into(), "1".into()),
        ("MCP_STAGED_MAX_DEADLINE_MS".into(), " 11 ".into()),
    ]);
    let grants = native_workflow_grants(&env);
    assert_eq!(
        grants,
        BTreeSet::from([
            "research".into(),
            "saved_searches".into(),
            "staged_search".into()
        ])
    );
    let limits = native_staged_limits(&env, grants.contains("staged_search")).unwrap();
    assert!(limits.granted);
    assert_eq!(limits.deadline_ms, 11);
    assert_eq!(limits.engine_calls, StagedLimits::default().engine_calls);
    env.insert("MCP_STAGED_MAX_ENGINE_CALLS".into(), "0".into());
    let error = native_staged_limits(&env, false).unwrap_err();
    assert_eq!(
        error.to_string(),
        "MCP_STAGED_MAX_ENGINE_CALLS must be a positive integer"
    );
}

#[tokio::test]
#[ignore = "run the explicit W10 gate with the native server binary"]
async fn w10_saved_installed_listener_requires_opt_in_and_direct_tls() {
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt, BufReader};

    let binary = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join(format!("ssx-server{}", std::env::consts::EXE_SUFFIX));
    let disabled = tokio::process::Command::new(&binary)
        .env_clear()
        .arg("--workflow-console")
        .output()
        .await
        .unwrap();
    assert!(!disabled.status.success());
    assert!(
        String::from_utf8_lossy(&disabled.stderr).contains("SLOPSEARX_WORKFLOW_PORTAL_ENABLED")
    );

    let valkey = PrivateValkey::start();
    let material = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
    let cert = valkey.dir.join("tls-cert.pem");
    let key = valkey.dir.join("tls-key.pem");
    let members = valkey.dir.join("members.json");
    std::fs::write(&cert, material.cert.pem()).unwrap();
    std::fs::write(&key, material.signing_key.serialize_pem()).unwrap();
    std::fs::write(&members, r#"{"principals":[{"principal_id":"p","issuer":"https://127.0.0.1:42424","subject":"sub","memberships":[{"tenant_id":"a","display_name":"A","grants":["workflow.read"]}]}]}"#).unwrap();
    let mut command = tokio::process::Command::new(binary);
    command
        .env_clear()
        .args(["--workflow-console", "--listen", "127.0.0.1:0"])
        .env("SLOPSEARX_WORKFLOW_PORTAL_ENABLED", "1")
        .env(
            "SLOPSEARX_WORKFLOW_PORTAL_ACTIONS",
            "workflow.saved.ack,workflow.research.cancel,workflow.research.retry,workflow.compose",
        )
        .env(
            "SLOPSEARX_PORTAL_EXTERNAL_ORIGIN",
            "https://127.0.0.1:42423",
        )
        .env("SLOPSEARX_PORTAL_OIDC_ISSUER", "https://127.0.0.1:42424")
        .env("SLOPSEARX_PORTAL_OIDC_CLIENT_ID", "offline-fixture")
        .env(
            "SLOPSEARX_PORTAL_OIDC_CLIENT_SECRET",
            "offline-fixture-secret",
        )
        .env("SLOPSEARX_PORTAL_SESSION_KEY", "s".repeat(32))
        .env("SLOPSEARX_PORTAL_MEMBERSHIPS_FILE", members)
        .env("SLOPSEARX_PORTAL_TLS_CERT_FILE", cert)
        .env("SLOPSEARX_PORTAL_TLS_KEY_FILE", key)
        .env(
            "MCP_STAGED_MAX_ENGINE_CALLS",
            "ignored-when-staged-search-is-off",
        )
        .env("VALKEY_URL", &valkey.url)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true);
    let mut child = command.spawn().unwrap();
    let mut startup = String::new();
    tokio::time::timeout(
        Duration::from_secs(10),
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut startup),
    )
    .await
    .unwrap()
    .unwrap();
    let ready: serde_json::Value = serde_json::from_str(&startup).unwrap();
    assert_eq!(ready["mode"], "workflow-console");
    let listen = ready["address"].as_str().unwrap();
    let client = reqwest::Client::builder()
        .add_root_certificate(reqwest::Certificate::from_der(material.cert.der()).unwrap())
        .timeout(Duration::from_secs(2))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let rejected = client
        .get(format!("https://{listen}/workflows"))
        .header("accept", "application/json")
        .send()
        .await
        .unwrap();
    assert_eq!(rejected.status(), 400);
    let protected = client
        .get(format!("https://{listen}/workflows"))
        .header("host", "127.0.0.1:42423")
        .header("accept", "application/json")
        .send()
        .await
        .unwrap();
    assert_eq!(protected.status(), 401);
    assert_eq!(
        protected.json::<serde_json::Value>().await.unwrap()["status"],
        401
    );
    assert!(
        client
            .get(format!("http://{listen}/workflows"))
            .send()
            .await
            .is_err()
    );
    child.kill().await.unwrap();
    assert!(child.try_wait().unwrap().is_some());
}
