//! Private-Valkey fixture for the dossier read wire contract.
use crate::support;
use ssx_application::{
    composition::{self, SourceResolver},
    dependency_dossier::{Identity, Limits, plan},
    policy::{PolicyService, SearchPolicy},
    receipts::service::Clock,
    snapshot::SnapshotRepository,
};
use ssx_domain::{
    EngineStatus, JobId, QueryId, ScopeDecision, SearchResult, SearchSnapshot, SnapshotId,
    TenantId, WallClockExpiry, WallClockTimestamp,
};
use ssx_infra::{
    dependency_dossier::{DossierService, RandomJobIds, saved_reports::NativeSavedReports},
    search::SystemSearchClock,
    valkey::{
        research::{JobRead, ResearchStore},
        retrieval::lineage::{self, NativeRecords},
        snapshot::ValkeySnapshots,
    },
};
use ssx_mcp::{
    dossier_read::DossierRead,
    evidence::{EvidenceClock, EvidenceEntities},
    research_planning::PlanningRegistry,
};
use std::{
    num::NonZeroU64,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

struct CurrentPolicy(PolicyService);

impl composition::Authority for CurrentPolicy {
    fn current(&self) -> composition::AuthoritySnapshot {
        composition::AuthoritySnapshot {
            tenant: Some(support::tenant()),
            policy: self.0.clone(),
            staged_limits: Default::default(),
            saved_max_reports: 0,
        }
    }
}

impl lineage::Authority for CurrentPolicy {
    fn current(&self) -> lineage::AuthoritySnapshot {
        lineage::AuthoritySnapshot {
            search: self.0.clone(),
            limits: Default::default(),
            auth_configured: Default::default(),
        }
    }
}

pub async fn setup(
    url: &str,
    admission: bool,
) -> ssx_mcp::Result<(PlanningRegistry, support::fixture::Fixture)> {
    let fixture = support::fixture::Fixture::with_policy(
        url,
        SearchPolicy {
            grants: ["dependency_dossier", "research", "security"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            ..Default::default()
        },
        ["pypi", "nvd"]
            .into_iter()
            .map(|name| support::fixture::FakeEngine {
                name: name.into(),
                calls: Default::default(),
                dispatch_receipt: None,
                count: usize::from(admission),
                status: EngineStatus::Ok,
                delay: Duration::ZERO,
                results: None,
            })
            .collect(),
        &[],
    )
    .await;
    let tenant = support::tenant();
    let authority = Arc::new(CurrentPolicy(fixture.policy.clone()));
    let clock = Arc::new(EvidenceClock {
        clock: Arc::new(SystemSearchClock),
    });
    let sources = Arc::new(SourceResolver {
        snapshots: fixture.surface.state().snapshots.clone(),
        records: Arc::new(NativeRecords {
            backend: fixture.store.clone(),
            authority: authority.clone(),
        }),
        saved_reports: Arc::new(NativeSavedReports {
            backend: fixture.store.clone(),
            authority: authority.clone(),
            principal: authority.clone(),
        }),
        entities: Arc::new(EvidenceEntities),
        authority,
        clock: clock.clone(),
    });
    let jobs = ResearchStore::new(fixture.store.clone(), tenant.clone());
    let limits = Limits {
        queries: 6,
        results: 20,
        max_results: 2,
    };
    let now = clock.now();
    let deadline = WallClockTimestamp::new(now.seconds() + 300.0)?;
    for (owner, id) in [
        Some((TenantId::new("other-tenant")?, "w09-foreign-dossier")),
        (!admission).then(|| (tenant.clone(), "w09-owned-dossier")),
    ]
    .into_iter()
    .flatten()
    {
        let identity = Identity::new("pypi", "requests", Some("2.0"), None, None)
            .map_err(|error| error.message)?;
        let job = plan(identity, &owner, id, now, deadline, None, None, &limits)
            .map_err(|error| error.message)?;
        jobs.for_tenant(owner)
            .create(&job)
            .await
            .map_err(|error| format!("private dossier fixture could not be stored: {error:?}"))?;
    }
    let service = DossierService {
        jobs: Arc::new(jobs),
        sources,
        clock,
        ids: Arc::new(RandomJobIds),
        limits,
    };
    let registry = PlanningRegistry::new(support::planning(&fixture), fixture.surface.clone());
    let registry = if admission {
        let snapshot = SearchSnapshot::new(
            SnapshotId::new("w09-dossier-source")?,
            "retained package seed".into(),
            QueryId::new("w09-dossier-source-query")?,
            vec![SearchResult {
                url: "https://pypi.org/project/requests".into(),
                engine: "pypi".into(),
                ..Default::default()
            }],
            ScopeDecision {
                selected_engines: vec!["pypi".into()],
                ..Default::default()
            },
            tenant.clone(),
            now,
            Some(WallClockExpiry::new(now.seconds() + 300.0)?),
        )?;
        ValkeySnapshots::new(fixture.store.clone())
            .create(&snapshot, NonZeroU64::new(360).unwrap())
            .await
            .map_err(|error| format!("private dossier source could not be stored: {error:?}"))?;
        let registry = registry.with_dossier_admission(service, Some(tenant));
        let denied = registry
            .execute(
                "slopsearx_start_research",
                ssx_json::json!({"question":"foreign admission must fail"}),
                TenantId::new("other-tenant")?,
            )
            .await
            .map_err(|error| error.message.to_string())?;
        assert_eq!(
            denied["error"]["code"].as_str(),
            Some("source_policy_denied")
        );
        registry
    } else {
        registry.with_dossier_read(DossierRead::new(service, Some(tenant)))
    };
    Ok((registry, fixture))
}

pub async fn verify_dispatch(
    fixture: &support::fixture::Fixture,
    admission: bool,
) -> ssx_mcp::Result<()> {
    let expected_calls = usize::from(admission);
    for engine in fixture.engines.values() {
        assert_eq!(
            engine.calls.load(Ordering::Relaxed),
            expected_calls,
            "{}",
            engine.name
        );
    }
    let store = ResearchStore::new(fixture.store.clone(), TenantId::new("other-tenant")?);
    let JobRead::Found(foreign) = store.load(&JobId::new("w09-foreign-dossier")?).await else {
        return Err("foreign fixture dossier missing".into());
    };
    assert_eq!(foreign.state, "queued");
    assert!(foreign.owner_id.is_none());
    Ok(())
}
