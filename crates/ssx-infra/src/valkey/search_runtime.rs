//! Valkey-backed search composition for native executable roots.
use crate::{
    adapters::{
        BroadApiConfig, CommunityConfig, CratesConfig, DockerHubConfig, F10Admission, GitHubConfig,
        NpmConfig, PackageConfig, PilotConfig, PyPIConfig, RubyGemsConfig, VulnerabilitySettings,
        WikipediaConfig, nvd::NvdAdapter, register_broad_api, register_community,
        register_packages, register_pilots,
    },
    http::{AdapterHttp, Cancellation},
    search::{
        DistributedClientAdmission, EngineBinding, SearchDependencies, SearchService,
        SearchSettings, SystemSearchClock,
    },
    valkey::{Valkey, cache::ValkeyCache, rate::DistributedQuota},
};
use sha2::{Digest, Sha256};
use ssx_application::{
    NoopSink,
    cache::{CacheTtls, CanonicalCache, RoutingBudgetIdentity, RoutingIdentity},
    policy::{PolicyService, SearchPolicy},
    rate::RateLimiter,
    scope::{CatalogSnapshot, EngineCapability, ScopeResolver},
};
use ssx_config::Config;
use ssx_domain::rate::QuotaConfig;
use ssx_registry::{AuthClass, Registry};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Adapters whose typed settings are projected by this runtime constructor.
pub const CONFIGURED_SEARCH_ENGINES: [&str; 8] = [
    "wikipedia",
    "npm",
    "crates",
    "pypi",
    "rubygems",
    "dockerhub",
    "nvd",
    "github",
];

/// Shared search service and the exact catalog/configuration it was assembled with.
pub struct SearchRuntime {
    pub search: SearchService,
    pub registry: Arc<Registry>,
    pub config: Arc<Config>,
    pub policy: PolicyService,
    pub clock: Arc<SystemSearchClock>,
    pub metrics: Arc<NoopSink>,
}

/// Assemble the selected native adapters with owned HTTP, a canonical Valkey
/// cache, and distributed quota. Engine selection and protocol grants come
/// from the executable root.
pub async fn assemble_search(
    store: Arc<Valkey>,
    config: Config,
    engine_names: &BTreeSet<String>,
    search_config: SearchSettings,
    policy: SearchPolicy,
    resolver: ScopeResolver,
    cache_ttls: CacheTtls,
) -> Result<SearchRuntime> {
    if engine_names
        .iter()
        .any(|name| !CONFIGURED_SEARCH_ENGINES.contains(&name.as_str()))
    {
        return Err("selected adapter has no native search configuration binding".into());
    }
    let quota = Arc::new(DistributedQuota::new(
        store.clone(),
        QuotaConfig::new(60., 60.)?,
    ));
    let admission = Arc::new(F10Admission::new(Arc::new(tokio::sync::Mutex::new(
        RateLimiter::new(quota.clone(), true),
    ))));
    let budget = Duration::from_secs(5);
    let (http, _) = AdapterHttp::new_ready(
        tokio::time::Instant::now() + budget,
        Cancellation::default(),
    )
    .await
    .map_err(|_| "could not prepare outbound adapter HTTP")?;
    let mut registry = Registry::builtins()?;
    register_broad_api(
        &mut registry,
        http.clone(),
        admission.clone(),
        BroadApiConfig {
            wikipedia: wikipedia(&config)?,
            ..Default::default()
        },
    )?;
    register_pilots(
        &mut registry,
        http.clone(),
        admission.clone(),
        package_adapters(&config)?,
    )?;
    if ["pypi", "rubygems", "dockerhub"]
        .iter()
        .any(|name| engine_names.contains(*name))
    {
        let mut packages = PackageConfig::default();
        if engine_names.contains("pypi") {
            packages.pypi = pypi(&config)?;
        }
        if engine_names.contains("rubygems") {
            packages.rubygems = rubygems(&config)?;
        }
        if engine_names.contains("dockerhub") {
            packages.dockerhub = dockerhub(&config)?;
        }
        register_packages(&mut registry, http.clone(), admission.clone(), packages)?;
    }
    if engine_names.contains("github") {
        register_community(
            &mut registry,
            http.clone(),
            admission.clone(),
            CommunityConfig {
                github: github(&config)?,
                ..Default::default()
            },
        )?;
    }
    if engine_names.contains("nvd") {
        let nvd = VulnerabilitySettings::from_resolved(&config).nvd;
        let nvd_http = http.clone();
        registry.register(
            "nvd",
            Arc::new(move || {
                Box::new(NvdAdapter::new(
                    nvd_http.clone(),
                    admission.clone(),
                    nvd.clone(),
                )) as Box<dyn ssx_registry::Engine>
            }),
        )?;
    }
    let engine_bindings = engine_names
        .iter()
        .map(|name| {
            let binding = registry
                .instantiate(name)
                .ok_or("missing native engine factory")?;
            let settings = config.engines.get(name);
            let timeout = settings.map_or(Ok(5000), |entry| entry.timeout_ms.effective_i64())?;
            let timeout = u64::try_from(timeout)?;
            let config_sha: String = Sha256::digest(serde_json::to_vec(&settings)?)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            Ok((
                name.clone(),
                EngineBinding {
                    engine: Arc::from(binding),
                    generation: format!("{}:{config_sha}", env!("CARGO_PKG_VERSION")),
                    timeout: Duration::from_millis(timeout),
                    scrape: false,
                },
            ))
        })
        .collect::<Result<BTreeMap<_, _>>>()?;
    let mut config = config;
    let catalog = CatalogSnapshot::new(
        registry
            .descriptors()
            .map(|d| {
                let active = engine_bindings.contains_key(&d.name);
                if !active {
                    config.engines.entry(d.name.clone()).or_default().enabled = false;
                }
                let (enabled, auth, configured, categories) =
                    ssx_config::capability_configured(d, &config);
                EngineCapability {
                    name: d.name.clone(),
                    enabled,
                    active,
                    available: active,
                    categories,
                    media_types: d.supported_media_types.clone(),
                    auth_ready: auth != AuthClass::Required || configured,
                    circuit_open: false,
                    cost_class: d.cost_class.clone().unwrap_or_else(|| "unknown".into()),
                    health_status: "unknown".into(),
                    health_stale: true,
                    enforced_filters: d.enforced_filters.clone(),
                }
            })
            .collect(),
    )?;
    let policy = PolicyService {
        policy,
        catalog,
        resolver,
    };
    let cache = Arc::new(CanonicalCache::new(
        Arc::new(ValkeyCache::new(store.clone())),
        cache_ttls,
    ));
    let clock = Arc::new(SystemSearchClock);
    let metrics = Arc::new(NoopSink);
    let search = SearchService::new(
        search_config.execution,
        SearchDependencies {
            policy: policy.clone(),
            engines: engine_bindings,
            routing_identity: RoutingIdentity {
                catalog: None,
                sensitive: policy.policy.sensitive_engines.clone(),
                tier1: policy.resolver.tier1.clone(),
                budget: policy
                    .resolver
                    .budget
                    .as_ref()
                    .map(|budget| RoutingBudgetIdentity {
                        max_engines: budget.max_engines,
                        max_cost_class: budget.max_cost_class.clone(),
                        coverage_target: budget.coverage_target,
                    }),
                ranking_strategy: config.ranking.strategy.clone(),
                work_group_version: "scholarly-work-v3".into(),
                rerank_identity: None,
                routing_extension: None,
            },
            cache: Some(cache),
            client_admission: Some(Arc::new(DistributedClientAdmission {
                quota: Arc::new(DistributedQuota::new(
                    store.clone(),
                    search_config.client_quota,
                )),
                fail_closed: true,
            })),
            suggestions: None,
            jev: None,
            routing_cache: None,
            metrics: metrics.clone(),
            supervisor: Arc::new(NoopSink),
            audit: Arc::new(NoopSink),
            cooldowns: Some(quota),
            owned_http: vec![http],
            owned_stores: vec![store.clone()],
            clock: clock.clone(),
            reranker: None,
        },
    )
    .map_err(|_| "invalid native search settings")?;

    Ok(SearchRuntime {
        search,
        registry: Arc::new(registry),
        config: Arc::new(config),
        policy,
        clock,
        metrics,
    })
}

fn wikipedia(config: &Config) -> Result<WikipediaConfig> {
    let mut engine = WikipediaConfig::default();
    if let Some(entry) = config.engines.get("wikipedia") {
        if !entry.base_url.is_empty() {
            engine.base_url.clone_from(&entry.base_url);
        }
        engine.timeout_ms = u64::try_from(entry.timeout_ms.effective_i64()?)?;
        engine.max_results = usize::try_from(entry.max_results.effective_i64()?)?;
        engine.user_agent = entry.user_agent.clone().unwrap_or_default();
    }
    Ok(engine)
}

fn package_adapters(config: &Config) -> Result<PilotConfig> {
    let mut npm = NpmConfig::default();
    if let Some(entry) = config.engines.get("npm") {
        if !entry.base_url.is_empty() {
            npm.base_url.clone_from(&entry.base_url);
        }
        npm.timeout_ms = u64::try_from(entry.timeout_ms.effective_i64()?)?;
        npm.max_results = usize::try_from(entry.max_results.effective_i64()?)?;
    }
    let mut crates = CratesConfig::default();
    if let Some(entry) = config.engines.get("crates") {
        if !entry.base_url.is_empty() {
            crates.base_url.clone_from(&entry.base_url);
        }
        crates.timeout_ms = u64::try_from(entry.timeout_ms.effective_i64()?)?;
        crates.max_results = usize::try_from(entry.max_results.effective_i64()?)?;
    }
    Ok(PilotConfig { npm, crates })
}

fn pypi(config: &Config) -> Result<PyPIConfig> {
    let mut engine = PyPIConfig::default();
    if let Some(entry) = config.engines.get("pypi") {
        if !entry.base_url.is_empty() {
            engine.base_url.clone_from(&entry.base_url);
        }
        engine.timeout_ms = u64::try_from(entry.timeout_ms.effective_i64()?)?;
        engine.max_results = usize::try_from(entry.max_results.effective_i64()?)?;
    }
    Ok(engine)
}

fn rubygems(config: &Config) -> Result<RubyGemsConfig> {
    let mut engine = RubyGemsConfig::default();
    if let Some(entry) = config.engines.get("rubygems") {
        if !entry.base_url.is_empty() {
            engine.base_url.clone_from(&entry.base_url);
        }
        engine.timeout_ms = u64::try_from(entry.timeout_ms.effective_i64()?)?;
        engine.max_results = usize::try_from(entry.max_results.effective_i64()?)?;
    }
    Ok(engine)
}

fn dockerhub(config: &Config) -> Result<DockerHubConfig> {
    let mut engine = DockerHubConfig::default();
    if let Some(entry) = config.engines.get("dockerhub") {
        if !entry.base_url.is_empty() {
            engine.base_url.clone_from(&entry.base_url);
        }
        engine.timeout_ms = u64::try_from(entry.timeout_ms.effective_i64()?)?;
        engine.max_results = usize::try_from(entry.max_results.effective_i64()?)?;
    }
    Ok(engine)
}

fn github(config: &Config) -> Result<GitHubConfig> {
    let GitHubConfig(mut engine) = GitHubConfig::default();
    if let Some(entry) = config.engines.get("github") {
        if !entry.base_url.is_empty() {
            engine.base_url.clone_from(&entry.base_url);
        }
        engine.timeout_ms = u64::try_from(entry.timeout_ms.effective_i64()?)? as f64;
        engine.max_results = usize::try_from(entry.max_results.effective_i64()?)?;
        engine.api_key = entry
            .api_key
            .expose()
            .map(|key| ssx_domain::oauth::Secret::new(key.to_owned()))
            .transpose()?;
    }
    Ok(GitHubConfig(engine))
}
