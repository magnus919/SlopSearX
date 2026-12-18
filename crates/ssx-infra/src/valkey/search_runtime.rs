//! Valkey-backed search composition for native executable roots.
use crate::{
    adapters::{
        BiomedicalSettings, BraveConfig, BroadApiConfig, CatalogMediaSettings, CommunityConfig,
        CommunitySettings, CratesConfig, DockerHubConfig, F10Admission, HtmlConfig, JobsConfig,
        NpmConfig, PackageConfig, PilotConfig, PyPIConfig, RedditConfig, RegulatorySettings,
        RubyGemsConfig, VulnerabilitySettings, WikipediaConfig, arxiv_expat::AtomPool,
        arxiv_runtime, nvd::NvdAdapter, openalex_runtime, register_biomedical, register_broad_api,
        register_catalog_media, register_community, register_jobs, register_packages,
        register_pilots, register_regulatory, scholarly_runtime::ScholarlySettings,
        semantic_runtime,
    },
    http::{AdapterHttp, Cancellation},
    jev::JevConfig,
    rerank,
    search::{
        DistributedClientAdmission, EngineBinding, SearchDependencies, SearchError, SearchService,
        SearchSettings, Suggestions, SystemSearchClock,
    },
    suggest::SuggestionService,
    valkey::{Valkey, cache::ValkeyCache, rate::DistributedQuota},
};
use sha2::{Digest, Sha256};
use ssx_application::{
    NoopSink,
    cache::{CacheTtls, CanonicalCache, RoutingBudgetIdentity, RoutingIdentity},
    policy::{PolicyService, SearchPolicy},
    rate::RateLimiter,
    scope::{CatalogSnapshot, EngineCapability, ScopeResolver},
    staged::Limits as StagedLimits,
};
use ssx_config::Config;
use ssx_domain::rate::QuotaConfig;
use ssx_registry::{AuthClass, Registry};
use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroU64,
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

#[path = "jev_startup.rs"]
mod jev_startup;
use jev_startup::prepare_jev;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Adapters whose typed settings are projected by this runtime constructor.
pub const CONFIGURED_SEARCH_ENGINES: [&str; 35] = [
    "wikipedia",
    "npm",
    "crates",
    "pypi",
    "rubygems",
    "dockerhub",
    "nvd",
    "github",
    "duckduckgo",
    "google",
    "openalex",
    "clinicaltrials",
    "europepmc",
    "pubmed",
    "pubchem",
    "uniprot",
    "edgar",
    "fred",
    "openfda",
    "oyez",
    "openlibrary",
    "musicbrainz",
    "tmdb",
    "nominatim",
    "internetarchive",
    "brave",
    "reddit",
    "stackexchange",
    "hackernews",
    "huggingface",
    "ashby",
    "greenhouse",
    "lever",
    "arxiv",
    "semanticscholar",
];
/// Native HTTP default set, held constant as newly bound adapters are admitted.
pub const DEFAULT_SEARCH_ENGINES: [&str; 8] = [
    "wikipedia",
    "npm",
    "crates",
    "pypi",
    "rubygems",
    "dockerhub",
    "nvd",
    "github",
];

/// Interpret an operator flag using the native workflow runtime's accepted values.
pub fn workflow_flag(env: &BTreeMap<String, String>, variable: &str) -> bool {
    env.get(variable).is_some_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "true" | "1" | "yes"
        )
    })
}

/// Project the grants shared by the machine workflow runtime and the browser console.
pub fn native_workflow_grants(env: &BTreeMap<String, String>) -> BTreeSet<String> {
    [
        ("MCP_GRANT_RESEARCH", "research"),
        ("MCP_GRANT_SECURITY", "security"),
        ("MCP_GRANT_DEPENDENCY_DOSSIER", "dependency_dossier"),
        ("MCP_GRANT_SAVED_SEARCHES", "saved_searches"),
        ("MCP_GRANT_SAVED_SEARCH_EVENTS", "saved_search_events"),
        ("MCP_GRANT_RETRIEVAL_RECEIPTS", "retrieval_receipts"),
        ("MCP_GRANT_STAGED_SEARCH", "staged_search"),
    ]
    .into_iter()
    .filter(|(variable, _)| workflow_flag(env, variable))
    .map(|(_, grant)| grant.to_owned())
    .collect()
}

/// Read staged operator limits. Callers decide when their entry point validates them.
pub fn native_staged_limits(env: &BTreeMap<String, String>, granted: bool) -> Result<StagedLimits> {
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
        granted,
        deadline_ms: bound("MCP_STAGED_MAX_DEADLINE_MS", defaults.deadline_ms)?,
        engine_calls: bound("MCP_STAGED_MAX_ENGINE_CALLS", defaults.engine_calls)?,
    })
}

/// Startup settings for the shared packaged search runtime.
pub struct RuntimeSearchSettings {
    search: SearchSettings,
    jev_routing: Option<JevConfig>,
    jev_reranking: Option<rerank::JevConfig>,
}

impl RuntimeSearchSettings {
    pub fn from_environment(
        env: &BTreeMap<String, String>,
        ranking_strategy: &str,
    ) -> std::result::Result<Self, SearchError> {
        Ok(Self {
            search: SearchSettings::from_environment(env, ranking_strategy)?,
            jev_routing: JevConfig::from_environment(env),
            jev_reranking: rerank::JevConfig::from_environment(env),
        })
    }
}

/// Shared search service and the exact catalog/configuration it was assembled with.
pub struct SearchRuntime {
    pub search: SearchService,
    html_parser: Option<Arc<crate::html::ParserPool>>,
    scholarly_lifecycle: Option<AtomPool>,
    pub registry: Arc<Registry>,
    pub config: Arc<Config>,
    pub policy: PolicyService,
    pub clock: Arc<SystemSearchClock>,
    pub metrics: Arc<NoopSink>,
    pub jev_routing_enabled: bool,
}

impl SearchRuntime {
    /// Join search work and selected adapter/HTML helper lifecycles before exit.
    pub async fn shutdown(&self) -> std::result::Result<(), String> {
        self.search.shutdown().await;
        self.shutdown_helpers().await
    }

    /// Join adapter and HTML helpers after an outer transport has drained search.
    pub async fn shutdown_helpers(&self) -> std::result::Result<(), String> {
        let mut failures = Vec::new();
        if let Some(lifecycle) = &self.scholarly_lifecycle
            && let Err(error) = lifecycle.shutdown().await
        {
            failures.push(error.to_string());
        }
        if let Some(parser) = &self.html_parser
            && let Err(error) = parser.shutdown().await
        {
            failures.push(error);
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures.join("; "))
        }
    }
}

fn packaged_helper(binary: &str) -> Result<PathBuf> {
    let executable = std::env::current_exe()?;
    let mut directory = executable
        .parent()
        .ok_or("native executable has no containing directory")?;
    if directory.file_name().is_some_and(|name| name == "deps") {
        directory = directory
            .parent()
            .ok_or("native test executable has no target directory")?;
    }
    Ok(directory.join(format!("{binary}{}", std::env::consts::EXE_SUFFIX)))
}

/// Assemble the selected native adapters with owned HTTP, a canonical Valkey
/// cache, and distributed quota. Engine selection and protocol grants come
/// from the executable root.
pub async fn assemble_search(
    store: Arc<Valkey>,
    config: Config,
    engine_names: &BTreeSet<String>,
    settings: RuntimeSearchSettings,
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
    if engine_names.iter().any(|name| {
        config
            .engines
            .get(name)
            .is_some_and(|settings| !settings.enabled)
    }) {
        return Err("selected adapter is disabled by configuration".into());
    }
    let scholarly_lifecycle = if ["arxiv", "openalex", "semanticscholar"]
        .iter()
        .any(|name| engine_names.contains(*name))
    {
        let helper = packaged_helper("ssx-atom-parser")?;
        // The JSON adapters use AtomPool only for operation admission and draining.
        if engine_names.contains("arxiv") {
            if !helper.is_file() {
                return Err(format!(
                    "selected arxiv adapter requires the packaged Atom parser helper at {}",
                    helper.display()
                )
                .into());
            }
            #[cfg(unix)]
            if std::os::unix::fs::PermissionsExt::mode(&helper.metadata()?.permissions()) & 0o111
                == 0
            {
                return Err(
                    format!("Atom parser helper is not executable: {}", helper.display()).into(),
                );
            }
        }
        Some(AtomPool::new(helper, std::num::NonZeroUsize::MIN)?)
    } else {
        None
    };
    let duckduckgo_config = engine_names
        .contains("duckduckgo")
        .then(|| duckduckgo(&config))
        .transpose()?;
    let google_config = engine_names
        .contains("google")
        .then(|| google(&config))
        .transpose()?;
    let html_engines: Vec<_> = ["duckduckgo", "google"]
        .into_iter()
        .filter(|name| engine_names.contains(*name))
        .collect();
    let html_parser = if !html_engines.is_empty() {
        let helper = packaged_helper("ssx-html-parser")?;
        if !helper.is_file() {
            return Err(format!(
                "selected HTML engine(s) {} require the packaged HTML parser helper at {}",
                html_engines.join(", "),
                helper.display()
            )
            .into());
        }
        #[cfg(unix)]
        if std::os::unix::fs::PermissionsExt::mode(&helper.metadata()?.permissions()) & 0o111 == 0 {
            return Err(
                format!("HTML parser helper is not executable: {}", helper.display()).into(),
            );
        }
        Some(Arc::new(
            crate::html::ParserPool::new(
                helper,
                std::num::NonZeroUsize::new(4).expect("nonzero fixed parser capacity"),
            )
            .map_err(|error| {
                std::io::Error::other(format!("cannot start HTML parser helper: {error}"))
            })?,
        ))
    } else {
        None
    };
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
    if let Some(parser) = &html_parser {
        crate::adapters::register_html_with_parser(
            &mut registry,
            http.clone(),
            admission.clone(),
            HtmlConfig {
                duckduckgo: duckduckgo_config.unwrap_or_default(),
                google: google_config.unwrap_or_default(),
            },
            parser.clone(),
        )?;
    }
    register_broad_api(
        &mut registry,
        http.clone(),
        admission.clone(),
        broad_adapters(
            &config,
            engine_names,
            settings.search.brave_category_routing,
        )?,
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
    if ["github", "stackexchange", "hackernews", "huggingface"]
        .iter()
        .any(|name| engine_names.contains(*name))
    {
        register_community(
            &mut registry,
            http.clone(),
            admission.clone(),
            community_adapters(&config, engine_names)?,
        )?;
    }
    if engine_names.contains("nvd") {
        let nvd = VulnerabilitySettings::from_resolved(&config).nvd;
        let nvd_http = http.clone();
        let nvd_admission = admission.clone();
        registry.register(
            "nvd",
            Arc::new(move || {
                Box::new(NvdAdapter::new(
                    nvd_http.clone(),
                    nvd_admission.clone(),
                    nvd.clone(),
                )) as Box<dyn ssx_registry::Engine>
            }),
        )?;
    }
    if let Some(lifecycle) = &scholarly_lifecycle {
        let settings = ScholarlySettings::from_resolved(&config);
        if engine_names.contains("arxiv") {
            arxiv_runtime::register(
                &mut registry,
                http.clone(),
                admission.clone(),
                settings.arxiv,
                lifecycle.clone(),
            )?;
        }
        if engine_names.contains("openalex") {
            openalex_runtime::register(
                &mut registry,
                http.clone(),
                admission.clone(),
                settings.openalex,
                lifecycle.clone(),
            )?;
        }
        if engine_names.contains("semanticscholar") {
            semantic_runtime::register(
                &mut registry,
                http.clone(),
                admission.clone(),
                settings.semanticscholar,
                lifecycle.clone(),
            )?;
        }
    }
    if ["ashby", "greenhouse", "lever"]
        .iter()
        .any(|name| engine_names.contains(*name))
    {
        register_jobs(
            &mut registry,
            http.clone(),
            admission.clone(),
            JobsConfig::from_resolved(&config),
        )?;
    }
    if [
        "clinicaltrials",
        "europepmc",
        "pubmed",
        "pubchem",
        "uniprot",
    ]
    .iter()
    .any(|name| engine_names.contains(*name))
    {
        register_biomedical(
            &mut registry,
            http.clone(),
            admission.clone(),
            BiomedicalSettings::from_resolved(&config),
        )?;
    }
    if ["edgar", "fred", "openfda", "oyez"]
        .iter()
        .any(|name| engine_names.contains(*name))
    {
        register_regulatory(
            &mut registry,
            http.clone(),
            admission.clone(),
            RegulatorySettings::from_resolved(&config),
        )?;
    }
    if [
        "openlibrary",
        "musicbrainz",
        "tmdb",
        "nominatim",
        "internetarchive",
    ]
    .iter()
    .any(|name| engine_names.contains(*name))
    {
        register_catalog_media(
            &mut registry,
            http.clone(),
            admission.clone(),
            CatalogMediaSettings::from_resolved(&config),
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
            // Old GitHub cache entries may have been captured with a bearer token.
            // Even an anonymous GitHub binding must use a new generation.
            let cache_epoch = if name == "github" {
                ":authorization-v1"
            } else {
                ""
            };
            Ok((
                name.clone(),
                EngineBinding {
                    engine: Arc::from(binding),
                    generation: format!("{}:{config_sha}{cache_epoch}", env!("CARGO_PKG_VERSION")),
                    timeout: Duration::from_millis(timeout),
                    scrape: matches!(name.as_str(), "duckduckgo" | "google"),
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
    let suggestions: Option<Arc<dyn Suggestions>> = config
        .engines
        .get("brave")
        .filter(|_| config.enable_suggestions)
        .and_then(|entry| entry.api_key.expose())
        .filter(|key| !key.is_empty())
        .map(|key| {
            let provider: Arc<dyn Suggestions> =
                Arc::new(SuggestionService::new(key.to_owned(), Some(store.clone())));
            provider
        });
    let (jev, reranker) = prepare_jev(
        settings.jev_routing,
        settings.jev_reranking,
        &registry,
        tokio::time::Instant::now() + budget,
    )
    .await;
    let jev = jev.map(|router| Arc::new(router.with_routing_cache(store.clone())));
    let jev_routing_enabled = jev.is_some();
    // A shared canonical cache must distinguish replies generated with suggestions enabled.
    let routing_extension = suggestions
        .as_ref()
        .map(|_| "suggestions:brave-ddg:v1".into());
    let mut execution = settings.search.execution;
    execution.uncached_engines = [
        "brave",
        "github",
        "reddit",
        "stackexchange",
        "huggingface",
        "semanticscholar",
    ]
    .into_iter()
    .filter(|name| {
        engine_names.contains(*name)
            && config
                .engines
                .get(*name)
                .is_some_and(|entry| entry.api_key.is_configured())
    })
    .map(str::to_owned)
    .collect();
    let search = SearchService::new(
        execution,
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
                routing_extension,
            },
            cache: Some(cache),
            client_admission: Some(Arc::new(DistributedClientAdmission {
                quota: Arc::new(DistributedQuota::new(
                    store.clone(),
                    settings.search.client_quota,
                )),
                fail_closed: true,
            })),
            suggestions,
            jev,
            routing_cache: None,
            metrics: metrics.clone(),
            supervisor: Arc::new(NoopSink),
            audit: Arc::new(NoopSink),
            cooldowns: Some(quota),
            owned_http: vec![http],
            owned_stores: vec![store.clone()],
            clock: clock.clone(),
            reranker,
        },
    )
    .map_err(|_| "invalid native search settings")?;

    Ok(SearchRuntime {
        search,
        html_parser,
        scholarly_lifecycle,
        registry: Arc::new(registry),
        config: Arc::new(config),
        policy,
        clock,
        metrics,
        jev_routing_enabled,
    })
}

fn broad_adapters(
    config: &Config,
    engine_names: &BTreeSet<String>,
    category_routing: bool,
) -> Result<BroadApiConfig> {
    let mut brave = BraveConfig {
        category_routing,
        ..Default::default()
    };
    if engine_names.contains("brave")
        && let Some(entry) = config.engines.get("brave")
    {
        if !entry.base_url.is_empty() {
            brave.base_url.clone_from(&entry.base_url);
        }
        brave.timeout_ms = u64::try_from(entry.timeout_ms.effective_i64()?)?;
        brave.max_results = usize::try_from(entry.max_results.effective_i64()?)?;
        brave.api_key = entry.api_key.expose().unwrap_or_default().to_owned();
    }
    let mut reddit = RedditConfig::default();
    if engine_names.contains("reddit")
        && let Some(entry) = config.engines.get("reddit")
    {
        if !entry.base_url.is_empty() {
            reddit.base_url.clone_from(&entry.base_url);
        }
        reddit.timeout_ms = u64::try_from(entry.timeout_ms.effective_i64()?)?;
        reddit.max_results = usize::try_from(entry.max_results.effective_i64()?)?;
        reddit.api_key = entry.api_key.expose().unwrap_or_default().to_owned();
    }
    Ok(BroadApiConfig {
        brave,
        wikipedia: wikipedia(config)?,
        reddit,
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

fn duckduckgo(config: &Config) -> Result<crate::adapters::DuckDuckGoConfig> {
    let mut engine = crate::adapters::DuckDuckGoConfig::default();
    if let Some(entry) = config.engines.get("duckduckgo") {
        if !entry.base_url.is_empty() {
            engine.base_url.clone_from(&entry.base_url);
        }
        engine.timeout_ms = entry.timeout_ms.clone();
        engine.max_results = ssx_json::json!(entry.max_results.effective_i64()?);
        if let Some(value) = entry.extra_env_settings.get("fallback_base_url") {
            engine.fallback_base_url.clone_from(value);
        }
        if let Some(value) = entry.extra_env_settings.get("bootstrap_url") {
            engine.bootstrap_url.clone_from(value);
        }
        if let Some(value) = entry.extra_env_settings.get("bootstrap_timeout_ms") {
            engine.bootstrap_timeout_ms = value
                .parse()
                .map_err(|_| "invalid DuckDuckGo bootstrap timeout")?;
        }
        if let Some(value) = &entry.proxy_pool {
            engine.scrape.proxy_pool = value
                .split(',')
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .collect();
        }
        engine
            .scrape
            .scrape_proxy_url
            .clone_from(&entry.scrape_proxy_url);
    }
    Ok(engine)
}

fn google(config: &Config) -> Result<crate::adapters::GoogleConfig> {
    let mut engine = crate::adapters::GoogleConfig::default();
    if let Some(entry) = config.engines.get("google") {
        if !entry.base_url.is_empty() {
            engine.base_url.clone_from(&entry.base_url);
        }
        engine.timeout_ms = entry.timeout_ms.clone();
        engine.max_results = ssx_json::json!(entry.max_results.effective_i64()?);
        if let Some(value) = &entry.proxy_pool {
            engine.scrape.proxy_pool = value
                .split(',')
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .collect();
        }
        engine
            .scrape
            .scrape_proxy_url
            .clone_from(&entry.scrape_proxy_url);
    }
    Ok(engine)
}

fn community_adapters(config: &Config, engine_names: &BTreeSet<String>) -> Result<CommunityConfig> {
    let mut adapters = CommunityConfig::default();
    for (name, settings) in [
        ("github", &mut adapters.github.0),
        ("stackexchange", &mut adapters.stackexchange.0),
        ("hackernews", &mut adapters.hackernews.0),
        ("huggingface", &mut adapters.huggingface.0),
    ] {
        if engine_names.contains(name)
            && let Some(entry) = config.engines.get(name)
        {
            project_community_settings(name, settings, entry)?;
        }
    }
    Ok(adapters)
}

fn project_community_settings(
    name: &str,
    engine: &mut CommunitySettings,
    entry: &ssx_config::EngineConfig,
) -> Result<()> {
    if !entry.base_url.is_empty() {
        engine.base_url.clone_from(&entry.base_url);
    }
    engine.timeout_ms = u64::try_from(entry.timeout_ms.effective_i64()?)? as f64;
    engine.max_results = usize::try_from(entry.max_results.effective_i64()?)?;
    if name != "hackernews" {
        engine.api_key = entry
            .api_key
            .expose()
            .map(|key| ssx_domain::oauth::Secret::new(key.to_owned()))
            .transpose()?;
    }
    Ok(())
}
