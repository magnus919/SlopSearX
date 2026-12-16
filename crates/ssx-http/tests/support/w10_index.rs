use super::{Fixture, csrf, reader_policy};
use scraper::{Html, Selector};
use ssx_application::{
    dependency_dossier as dossier,
    saved::{SavedLimits, SavedPolicy, compare_observations, observe, prepare_create},
    snapshot::SnapshotRepository,
    staged,
};
use ssx_domain::{
    EngineOutcome, FiniteF64, QueryId, SavedSearchId, ScopeDecision, SearchResponse, SearchResult,
    SearchSnapshot, SnapshotId, StagedSearchId, TenantId, WallClockExpiry, WallClockTimestamp,
    research::{ResearchJob, ResearchQuery},
};
use ssx_infra::valkey::{
    keys, research::ResearchStore, saved::SavedStore, snapshot::ValkeySnapshots,
    staged::StagedStore,
};
use ssx_json::json;
use std::{collections::BTreeMap, num::NonZeroU64, sync::Arc, time::Duration};

const RESEARCH_TITLE: &str = "Tied research <em>literal</em>";
const STAGED_TITLE: &str = "Tied staged search";
const SAVED_TITLE: &str = "Tied saved search";
const RESULT_TITLE: &str = "Capture <img src=x> & retained text";

fn job(tenant: &TenantId, id: &str, title: &str, time: f64) -> ResearchJob {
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

async fn seed(fixture: &Fixture) {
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

fn links(html: &str, selector: &str) -> Vec<String> {
    Html::parse_document(html)
        .select(&Selector::parse(selector).unwrap())
        .map(|node| node.value().attr("href").unwrap().to_owned())
        .collect()
}

async fn choose(fixture: &Fixture, tenant: &str) {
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

    let playwright = std::env::var("SLOPSEARX_W10_PLAYWRIGHT_MODULE").unwrap();
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/w10-browser.mjs");
    let output = tokio::time::timeout(
        Duration::from_secs(90),
        tokio::process::Command::new("node")
            .arg(script)
            .arg(&fixture.portal.url)
            .arg(&fixture.idp.issuer)
            .arg(playwright)
            .arg("index")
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
    assert!(receipt.contains("W10 combined Chromium journey passed"));
    print!("{receipt}");
}
