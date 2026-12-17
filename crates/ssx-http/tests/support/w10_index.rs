use super::{FIRST, Fixture, csrf, reader_policy};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use scraper::{Html, Selector};
use ssx_application::{
    dependency_dossier as dossier,
    saved::{SavedLimits, SavedPolicy, compare_observations, observe, prepare_create},
    snapshot::SnapshotRepository,
    staged,
};
use ssx_domain::{
    AttemptId, EngineOutcome, FiniteF64, JobId, LeaseToken, QueryId, SavedSearchId, ScopeDecision,
    SearchResponse, SearchResult, SearchSnapshot, SnapshotId, StagedSearchId, TenantId,
    WallClockExpiry, WallClockTimestamp,
    research::{LeadId, ResearchCeilings, ResearchJob, ResearchQuery},
};
use ssx_infra::{
    saved_events::codec::{ConsumerId, Event, EventType},
    valkey::{
        TokenSource, keys,
        research::ResearchStore,
        saved::{SavedStore, events::acknowledgement_key},
        snapshot::ValkeySnapshots,
        staged::StagedStore,
    },
};
use ssx_json::json;
use std::{collections::BTreeMap, num::NonZeroU64, sync::Arc, time::Duration};

const RESEARCH_TITLE: &str = "Tied research <em>literal</em>";
const STAGED_TITLE: &str = "Tied staged search";
const SAVED_TITLE: &str = "Tied saved search";
const RESULT_TITLE: &str = "Capture <img src=x> & retained text";

pub(super) fn job(tenant: &TenantId, id: &str, title: &str, time: f64) -> ResearchJob {
    ResearchJob {
        job_id: id.into(),
        question: title.into(),
        tenant: tenant.as_str().into(),
        created_at: FiniteF64::new(time).unwrap(),
        deadline: FiniteF64::new(time + 120.0).unwrap(),
        queries: vec![ResearchQuery {
            query: "Fixture evidence".into(),
            intent: "web".into(),
            engines: vec!["wikipedia".into()],
            ..Default::default()
        }],
        ..Default::default()
    }
}

pub(super) async fn seed(fixture: &Fixture) {
    let store = Arc::new(fixture.valkey.store());
    let tenant = TenantId::new("a").unwrap();
    let saved = SavedStore::new(store.clone(), tenant.clone());
    let jobs = ResearchStore::new(store.clone(), tenant.clone());
    let now = saved.now().await.unwrap().floor();
    let tied = now - 1.0;
    let policy = reader_policy();
    for n in 0..17 {
        assert!(
            jobs.create(&job(
                &tenant,
                &format!("page-first-{n:02}"),
                "Newer research",
                now + 1.0
            ))
            .await
            .unwrap()
            .1
        );
    }
    let snapshot = SearchSnapshot::new(
        SnapshotId::new("w10-immutable-evidence").unwrap(),
        "Fixture evidence".into(),
        QueryId::new("w10-query").unwrap(),
        vec![SearchResult {
            title: RESULT_TITLE.into(),
            url: "javascript:fixtureEvidence()".into(),
            content: "Recorded excerpt".into(),
            engine: "wikipedia".into(),
            ..Default::default()
        }],
        ScopeDecision {
            selected_engines: vec!["wikipedia".into()],
            ..Default::default()
        },
        tenant.clone(),
        WallClockTimestamp::new(tied).unwrap(),
        Some(WallClockExpiry::new(now + 120.0).unwrap()),
    )
    .unwrap();
    ValkeySnapshots::new(store.clone())
        .create(&snapshot, NonZeroU64::new(120).unwrap())
        .await
        .unwrap();
    let mut tied_job = job(&tenant, "shared-tie", RESEARCH_TITLE, tied);
    tied_job.state = "succeeded".into();
    tied_job.queries[0].state = "done".into();
    tied_job.queries[0].cursor = Some(snapshot.id().to_string());
    tied_job.queries[0].query_id = Some(snapshot.query_id().to_string());
    tied_job.queries[0].result_count = 1;
    assert!(jobs.create(&tied_job).await.unwrap().1);
    let mut revoked = job(
        &tenant,
        "disabled-engine",
        "Hidden by current engine policy",
        now + 20.0,
    );
    revoked.queries[0].engines = vec!["disabled".into()];
    assert!(jobs.create(&revoked).await.unwrap().1);
    let mut missing_credential = job(
        &tenant,
        "missing-credential",
        "Hidden mixed credential scope",
        now + 21.0,
    );
    missing_credential.queries[0].engines.push("brave".into());
    assert!(jobs.create(&missing_credential).await.unwrap().1);
    let mut expired = job(&tenant, "expired", "Hidden after expiry", now - 100_000.0);
    expired.deadline = FiniteF64::new(now + 120.0).unwrap();
    assert!(jobs.create(&expired).await.unwrap().1);
    expire_job(fixture, &tenant, "expired");

    let private = "Browser test private idempotency";
    let mut dossier = dossier::plan(
        dossier::Identity::new("pypi", "fixture-package", Some("2.0.0"), None, None).unwrap(),
        &tenant,
        "fixture-dossier",
        WallClockTimestamp::new(now - 2.0).unwrap(),
        WallClockTimestamp::new(now + 120.0).unwrap(),
        Some(private),
        None,
        &dossier::Limits {
            queries: 20,
            results: 500,
            max_results: 5,
        },
    )
    .unwrap();
    dossier.queries[0].state = "done".into();
    assert!(jobs.create(&dossier).await.unwrap().1);
    let mut composition = job(
        &tenant,
        "forged-source",
        "Unverifiable provenance",
        now - 3.0,
    );
    composition
        .workflow
        .insert("composition".into(), json!({"source":{"artifact":{}}}));
    assert!(jobs.create(&composition).await.unwrap().1);
    let saved_policy = SavedPolicy {
        search: &policy,
        saved_granted: true,
        auth_configured: &BTreeMap::from([("wikipedia".into(), false)]),
        limits: &SavedLimits::default(),
    };
    let prepared = prepare_create(
        &saved_policy,
        "a",
        "shared-tie",
        &json!({"query":SAVED_TITLE, "engines":["wikipedia"], "interval_seconds":60, "start_immediately":true}),
        tied,
    )
    .unwrap();
    assert!(saved.create(&prepared).await.unwrap());
    let claim = saved
        .claim_fresh(&SavedSearchId::new("shared-tie").unwrap())
        .await
        .unwrap()
        .unwrap();
    let definition = claim.definition();
    let slot = definition.slot(now).unwrap();
    let observation = observe(
        definition,
        &SearchResponse {
            scope: ScopeDecision {
                selected_engines: definition.engines.clone(),
                ..Default::default()
            },
            engine_outcomes: vec![EngineOutcome {
                engine: "wikipedia".into(),
                status: "ok".into(),
                ..Default::default()
            }],
            results: vec![SearchResult {
                title: "Saved report <b>literal</b>".into(),
                url: "https://example.invalid/saved-result".into(),
                content: "Retained observation".into(),
                engine: "wikipedia".into(),
                ..Default::default()
            }],
            ..Default::default()
        },
        now,
    )
    .unwrap();
    let (mut report, baseline) = compare_observations(
        definition,
        observation,
        &slot.run_id,
        slot.scheduled_at.get(),
        now,
        now,
        slot.missed_slots,
    )
    .unwrap();
    report["slot"] = json!(slot.slot);
    assert!(
        saved
            .commit(
                &claim,
                &report,
                baseline.as_ref(),
                slot.following_due.get(),
                &definition.policy_fingerprint
            )
            .await
            .unwrap()
    );

    let limits = staged::Limits {
        granted: true,
        ..Default::default()
    };
    let plan = staged::Plan::build(
        &policy,
        &limits,
        &staged::Input {
            query: STAGED_TITLE.into(),
            objectives: json!({"deadline_ms":25000, "max_engine_calls":3}),
            initial_scope: json!({"engines":["wikipedia"]}),
            fallback_scope: None,
            allow_scope_expansion: false,
            filters: None,
        },
    )
    .unwrap();
    let staged = plan
        .record(&tenant, &StagedSearchId::new("shared-tie").unwrap(), tied)
        .unwrap();
    let tokens = plan.scopes.iter().collect::<Vec<_>>();
    StagedStore::new(&store)
        .admit(
            &policy,
            &staged,
            "private-staged-idem",
            &tokens,
            WallClockTimestamp::new(now).unwrap(),
        )
        .await
        .unwrap();
    // Recovered discovery indexes can hold more hints than new admissions retain.
    // Add missing/ignored hints to the private fixture only. Leave the real rows
    // behind the old per-family windows so the first page proves discovery.
    let tenant_index = keys::staged("index", &tenant, None).unwrap();
    let mut connection = fixture.valkey.connection();
    for (key, prefix, count) in [
        (keys::research_recent(&tenant), "missing-research", 205),
        (
            keys::saved("recent", &tenant, None).unwrap(),
            "missing-saved",
            205,
        ),
        (tenant_index, "idem:ignored-staged", 33),
    ] {
        let mut command = redis::cmd("ZADD");
        command.arg(key);
        for n in 0..count {
            command.arg(now + 60.0).arg(format!("{prefix}-{n}"));
        }
        assert_eq!(command.query::<usize>(&mut connection).unwrap(), count);
    }
}

pub(super) fn links(html: &str, selector: &str) -> Vec<String> {
    Html::parse_document(html)
        .select(&Selector::parse(selector).unwrap())
        .map(|node| node.value().attr("href").unwrap().to_owned())
        .collect()
}

pub(super) async fn choose(fixture: &Fixture, tenant: &str) {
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

#[tokio::test]
#[ignore = "run the explicit W10 or O05 gate with private Valkey and real TLS"]
async fn w10_saved_index_skips_policy_revoked_definitions() {
    use super::super::{actions, listener, run, tls};
    use super::fixture_workflows;
    use ssx_application::scope::CatalogSnapshot;
    use ssx_http::browser_identity::{BrowserRuntime, browser_router};

    let fixture = Fixture::new(false).await;
    let tenant = TenantId::new("a").unwrap();
    let backend = Arc::new(fixture.valkey.store());
    let store = SavedStore::new(backend.clone(), tenant.clone());
    let mut current = reader_policy();
    let wikipedia = current.catalog.get("wikipedia").unwrap().clone();
    let mut sensitive = wikipedia.clone();
    sensitive.name = "dehashed".into();
    current.catalog = CatalogSnapshot::new(vec![wikipedia, sensitive]).unwrap();
    let mut former = current.clone();
    former.policy.sensitive_allowed = true;
    let auth = BTreeMap::from([("wikipedia".into(), false), ("dehashed".into(), true)]);
    let limits = SavedLimits {
        definitions: 100,
        ..Default::default()
    };
    let admitted = SavedPolicy {
        search: &former,
        saved_granted: true,
        auth_configured: &auth,
        limits: &limits,
    };
    let now = store.now().await.unwrap().floor();
    let allowed = prepare_create(
        &admitted,
        tenant.as_str(),
        "a/search",
        &json!({"query":"Allowed definition", "engines":["wikipedia"], "interval_seconds":60}),
        now - 100.0,
    )
    .unwrap();
    assert!(store.create(&allowed).await.unwrap());
    let ids = (0..60)
        .map(|n| format!("revoked-{n:02}"))
        .collect::<Vec<_>>();
    for (n, id) in ids.iter().enumerate() {
        let definition = prepare_create(
            &admitted,
            tenant.as_str(),
            id,
            &json!({"query":id, "engines":["dehashed"], "interval_seconds":60}),
            now - 1.0 - n as f64,
        )
        .unwrap();
        assert!(store.create(&definition).await.unwrap());
    }
    let recent = keys::saved("recent", &tenant, None).unwrap();
    let raw = ids
        .iter()
        .map(|id| keys::saved("definition", &tenant, Some(id)).unwrap())
        .chain([keys::saved("definition", &tenant, Some("a/search")).unwrap()])
        .collect::<Vec<_>>();
    let retained = || {
        let mut connection = fixture.valkey.connection();
        let order: Vec<String> = redis::cmd("ZREVRANGE")
            .arg(&recent)
            .arg(0)
            .arg(-1)
            .query(&mut connection)
            .unwrap();
        let bytes: Vec<Vec<u8>> = redis::cmd("MGET").arg(&raw).query(&mut connection).unwrap();
        (order, bytes)
    };
    let before = retained();
    assert_eq!(&before.0[..60], ids.as_slice());
    assert_eq!(before.0[60..], ["a/search"]);
    assert_eq!(before.1.len(), 61);

    // Read the same retained records with the same engine catalog after the
    // sensitive grant is revoked. Use the real identity and a private TLS peer.
    let login = fixture.login().await;
    assert_eq!(login.status(), 303);
    let cookie = login
        .headers()
        .get_all("set-cookie")
        .iter()
        .map(|value| value.to_str().unwrap())
        .find(|value| value.starts_with("__Host-slopsearx_session="))
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    let socket = listener().await;
    let origin = format!("https://{}", socket.local_addr().unwrap());
    let (tls, root) = tls();
    let runtime = BrowserRuntime::new(
        fixture.authority.clone(),
        Arc::new(fixture_workflows(backend, current, auth)),
        &origin,
        actions(),
        Default::default(),
        false,
    )
    .unwrap();
    let peer = run(socket, tls, browser_router(runtime));
    let client = reqwest::Client::builder()
        .add_root_certificate(root)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let get = |path: &str| {
        client
            .get(format!("{}{path}", peer.url))
            .header("cookie", cookie)
    };
    let index = get("/workflows").send().await.unwrap();
    assert_eq!(index.status(), 200);
    let page = index.text().await.unwrap();
    assert_eq!(links(&page, "article h3 a"), [FIRST]);
    assert!(links(&page, "a[href^='/workflows?cursor=']").is_empty());
    assert_eq!(get(FIRST).send().await.unwrap().status(), 200);
    for id in [&ids[0], &ids[ids.len() - 1]] {
        let revoked = get(&format!("/workflows/saved_search/{id}"))
            .send()
            .await
            .unwrap();
        let missing = get("/workflows/saved_search/missing-saved")
            .send()
            .await
            .unwrap();
        assert_eq!(revoked.status(), 404);
        assert_eq!(missing.status(), 404);
        assert_eq!(
            revoked.bytes().await.unwrap(),
            missing.bytes().await.unwrap()
        );
    }
    assert_eq!(retained(), before);
}

#[tokio::test]
#[ignore = "run the explicit W10 gate with the locked Chromium harness"]
async fn w10_combined_index_cursor_evidence() {
    let fixture = Fixture::with_saved(true, true).await;
    seed(&fixture).await;
    assert_eq!(fixture.login().await.status(), 303);
    choose(&fixture, "a").await;
    let first = fixture
        .get("/workflows")
        .await
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    let rows = links(&first, "article h3 a");
    assert_eq!(rows.len(), 20);
    assert_eq!(
        &rows[18..],
        [
            "/workflows/staged_search/shared-tie",
            "/workflows/saved_search/shared-tie"
        ]
    );
    let next = links(&first, "a[href^='/workflows?cursor=']");
    assert_eq!(next.len(), 1);
    let next = &next[0];
    let older = fixture
        .get(next)
        .await
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(
        links(&older, "article h3 a"),
        [
            "/workflows/research/shared-tie",
            "/workflows/dependency_dossier/fixture-dossier"
        ]
    );
    assert!(links(&older, "a[href^='/workflows?cursor=']").is_empty());
    assert!(older.contains("Tied research &lt;em&gt;literal&lt;/em&gt;"));
    let unknown = fixture.get("/workflows/research/unknown").await;
    assert_eq!(unknown.status(), 404);
    let denial = unknown.text().await.unwrap();
    for path in [
        "/workflows/research/disabled-engine",
        "/workflows/research/missing-credential",
        "/workflows/research/expired",
        "/workflows/research/fixture-dossier",
        "/workflows/research/forged-source",
        "/workflows/saved_search/b-search",
        "/workflows?cursor=",
        &format!("{next}&cursor=duplicate"),
        &format!("{next}a"),
    ] {
        let response = fixture.get(path).await;
        assert_eq!(response.status(), 404, "{path}");
        assert_eq!(response.text().await.unwrap(), denial);
    }
    choose(&fixture, "b").await;
    for path in [
        next.as_str(),
        "/workflows/staged_search/shared-tie",
        "/workflows/research/shared-tie",
    ] {
        let response = fixture.get(path).await;
        assert_eq!(response.status(), 404);
        assert_eq!(response.text().await.unwrap(), denial);
    }
    let foreign_index = fixture.get("/workflows").await.text().await.unwrap();
    assert_eq!(
        links(&foreign_index, "article h3 a"),
        ["/workflows/saved_search/b-search"]
    );

    browser_journey(&fixture, "index", "combined").await;
}

pub(super) async fn browser_journey(fixture: &Fixture, mode: &str, receipt_name: &str) {
    let playwright = std::env::var("SLOPSEARX_W10_PLAYWRIGHT_MODULE").unwrap();
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/w10-browser.mjs");
    let output = tokio::time::timeout(
        Duration::from_secs(90),
        tokio::process::Command::new("node")
            .arg(script)
            .arg(&fixture.portal.url)
            .arg(&fixture.idp.issuer)
            .arg(playwright)
            .arg(mode)
            .kill_on_drop(true)
            .output(),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(
        output.status.success(),
        "Chromium combined index journey failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let receipt = String::from_utf8_lossy(&output.stdout);
    assert!(receipt.contains(&format!("W10 {receipt_name} Chromium journey passed")));
    print!("{receipt}");
}

fn expire_job(fixture: &Fixture, tenant: &TenantId, id: &str) {
    let key = keys::research("job", tenant, id).unwrap();
    assert_eq!(
        redis::cmd("PEXPIREAT")
            .arg(&key)
            .arg(1)
            .query::<u64>(&mut fixture.valkey.connection())
            .unwrap(),
        1
    );
}

pub(super) struct ResearchTokens;
impl TokenSource<JobId> for ResearchTokens {
    fn next_token(&mut self) -> LeaseToken<JobId> {
        LeaseToken::new("renewed-workflow-fixture").unwrap()
    }
}

#[tokio::test]
#[ignore = "run the explicit W10 gate with private TLS and Valkey fixtures"]
async fn w10_fractional_cursors_and_renewed_research_ttl() {
    const HIGH: f64 = 1_797_466_992.000_006_7;
    const LOW: f64 = 1_797_466_992.000_002_1;
    let f = Fixture::with_saved(true, true).await;
    let store = Arc::new(f.valkey.store());
    let tenant = TenantId::new("a").unwrap();
    let now = SavedStore::new(store.clone(), tenant.clone())
        .now()
        .await
        .unwrap();
    let jobs = ResearchStore::new(store.clone(), tenant.clone());
    // Keep the two page anchors independent of the fixture's wall-clock saved row.
    let saved_key = keys::saved("definition", &tenant, Some("a/search")).unwrap();
    assert_eq!(
        redis::cmd("DEL")
            .arg(saved_key)
            .query::<u64>(&mut f.valkey.connection())
            .unwrap(),
        1
    );
    let mut expected = Vec::new();
    for (family, at, count) in [("high", HIGH, 21), ("low", LOW, 20)] {
        for index in (0..count).rev() {
            let id = format!("{family}-{index:02}");
            assert!(jobs.create(&job(&tenant, &id, &id, at)).await.unwrap().1);
            expected.push(format!("/workflows/research/{id}"));
        }
    }
    let old = (now - 86_401.0).min(LOW - 86_401.0);
    let id = JobId::new("renewed-research").unwrap();
    let mut research = job(&tenant, id.as_str(), "Renewed research", old);
    research.deadline = FiniteF64::new(now + 120.0).unwrap();
    let dossier = dossier::plan(
        dossier::Identity::new("pypi", "renewed-package", None, None, None).unwrap(),
        &tenant,
        "renewed-dossier",
        WallClockTimestamp::new(old).unwrap(),
        WallClockTimestamp::new(now + 120.0).unwrap(),
        None,
        None,
        &dossier::Limits {
            queries: 20,
            results: 500,
            max_results: 5,
        },
    )
    .unwrap();
    for job in [&research, &dossier] {
        let id = JobId::new(&job.job_id).unwrap();
        let key = keys::research("job", &tenant, id.as_str()).unwrap();
        assert!(jobs.create(job).await.unwrap().1);
        assert_eq!(
            redis::cmd("PEXPIRE")
                .arg(&key)
                .arg(30_000)
                .query::<u64>(&mut f.valkey.connection())
                .unwrap(),
            1
        );
        assert!(
            jobs.claim(
                &id,
                "private-renewal-fixture",
                NonZeroU64::new(60).unwrap(),
                &mut ResearchTokens,
                WallClockTimestamp::new(now).unwrap(),
                || AttemptId::new("private-renewal-attempt").unwrap(),
            )
            .await
            .unwrap()
            .is_some()
        );
        let ttl = redis::cmd("PTTL")
            .arg(key)
            .query::<u64>(&mut f.valkey.connection())
            .unwrap();
        assert!(
            ttl > 86_000_000,
            "the owned CAS must renew the authoritative lifetime"
        );
    }
    expected.extend([
        "/workflows/research/renewed-research".into(),
        "/workflows/dependency_dossier/renewed-dossier".into(),
    ]);
    assert_eq!(f.login().await.status(), 303);
    choose(&f, "a").await;
    let mut next = "/workflows".to_owned();
    for (page_number, expected_page) in expected.chunks(20).enumerate() {
        let body = f
            .get(&next)
            .await
            .error_for_status()
            .unwrap()
            .text()
            .await
            .unwrap();
        assert_eq!(links(&body, "article h3 a"), expected_page);
        let continuation = links(&body, "a[href^='/workflows?cursor=']");
        if page_number < 2 {
            assert_eq!(continuation.len(), 1);
            next = continuation[0].clone();
        } else {
            assert!(continuation.is_empty());
        }
    }
    for kind in ["research", "dependency_dossier"] {
        let id = if kind == "research" {
            "renewed-research"
        } else {
            "renewed-dossier"
        };
        let path = format!("/workflows/{kind}/{id}");
        assert_eq!(f.get(&path).await.status(), 200);
        expire_job(&f, &tenant, id);
        assert_eq!(f.get(&path).await.status(), 404);
    }
    let body = f
        .get(&next)
        .await
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(links(&body, "article h3 a"), ["/workflows/research/low-00"]);
}

fn inbox_event_ids(html: &str) -> Vec<String> {
    Html::parse_document(html)
        .select(&Selector::parse("section[aria-labelledby=workspace-inbox] li pre").unwrap())
        .map(|node| {
            let value: ssx_json::Value =
                ssx_json::from_str(&node.text().collect::<String>()).unwrap();
            value["event_id"].as_str().unwrap().into()
        })
        .collect()
}

#[tokio::test]
#[ignore = "run the explicit W10 gate with private TLS, Valkey and Chromium"]
async fn w10_event_inbox_continuation_is_readonly() {
    let f = Fixture::with_saved(true, true).await;
    let tenant = TenantId::new("a").unwrap();
    let stream = keys::saved("events", &tenant, None).unwrap();
    let store = Arc::new(f.valkey.store());
    let now = SavedStore::new(store, tenant.clone()).now().await.unwrap();
    let start_ms = ((now - 60.0) * 1000.0) as u64;
    let old_ms = ((now - 604_900.0) * 1000.0) as u64;
    let definition = super::definition(&f).await;
    let mut connection = f.valkey.connection();
    for i in 0..=43 {
        let expired = i == 0;
        let row = Event::definition(
            &definition,
            EventType::DefinitionPaused,
            if expired { now - 604_900.0 } else { now - 60.0 },
            &format!("event-{i:03}"),
        )
        .unwrap();
        let cursor = format!("{}-{}", if expired { old_ms } else { start_ms }, i);
        assert_eq!(
            redis::cmd("XADD")
                .arg(&stream)
                .arg(&cursor)
                .arg("payload")
                .arg(row.bytes().unwrap())
                .query::<String>(&mut connection)
                .unwrap(),
            cursor
        );
    }
    let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, b"principal");
    let consumer = format!(
        "portal-{}",
        digest.as_ref()[..12]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    );
    let ack = acknowledgement_key(&tenant, &ConsumerId::new(consumer).unwrap());
    // Preserve a valid pre-existing cursor from the interoperable native key.
    let acknowledged = format!("{start_ms}-1");
    redis::cmd("SET")
        .arg(&ack)
        .arg(&acknowledged)
        .query::<()>(&mut connection)
        .unwrap();
    let before: Vec<u8> = redis::cmd("DUMP")
        .arg(&stream)
        .query(&mut connection)
        .unwrap();
    assert_eq!(f.login().await.status(), 303);
    choose(&f, "a").await;
    let mut path = FIRST.to_owned();
    let mut first_continuation = None;
    let expected = (2..=43)
        .map(|n| format!("event-{n:03}"))
        .collect::<Vec<_>>();
    for (number, expected_page) in expected.chunks(20).enumerate() {
        let body = f
            .get(&path)
            .await
            .error_for_status()
            .unwrap()
            .text()
            .await
            .unwrap();
        assert_eq!(inbox_event_ids(&body), expected_page);
        let next = links(&body, "section[aria-labelledby=workspace-inbox] a");
        if number == 2 {
            assert!(next.is_empty());
            break;
        }
        assert_eq!(next.len(), 1);
        path = next[0].clone();
        let token = path.split("event_cursor=").nth(1).unwrap();
        let payload = token.split_once('.').unwrap().0;
        let last_visible = 21 + number * 20;
        assert_eq!(
            URL_SAFE_NO_PAD.decode(payload).unwrap(),
            format!("{start_ms}-{last_visible}").as_bytes()
        );
        if number == 0 {
            first_continuation = Some(path.clone());
        }
    }
    let first = first_continuation.unwrap();
    let token = first.split("event_cursor=").nth(1).unwrap();
    let denied = f.get("/workflows/saved_search/missing").await;
    assert_eq!(denied.status(), 404);
    let denied = denied.text().await.unwrap();
    for target in [
        format!("{first}a"),
        format!("{first}&event_cursor=duplicate"),
        format!("/workflows?cursor={token}"),
    ] {
        let reply = f.get(&target).await;
        assert_eq!(reply.status(), 404);
        assert_eq!(reply.text().await.unwrap(), denied);
    }
    choose(&f, "b").await;
    let foreign = f
        .get(&format!(
            "/workflows/saved_search/b-search?event_cursor={token}"
        ))
        .await;
    assert_eq!(foreign.status(), 404);
    assert_eq!(foreign.text().await.unwrap(), denied);
    {
        f.directory.0.lock().unwrap().principal_id = "second-principal".into();
    }
    assert_eq!(f.login().await.status(), 303);
    choose(&f, "a").await;
    let foreign = f.get(&first).await;
    assert_eq!(foreign.status(), 404);
    assert_eq!(foreign.text().await.unwrap(), denied);
    let unacknowledged = f
        .get(FIRST)
        .await
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(
        inbox_event_ids(&unacknowledged),
        (1..=20)
            .map(|n| format!("event-{n:03}"))
            .collect::<Vec<_>>()
    );
    {
        f.directory.0.lock().unwrap().principal_id = "principal".into();
    }
    browser_journey(&f, "inbox", "inbox").await;
    let after: Vec<u8> = redis::cmd("DUMP")
        .arg(&stream)
        .query(&mut connection)
        .unwrap();
    assert_eq!(
        after, before,
        "GET must leave both fresh and expired physical stream entries intact"
    );
    assert_eq!(
        redis::cmd("GET")
            .arg(&ack)
            .query::<String>(&mut connection)
            .unwrap(),
        acknowledged
    );
}

pub(super) fn attempt_snapshot(
    tenant: &TenantId,
    id: &str,
    query_id: &str,
    now: WallClockTimestamp,
    engine: &str,
    title: &str,
) -> SearchSnapshot {
    SearchSnapshot::new(
        SnapshotId::new(id).unwrap(),
        "Fixture evidence".into(),
        QueryId::new(query_id).unwrap(),
        vec![SearchResult {
            title: title.into(),
            url: "https://example.invalid/research-attempt".into(),
            engine: engine.into(),
            ..Default::default()
        }],
        ScopeDecision {
            selected_engines: vec![engine.into()],
            ..Default::default()
        },
        tenant.clone(),
        now,
        Some(WallClockExpiry::new(now.seconds() + 180.0).unwrap()),
    )
    .unwrap()
}

async fn read_attempt_evidence(
    f: &Fixture,
    id: &JobId,
) -> (ssx_json::Value, ssx_json::Value, String) {
    let html = f
        .get(&format!("/workflows/research/{id}"))
        .await
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    let dom = Html::parse_document(&html);
    let headings = dom
        .select(&Selector::parse("h3").unwrap())
        .map(|heading| heading.text().collect::<String>())
        .collect::<Vec<_>>();
    assert_eq!(
        headings,
        [
            "Research progress",
            "Subquestion evidence",
            "Captured snapshots"
        ]
    );
    let sections = dom
        .select(&Selector::parse("h3 + pre").unwrap())
        .skip(1)
        .map(|section| ssx_json::from_str(&section.text().collect::<String>()).unwrap())
        .collect::<Vec<ssx_json::Value>>();
    assert_eq!(sections.len(), 2);
    (sections[0][0].clone(), sections[1].clone(), html)
}

#[tokio::test]
#[ignore = "run the explicit W10 gate with private TLS and Valkey fixtures"]
async fn w10_research_retry_keeps_authorized_attempt_snapshots() {
    let fixture = Fixture::with_saved(true, true).await;
    let backend = Arc::new(fixture.valkey.store());
    let tenant = TenantId::new("a").unwrap();
    let now = WallClockTimestamp::new(
        SavedStore::new(backend.clone(), tenant.clone())
            .now()
            .await
            .unwrap(),
    )
    .unwrap();
    let store = ResearchStore::new(backend.clone(), tenant.clone());
    let snapshots = ValkeySnapshots::new(backend.clone());
    let id = JobId::new("retained-retry").unwrap();
    let first = AttemptId::new("attempt-before-retry").unwrap();
    let second = AttemptId::new("attempt-after-retry").unwrap();
    let previous = attempt_snapshot(
        &tenant,
        "retry-prior-snapshot",
        "retry-prior-query",
        now,
        "wikipedia",
        "First evidence <b>literal</b>",
    );
    let latest = attempt_snapshot(
        &tenant,
        "retry-latest-snapshot",
        "retry-latest-query",
        now,
        "wikipedia",
        "New evidence after retry",
    );
    let ttl = NonZeroU64::new(180).unwrap();
    snapshots.create(&previous, ttl).await.unwrap();
    snapshots.create(&latest, ttl).await.unwrap();
    let mut retained = job(&tenant, id.as_str(), "Retained retry", now.seconds());
    retained
        .initialize_budget(ResearchCeilings {
            queries: 3,
            engines_per_query: 1,
            results: 8,
        })
        .unwrap();
    assert!(store.create(&retained).await.unwrap().1);
    let claim = store
        .claim(
            &id,
            "private-retry-fixture",
            NonZeroU64::new(60).unwrap(),
            &mut ResearchTokens,
            now,
            || AttemptId::new("retry-recovery-fixture").unwrap(),
        )
        .await
        .unwrap()
        .unwrap();
    let token = &claim.token;
    store
        .mutate(&id, token, |job| {
            assert!(job.reserve_attempt(0, first.clone(), now)?);
            Ok(())
        })
        .await
        .unwrap();
    store
        .mutate(&id, token, |job| {
            let query = &mut job.queries[0];
            query.state = "failed".into();
            query.cursor = Some(previous.id().to_string());
            query.query_id = Some(previous.query_id().to_string());
            query.result_count = 1;
            job.finish_attempt(
                0,
                &first,
                Some(&[LeadId::new(format!("lead-v1-{}", "a".repeat(64)))?]),
                now,
            )
        })
        .await
        .unwrap();
    store
        .mutate(&id, token, |job| {
            job.reset_retryable_queries();
            Ok(())
        })
        .await
        .unwrap();
    store
        .mutate(&id, token, |job| {
            assert!(job.reserve_attempt(0, second.clone(), now)?);
            assert!(job.queries[0].cursor.is_none());
            Ok(())
        })
        .await
        .unwrap();

    assert_eq!(fixture.login().await.status(), 303);
    choose(&fixture, "a").await;
    let (query, pages, html) = read_attempt_evidence(&fixture, &id).await;
    assert_eq!(query["state"], "running");
    assert_eq!(query["evidence"]["status"], "not_available");
    assert_eq!(query["attempts"][0]["attempt"], 2);
    assert_eq!(query["attempts"][0]["state"], "running");
    assert_eq!(query["attempts"][1]["attempt"], 1);
    assert_eq!(
        query["attempts"][1]["evidence"]["snapshot"],
        pages[0]["snapshot"]
    );
    assert_eq!(pages.as_array().unwrap().len(), 1);
    assert!(html.contains("First evidence &lt;b&gt;literal&lt;/b&gt;"));

    store
        .mutate(&id, token, |job| {
            let query = &mut job.queries[0];
            query.state = "done".into();
            query.cursor = Some(latest.id().to_string());
            query.query_id = Some(latest.query_id().to_string());
            query.result_count = 1;
            job.finish_attempt(
                0,
                &second,
                Some(&[LeadId::new(format!("lead-v1-{}", "b".repeat(64)))?]),
                now,
            )?;
            job.state = "succeeded".into();
            Ok(())
        })
        .await
        .unwrap();
    let (query, pages, html) = read_attempt_evidence(&fixture, &id).await;
    assert_eq!(
        query["evidence"]["snapshot"],
        query["attempts"][0]["evidence"]["snapshot"]
    );
    assert_ne!(
        query["evidence"]["snapshot"],
        query["attempts"][1]["evidence"]["snapshot"]
    );
    assert_eq!(pages.as_array().unwrap().len(), 2);
    assert_eq!(
        html.matches("First evidence &lt;b&gt;literal&lt;/b&gt;")
            .count(),
        1
    );
    assert_eq!(html.matches("New evidence after retry").count(), 1);

    // Model a bad legacy attempt reference only in the disposable store. The
    // replacement keeps the old query identity but uses an unplanned engine.
    let old_key = keys::snapshot(&tenant, previous.id().as_str());
    assert_eq!(
        redis::cmd("PEXPIREAT")
            .arg(old_key)
            .arg(1)
            .query::<u64>(&mut fixture.valkey.connection())
            .unwrap(),
        1
    );
    let unpermitted = attempt_snapshot(
        &tenant,
        previous.id().as_str(),
        previous.query_id().as_str(),
        now,
        "nvd",
        "Unpermitted prior result",
    );
    snapshots.create(&unpermitted, ttl).await.unwrap();
    let (query, pages, html) = read_attempt_evidence(&fixture, &id).await;
    assert_eq!(query["attempts"][1]["evidence"]["status"], "not_available");
    assert_eq!(pages.as_array().unwrap().len(), 1);
    assert!(html.contains("New evidence after retry"));
    assert!(!html.contains("Unpermitted prior result"));
}
