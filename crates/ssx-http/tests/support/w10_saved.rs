//! W10 first-slice protocol and browser receipts using the T09 TLS/IdP fixture.
#[path = "w10_index.rs"]
mod index;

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
    SavedSearchId, TenantId,
    browser_identity::{BrowserContext, BrowserError},
};
use ssx_infra::{
    browser_identity::BrowserWorkflows,
    saved_events::{EventPublisher, StaticEventAuthority, observations::NoopEventObserver},
    valkey::{
        browser_identity::BrowserStore,
        keys,
        saved::SavedStore,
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
    let publisher = EventPublisher {
        authority: Arc::new(StaticEventAuthority {
            search: policy.clone(),
            saved_granted: true,
            events_granted: true,
        }),
        limits: Default::default(),
        observer: Arc::new(NoopEventObserver),
    };
    SavedFixtureWorkflows {
        inner: BrowserWorkflows::new(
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
        ),
        lose_reply,
    }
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
    let doc = Html::parse_document(html);
    doc.select(&Selector::parse("form[action^='/workflows/'] input[type=hidden]").unwrap())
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
                elapsed < Duration::from_secs(2),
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
