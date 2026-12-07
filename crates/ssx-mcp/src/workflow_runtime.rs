//! Shared native workflow assembly from trusted process configuration.

use crate::{
    Result,
    evidence::{
        EvidenceClock, EvidenceEntities,
        authority::{
            EvidenceAuthority, EvidenceAuthoritySnapshot, EvidenceOwner, RecordAuthorityAdapter,
        },
        factory::EvidenceFactory,
    },
    research_planning::PlanningRegistry,
    saved_events::SavedEventRegistry,
    search_surface::{RuntimeDiagnostics, RuntimeDiagnosticsState, RuntimeDiscovery, SearchState},
    staged_tools::StagedTools,
};
use ssx_application::{
    NoopSink,
    cache::CacheTtls,
    composition::{self, SourceResolver},
    dependency_dossier::Limits as DossierLimits,
    policy::{PolicyService, SearchPolicy},
    scope::{CatalogSnapshot, ScopeResolver},
    snapshot::{SnapshotService, SnapshotTtl},
    staged::Limits as StagedLimits,
};
use ssx_config::{Config, load_config_with};
use ssx_domain::{TenantId, research::ResearchCeilings};
use ssx_infra::{
    dependency_dossier::{DossierService, RandomJobIds, saved_reports::NativeSavedReports},
    research_planning::AdaptiveResearch,
    research_runner::RunnerConfig,
    saved_events::{
        EventPrincipal, EventPublisher, EventService, StaticEventAuthority,
        observations::NoopEventObserver,
    },
    saved_runner::StaticSavedAuthority,
    search::{AdvisoryCatalog, SearchService, SearchSettings, SystemSearchClock},
    staged_runner::{NoEvents, StagedRunner, StaticStagedAuthority},
    staged_service::{SavedReportSources, Service as StagedService},
    valkey::{
        Valkey,
        research::ResearchStore,
        retrieval::lineage::NativeRecords,
        saved::{SavedStore, events::EventLimits},
        search_runtime::{CONFIGURED_SEARCH_ENGINES, SearchRuntime, assemble_search},
        snapshot::{RandomSnapshotIds, SystemSnapshotClock, ValkeySnapshots},
    },
};
use ssx_registry::Registry;
use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroU64,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

const MAX_RESULTS: u64 = 100;

struct WorkflowInputs {
    connected: Arc<AtomicBool>,
    clock: Arc<SystemSearchClock>,
    metrics: Arc<NoopSink>,
    staged_limits: StagedLimits,
}

pub async fn assemble(
    store: Arc<Valkey>,
    tenants: BTreeSet<TenantId>,
    connected: Arc<AtomicBool>,
    env: &BTreeMap<String, String>,
) -> Result<(PlanningRegistry, SearchRuntime, EvidenceOwner)> {
    let staged_limits = staged_limits(env)?;
    let config = load_config_with(env.get("SLOPSEARX_CONFIG").map(Path::new), env)?;
    let engine_names = selected_engines(env)?;
    let search_config = SearchSettings::from_environment(env, &config.ranking.strategy)
        .map_err(|_| "invalid MCP search configuration")?;
    let mut policy = SearchPolicy::default();
    for (variable, grant) in [
        ("MCP_GRANT_RESEARCH", "research"),
        ("MCP_GRANT_SECURITY", "security"),
        ("MCP_GRANT_DEPENDENCY_DOSSIER", "dependency_dossier"),
        ("MCP_GRANT_SAVED_SEARCHES", "saved_searches"),
        ("MCP_GRANT_SAVED_SEARCH_EVENTS", "saved_search_events"),
        ("MCP_GRANT_RETRIEVAL_RECEIPTS", "retrieval_receipts"),
        ("MCP_GRANT_STAGED_SEARCH", "staged_search"),
    ] {
        if enabled(env, variable) {
            policy.grants.insert(grant.into());
        }
    }
    let runtime = assemble_search(
        store.clone(),
        config,
        &engine_names,
        search_config,
        policy,
        ScopeResolver::default(),
        CacheTtls::default(),
    )
    .await?;
    let ports = WorkflowInputs {
        connected,
        clock: runtime.clock.clone(),
        metrics: runtime.metrics.clone(),
        staged_limits,
    };
    let assembled = workflows(
        store,
        tenants,
        runtime.registry.clone(),
        runtime.config.clone(),
        runtime.policy.clone(),
        runtime.search.clone(),
        ports,
    );
    let (registry, evidence_owner) = match assembled {
        Ok(assembled) => assembled,
        Err(error) => {
            let _ = runtime.shutdown().await;
            return Err(error);
        }
    };
    if evidence_owner.establish_readiness().await.is_err() {
        let _ = runtime.shutdown().await;
        return Err("Valkey is unavailable".into());
    }
    Ok((registry, runtime, evidence_owner))
}

/// Parse the provisioned tenant set used by native workflow runtime roots.
pub fn parse_tenants(env: &BTreeMap<String, String>) -> Result<BTreeSet<TenantId>> {
    let value = env
        .get("MCP_NATIVE_TENANTS")
        .map(String::as_str)
        .filter(|value| !value.is_empty())
        .ok_or("MCP_NATIVE_TENANTS is required")?;
    let mut tenants = BTreeSet::new();
    for name in value.split(',').map(str::trim) {
        if !tenants.insert(TenantId::new(name)?) {
            return Err("duplicate MCP_NATIVE_TENANTS entry".into());
        }
    }
    if tenants.len() > 128 {
        return Err("MCP_NATIVE_TENANTS exceeds 128 entries".into());
    }
    Ok(tenants)
}

fn enabled(env: &BTreeMap<String, String>, variable: &str) -> bool {
    env.get(variable).is_some_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "true" | "1" | "yes"
        )
    })
}

fn staged_limits(env: &BTreeMap<String, String>) -> Result<StagedLimits> {
    let defaults = StagedLimits::default();
    let bound = |name, default| -> Result<u64> {
        match env.get(name) {
            None => Ok(default),
            Some(value) => value
                .trim()
                .parse::<NonZeroU64>()
                .map(NonZeroU64::get)
                .map_err(|_| format!("{name} must be a positive integer").into()),
        }
    };
    Ok(StagedLimits {
        granted: enabled(env, "MCP_GRANT_STAGED_SEARCH"),
        deadline_ms: bound("MCP_STAGED_MAX_DEADLINE_MS", defaults.deadline_ms)?,
        engine_calls: bound("MCP_STAGED_MAX_ENGINE_CALLS", defaults.engine_calls)?,
    })
}

fn selected_engines(env: &BTreeMap<String, String>) -> Result<BTreeSet<String>> {
    let mut engines = BTreeSet::new();
    for name in env
        .get("MCP_NATIVE_ENGINES")
        .map(String::as_str)
        .unwrap_or("wikipedia")
        .split(',')
        .map(str::trim)
    {
        if !CONFIGURED_SEARCH_ENGINES.contains(&name) || !engines.insert(name.to_owned()) {
            return Err(format!(
                "MCP_NATIVE_ENGINES must contain unique names from {}",
                CONFIGURED_SEARCH_ENGINES.join(", ")
            )
            .into());
        }
    }
    Ok(engines)
}

#[derive(Clone)]
struct Catalog(CatalogSnapshot);
impl AdvisoryCatalog for Catalog {
    fn snapshot(&self) -> CatalogSnapshot {
        self.0.clone()
    }
}
struct Diagnostics {
    profile: RuntimeDiagnostics,
    connected: Arc<AtomicBool>,
}
impl RuntimeDiagnosticsState for Diagnostics {
    fn snapshot(&self) -> RuntimeDiagnostics {
        let connected = self.connected.load(Ordering::Relaxed);
        let mut current = self.profile.clone();
        current.valkey_connected = connected;
        current.cache_connected = connected;
        current.snapshots_available = connected;
        current.job_store_available = connected;
        current
    }
}

fn workflows(
    store: Arc<Valkey>,
    tenants: BTreeSet<TenantId>,
    registry: Arc<Registry>,
    config: Arc<Config>,
    policy: PolicyService,
    search: SearchService,
    ports: WorkflowInputs,
) -> Result<(PlanningRegistry, EvidenceOwner)> {
    let base = tenants.first().ok_or("no provisioned MCP tenants")?.clone();
    let snapshots = SnapshotService::new(
        Arc::new(ValkeySnapshots::new(store.clone())),
        Arc::new(SystemSnapshotClock),
        Arc::new(RandomSnapshotIds),
        base.clone(),
        SnapshotTtl::new(600).map_err(|_| "invalid snapshot limits")?,
    );
    let runner = RunnerConfig {
        owner: format!("native-mcp-{}", uuid::Uuid::new_v4()),
        lease_seconds: NonZeroU64::new(30).unwrap(),
        poll_interval: Duration::from_secs(1),
        workers: NonZeroU64::new(2).unwrap(),
        ceilings: ResearchCeilings {
            queries: 20,
            engines_per_query: 10,
            results: 500,
        },
    };
    let dossier_granted = policy.policy.grants.contains("dependency_dossier");
    let dossier_available = dossier_granted
        && policy.policy.grants.contains("research")
        && policy.policy.grants.contains("security");
    let diagnostics = RuntimeDiagnostics {
        version: env!("CARGO_PKG_VERSION").into(),
        valkey_connected: true,
        valkey_fail_closed: true,
        cache_connected: true,
        snapshots_available: true,
        job_store_available: true,
        durable_research: true,
        worker_id: runner.owner.clone(),
        job_lease_ttl_seconds: runner.lease_seconds.get(),
        job_poll_interval_seconds: ssx_domain::FiniteF64::new(runner.poll_interval.as_secs_f64())
            .unwrap(),
        job_max_concurrent_jobs: runner.workers.get(),
        job_max_queries: runner.ceilings.queries,
        job_max_engines_per_query: runner.ceilings.engines_per_query,
        job_max_results: runner.ceilings.results,
        job_default_deadline_seconds: 600,
        snapshot_ttl_seconds: 600,
        max_results: MAX_RESULTS,
        router_enabled: false,
        workflow_availability: [
            ("research".into(), policy.policy.grants.contains("research")),
            ("dependency_dossier".into(), dossier_available),
            ("staged_search".into(), ports.staged_limits.granted),
            (
                "saved_search".into(),
                policy.policy.grants.contains("saved_searches"),
            ),
        ]
        .into(),
    };
    let discovery = RuntimeDiscovery::new(
        registry,
        config.clone(),
        search.clone(),
        Arc::new(Catalog(policy.catalog.clone())),
        policy.policy.clone(),
        Arc::new(Diagnostics {
            profile: diagnostics,
            connected: ports.connected,
        }),
        600.,
    )?;
    let planning = AdaptiveResearch::new(
        ResearchStore::new(store.clone(), base.clone()).with_discovery_tenants(&tenants),
        search.clone(),
        snapshots.clone(),
        runner,
        policy.policy.max_query_length,
    )
    .map_err(|_| "invalid native MCP research settings")?;
    let saved_granted = policy.policy.grants.contains("saved_searches");
    let authority = Arc::new(StaticSavedAuthority {
        search: policy.clone(),
        saved_granted,
        auth_configured: policy
            .catalog
            .engines()
            .iter()
            .map(|engine| {
                let key_set = config
                    .engines
                    .get(&engine.name)
                    .is_some_and(|entry| entry.api_key.is_configured());
                (engine.name.clone(), key_set)
            })
            .collect(),
        limits: Default::default(),
    });
    let evidence_owner = EvidenceOwner::new(
        EvidenceAuthoritySnapshot {
            search: policy.clone(),
            saved_limits: authority.limits.clone(),
            staged_limits: ports.staged_limits.clone(),
            auth_configured: authority.auth_configured.clone(),
            valkey_connected: false,
        },
        store.clone(),
    )?;
    let source_services = if dossier_granted || policy.policy.grants.contains("research") {
        dossier_services(
            store.clone(),
            &tenants,
            evidence_owner.authority(),
            Arc::new(EvidenceClock {
                clock: ports.clock.clone(),
            }),
            &snapshots,
            planning.store(),
            DossierLimits {
                queries: planning.ceilings().queries,
                results: planning.ceilings().results,
                max_results: MAX_RESULTS as usize,
            },
        )
    } else {
        Vec::new()
    };
    let evidence = EvidenceFactory::new(
        SearchState::new(
            search.clone(),
            snapshots.clone(),
            Arc::new(discovery),
            MAX_RESULTS,
        )?,
        store.clone(),
        evidence_owner.authority(),
        ports.clock,
        ports.metrics,
    )?;
    let publisher = EventPublisher {
        authority: Arc::new(StaticEventAuthority {
            search: policy.clone(),
            saved_granted,
            events_granted: policy.policy.grants.contains("saved_search_events"),
        }),
        limits: EventLimits::default(),
        observer: Arc::new(NoopEventObserver),
    };
    let saved = tenants
        .iter()
        .cloned()
        .map(|tenant| {
            let principal = EventPrincipal::new(tenant.clone(), tenant.as_str().into())?;
            let events = EventService::new(
                SavedStore::new(store.clone(), tenant),
                &principal,
                publisher.clone(),
            );
            SavedEventRegistry::new(
                events,
                search.clone(),
                authority.clone(),
                Duration::from_secs(15),
            )
            .map_err(|_| "invalid native MCP saved workflow settings".into())
        })
        .collect::<Result<Vec<_>>>()?;
    let staged_clock = Arc::new(SystemSnapshotClock);
    let staged_authority = Arc::new(StaticStagedAuthority {
        policy: policy.clone(),
        limits: ports.staged_limits.clone(),
    });
    let staged_events = Arc::new(NoEvents);
    let staged_runner = StagedRunner::new(
        store.clone(),
        search,
        snapshots.clone(),
        staged_authority.clone(),
        staged_clock.clone(),
        staged_events.clone(),
    );
    let sources = Arc::new(SavedReportSources {
        store: SavedStore::new(store.clone(), base),
        search: policy.clone(),
        granted: saved_granted,
        auth_configured: authority.auth_configured.clone(),
        limits: authority.limits.clone(),
    });
    let staged_service = StagedService {
        store,
        policy,
        limits: ports.staged_limits,
        authority: staged_authority,
        clock: staged_clock,
        snapshots,
        sources: Some(sources),
        events: staged_events,
    };
    let staged = StagedTools::new(
        staged_service,
        staged_runner,
        Duration::from_secs(1),
        evidence.surface().state().max_results,
        None,
    )?
    .with_discovery_tenants(tenants);
    let registry = PlanningRegistry::new(planning, evidence.surface().clone())
        .with_saved_registries(saved)?
        .with_staged(staged);
    let registry = if source_services.is_empty() {
        registry
    } else {
        registry.with_provisioned_sources(source_services, dossier_granted)?
    };
    Ok((registry, evidence_owner))
}

struct TenantDossierAuthority {
    tenant: TenantId,
    current: Arc<dyn EvidenceAuthority>,
}

impl composition::Authority for TenantDossierAuthority {
    fn current(&self) -> composition::AuthoritySnapshot {
        let snapshot = self.current.snapshot();
        composition::AuthoritySnapshot {
            tenant: Some(self.tenant.clone()),
            policy: snapshot.search,
            staged_limits: snapshot.staged_limits,
            saved_max_reports: snapshot.saved_limits.reports as usize,
        }
    }
}

fn dossier_services(
    store: Arc<Valkey>,
    tenants: &BTreeSet<TenantId>,
    authority: Arc<dyn EvidenceAuthority>,
    clock: Arc<EvidenceClock>,
    snapshots: &SnapshotService,
    jobs: &ResearchStore,
    limits: DossierLimits,
) -> Vec<DossierService> {
    let saved_authority = Arc::new(RecordAuthorityAdapter {
        authority: authority.clone(),
    });
    let records = Arc::new(NativeRecords {
        backend: store.clone(),
        authority: saved_authority.clone(),
    });
    let jobs = Arc::new(jobs.clone());
    let ids = Arc::new(RandomJobIds);
    let entities = Arc::new(EvidenceEntities);
    tenants
        .iter()
        .map(|tenant| {
            let principal = Arc::new(TenantDossierAuthority {
                tenant: tenant.clone(),
                current: authority.clone(),
            });
            DossierService {
                jobs: jobs.clone(),
                sources: Arc::new(SourceResolver {
                    snapshots: snapshots.clone(),
                    records: records.clone(),
                    saved_reports: Arc::new(NativeSavedReports {
                        backend: store.clone(),
                        authority: saved_authority.clone(),
                        principal: principal.clone(),
                    }),
                    entities: entities.clone(),
                    authority: principal,
                    clock: clock.clone(),
                }),
                clock: clock.clone(),
                ids: ids.clone(),
                limits: limits.clone(),
            }
        })
        .collect()
}
