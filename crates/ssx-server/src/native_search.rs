use ssx_application::{cache::CacheTtls, policy::SearchPolicy, scope::ScopeResolver};
use ssx_config::{Config, load_config_with};
use ssx_http::{
    HttpState, discovery,
    html::{PortalOptions, PortalTheme},
    portal::PublicPortal,
};
use ssx_infra::{
    observability::{Options, Telemetry},
    valkey::{
        Valkey,
        search_runtime::{
            DEFAULT_SEARCH_ENGINES, RuntimeSearchSettings, SearchRuntime, assemble_search,
        },
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    io,
    net::SocketAddr,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::net::TcpListener;

pub(crate) type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub async fn serve(
    listen: SocketAddr,
    engines: Vec<String>,
    allow_non_loopback: bool,
) -> Result<()> {
    if !listen.ip().is_loopback() && !allow_non_loopback {
        return Err("a non-loopback HTTP listener requires --allow-non-loopback".into());
    }
    let startup = Startup::capture(engines, || std::env::vars().collect()).await?;
    let listener = TcpListener::bind(listen).await?;
    let address = listener.local_addr()?;
    let signal = shutdown_signal()?;
    let composition = startup.compose().await?;
    println!(
        "{}",
        serde_json::json!({"address": address.to_string(), "mode": "native-search"})
    );
    composition.serve(listener, signal).await
}

/// Own only the resolved configuration needed after startup preflight. The
/// input source is consumed here and is unavailable to later HTTP requests.
pub(crate) struct Startup {
    config: Config,
    engines: Vec<String>,
    names: BTreeSet<String>,
    valkey_url: String,
    store: Arc<Valkey>,
    settings: RuntimeSearchSettings,
    resolver: ScopeResolver,
    cache_ttls: CacheTtls,
    portal: PortalOptions,
}

impl Startup {
    pub(crate) async fn capture(
        engines: Vec<String>,
        read_inputs: impl FnOnce() -> BTreeMap<String, String>,
    ) -> Result<Self> {
        let env = read_inputs();
        let config = load_config_with(env.get("SLOPSEARX_CONFIG").map(Path::new), &env)?;
        let engines = if engines.is_empty() {
            DEFAULT_SEARCH_ENGINES
                .into_iter()
                .filter(|name| config.engines.get(*name).is_some_and(|entry| entry.enabled))
                .map(str::to_owned)
                .collect()
        } else {
            engines
        };
        let names: BTreeSet<String> = engines.iter().cloned().collect();
        if names.is_empty() {
            return Err("native search requires an enabled adapter".into());
        }
        if names.len() != engines.len() {
            return Err("select distinct native adapters with --engine".into());
        }
        if names
            .iter()
            .any(|name| config.engines.get(name).is_some_and(|entry| !entry.enabled))
        {
            return Err("native search cannot select an adapter disabled by configuration".into());
        }
        let valkey_url = env
            .get("VALKEY_URL")
            .filter(|url| !url.is_empty())
            .ok_or("VALKEY_URL is required for native search")?
            .to_owned();
        let store = Arc::new(
            Valkey::new(&valkey_url, Duration::from_secs(2)).map_err(|_| "invalid VALKEY_URL")?,
        );
        store.ping().await.map_err(|_| "Valkey is unavailable")?;
        let settings = RuntimeSearchSettings::from_environment(&env, &config.ranking.strategy)
            .map_err(|_| "invalid native search configuration")?;
        let resolver = ssx_server::project_resolver(&config, &env)?;
        let cache_ttls = CacheTtls::new(u64::try_from(config.cache.ttl_seconds)?, 30, 60)
            .map_err(|_| "invalid native cache.ttl_seconds")?;
        let portal = PortalOptions::from_environment(&env);
        Ok(Self {
            config,
            engines,
            names,
            valkey_url,
            store,
            settings,
            resolver,
            cache_ttls,
            portal,
        })
    }

    pub(crate) async fn compose(self) -> Result<Composition> {
        let runtime = assemble_search(
            self.store.clone(),
            self.config,
            &self.names,
            self.settings,
            SearchPolicy::default(),
            self.resolver,
            self.cache_ttls,
        )
        .await?;
        let connected = Arc::new(AtomicBool::new(true));
        let state = match transport_state(
            &runtime,
            self.portal,
            &self.engines,
            &self.valkey_url,
            connected.clone(),
        ) {
            Ok(state) => state,
            Err(error) => {
                let _ = runtime.shutdown().await;
                return Err(error);
            }
        };
        Ok(Composition {
            runtime,
            state,
            store: self.store,
            connected,
        })
    }
}

pub(crate) struct Composition {
    pub(crate) runtime: SearchRuntime,
    pub(crate) state: HttpState,
    store: Arc<Valkey>,
    connected: Arc<AtomicBool>,
}

impl Composition {
    pub(crate) async fn serve(
        self,
        listener: TcpListener,
        stop: impl Future<Output = ()> + Send + 'static,
    ) -> Result<()> {
        let Self {
            runtime,
            state,
            store,
            connected,
        } = self;
        let serving = ssx_http::native::serve_with_shutdown(listener, state, async move {
            tokio::select! {
                _ = stop => {}
                _ = observe_valkey(&store, &connected) => {}
            }
        })
        .await;
        let shutdown = runtime.shutdown().await;
        serving?;
        shutdown.map_err(io::Error::other)?;
        Ok(())
    }
}

fn transport_state(
    runtime: &SearchRuntime,
    portal: PortalOptions,
    engines: &[String],
    valkey_url: &str,
    connected: Arc<AtomicBool>,
) -> Result<HttpState> {
    let policy = Arc::new(runtime.policy.policy.clone());
    let discovery = discovery::build(
        &runtime.registry,
        &runtime.config,
        engines,
        &policy,
        env!("CARGO_PKG_VERSION"),
    )?;
    let categories: BTreeSet<_> = engines
        .iter()
        .filter_map(|name| runtime.policy.catalog.get(name))
        .flat_map(|entry| entry.categories.iter().cloned())
        .collect();
    let telemetry = Telemetry::new(
        Options::default(),
        Some(valkey_url),
        engines.to_vec(),
        categories.into_iter().collect(),
    )?;
    let formats = runtime.config.search.formats.iter().cloned().collect();
    let theme = match portal.theme {
        PortalTheme::Dark => "dark",
        PortalTheme::Darker => "darker",
    };
    let html = Arc::new(PublicPortal::new(&discovery.config, &formats, theme));
    Ok(HttpState {
        search: runtime.search.clone(),
        policy,
        telemetry,
        formats,
        discovery: discovery.config,
        health_contexts: discovery.health_contexts,
        valkey_connected: Arc::new(move || connected.load(Ordering::Relaxed)),
        valkey_fail_closed: true,
        valkey_quota_configured: true,
        html,
    })
}

async fn observe_valkey(store: &Valkey, connected: &AtomicBool) {
    let period = Duration::from_secs(10);
    let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        connected.store(store.ping().await.is_ok(), Ordering::Relaxed);
    }
}

#[cfg(unix)]
fn shutdown_signal() -> io::Result<impl Future<Output = ()> + Send + 'static> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    Ok(async move {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
    })
}

#[cfg(windows)]
fn shutdown_signal() -> io::Result<impl Future<Output = ()> + Send + 'static> {
    let mut interrupt = tokio::signal::windows::ctrl_c()?;
    Ok(async move {
        interrupt.recv().await;
    })
}
