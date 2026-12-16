//! Separate opt-in TLS listener for the first protected saved-search console slice.
use ssx_application::policy::{PolicyService, SearchPolicy};
use ssx_config::{browser_identity::BrowserConfig, load_config_with};
use ssx_domain::{
    WallClockTimestamp,
    browser_identity::{BrowserError, BrowserSecret},
};
use ssx_http::browser_identity::{BrowserRuntime, browser_tls_config, serve_workflow_console};
use ssx_infra::{
    browser_identity::{
        BrowserAuthority, BrowserAuthorityConfig, BrowserKeys, OidcSettings, SavedBrowserWorkflows,
        StaticBrowserDirectory,
    },
    saved_events::{EventPublisher, StaticEventAuthority, observations::NoopEventObserver},
    valkey::{Valkey, browser_identity::BrowserStore, search_runtime::CONFIGURED_SEARCH_ENGINES},
};
use ssx_registry::Registry;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::Read as _,
    net::SocketAddr,
    path::Path,
    sync::Arc,
    time::Duration,
};
use tokio::net::TcpListener;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn bounded_file(name: &str, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(name)?.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err("workflow configuration file is too large".into());
    }
    Ok(bytes)
}

fn secret(value: &ssx_config::Secret) -> std::result::Result<BrowserSecret, BrowserError> {
    BrowserSecret::new(value.expose().ok_or(BrowserError::InvalidInput)?.into())
}

fn tls_files(env: &BTreeMap<String, String>) -> Result<(Vec<u8>, Vec<u8>)> {
    let path = |key| {
        env.get(key)
            .filter(|value| !value.is_empty())
            .map(String::as_str)
    };
    let cert_bytes = bounded_file(
        path("SLOPSEARX_PORTAL_TLS_CERT_FILE")
            .ok_or("workflow TLS certificate file is required")?,
        262_144,
    )?;
    let key_bytes = bounded_file(
        path("SLOPSEARX_PORTAL_TLS_KEY_FILE").ok_or("workflow TLS key file is required")?,
        262_144,
    )?;
    Ok((cert_bytes, key_bytes))
}

fn enabled(env: &BTreeMap<String, String>, name: &str) -> bool {
    env.get(name).is_some_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes"
        )
    })
}

fn workflow_service(
    store: Arc<Valkey>,
    env: &BTreeMap<String, String>,
) -> Result<SavedBrowserWorkflows> {
    let config = load_config_with(env.get("SLOPSEARX_CONFIG").map(Path::new), env)?;
    let registry = Registry::builtins()?;
    // Project the same configured memberships as the native workflow runtime,
    // without constructing any engine factories or acquisition clients here.
    let mut active = BTreeSet::new();
    for name in env
        .get("MCP_NATIVE_ENGINES")
        .map_or("wikipedia", String::as_str)
        .split(',')
        .map(str::trim)
    {
        if !CONFIGURED_SEARCH_ENGINES.contains(&name)
            || !active.insert(name.to_owned())
            || config
                .engines
                .get(name)
                .is_some_and(|engine| !engine.enabled)
        {
            return Err("invalid native workflow engine membership".into());
        }
    }
    let mut config = config;
    for descriptor in registry.descriptors() {
        if !active.contains(&descriptor.name) {
            config
                .engines
                .entry(descriptor.name.clone())
                .or_default()
                .enabled = false;
        }
    }
    let catalog = ssx_server::project_catalog(
        &config,
        &registry,
        &active,
        &BTreeMap::new(),
        WallClockTimestamp::new(0.0)?,
        60.0,
    )?;
    let saved_granted = enabled(env, "MCP_GRANT_SAVED_SEARCHES");
    let mut policy = SearchPolicy::default();
    if saved_granted {
        policy.grants.insert("saved_searches".into());
    }
    // Browser membership never provides the separate operator engine grant.
    policy.sensitive_allowed = enabled(env, "MCP_TARGETED_SENSITIVE_ALLOWED");
    let resolver = ssx_server::project_resolver(&config, env)?;
    let policy = PolicyService {
        policy,
        catalog,
        resolver,
    };
    let auth_configured = policy
        .catalog
        .engines()
        .iter()
        .map(|engine| {
            (
                engine.name.clone(),
                config
                    .engines
                    .get(&engine.name)
                    .is_some_and(|entry| entry.api_key.is_configured()),
            )
        })
        .collect();
    let publisher = EventPublisher {
        authority: Arc::new(StaticEventAuthority {
            search: policy.clone(),
            saved_granted,
            events_granted: enabled(env, "MCP_GRANT_SAVED_SEARCH_EVENTS"),
        }),
        limits: Default::default(),
        observer: Arc::new(NoopEventObserver),
    };
    Ok(SavedBrowserWorkflows::new(
        store,
        policy,
        auth_configured,
        publisher,
    ))
}

pub async fn serve(listen: SocketAddr, allow_non_loopback: bool) -> Result<()> {
    if !listen.ip().is_loopback() && !allow_non_loopback {
        return Err("a non-loopback workflow listener requires --allow-non-loopback".into());
    }
    let env: BTreeMap<_, _> = std::env::vars().collect();
    let browser = BrowserConfig::load(&env)
        .map_err(|_| "invalid workflow browser configuration")?
        .ok_or("the workflow console requires SLOPSEARX_WORKFLOW_PORTAL_ENABLED")?;
    if browser
        .mutations
        .iter()
        .any(|action| action != "workflow.saved.control")
    {
        return Err("this workflow console implements saved-search controls only".into());
    }
    let (certificates, key_file) = tls_files(&env)?;
    let tls = browser_tls_config(&certificates, &key_file)
        .map_err(|_| "invalid workflow TLS material")?;
    let principals = browser
        .directory(&bounded_file(&browser.membership_path, 1_048_576)?)
        .map_err(|_| "invalid workflow membership directory")?;
    let directory = StaticBrowserDirectory::new(principals)
        .map_err(|_| "invalid workflow membership directory")?;
    let client_secret =
        secret(&browser.client_secret).map_err(|_| "invalid workflow OIDC client secret")?;
    let settings = OidcSettings::new(
        browser.issuer,
        browser.client_id,
        client_secret,
        format!("{}/auth/callback", browser.external_origin),
    )
    .map_err(|_| "invalid workflow OIDC settings")?;
    let key = secret(&browser.session_key).map_err(|_| "invalid workflow session key")?;
    let previous = browser
        .previous_session_key
        .expose()
        .map(|value| {
            BrowserSecret::new(value.into())
                .map(|secret| (secret, browser.previous_key_drain_seconds))
        })
        .transpose()
        .map_err(|_| "invalid workflow previous session key")?;
    let keys = BrowserKeys::new(key, previous).map_err(|_| "invalid workflow session keys")?;
    let audit = keys.audit_key().map_err(|_| "invalid workflow audit key")?;
    let url = env
        .get("VALKEY_URL")
        .filter(|url| !url.is_empty())
        .ok_or("VALKEY_URL is required for workflows")?;
    let store =
        Arc::new(Valkey::new(url, Duration::from_secs(2)).map_err(|_| "invalid VALKEY_URL")?);
    store.ping().await.map_err(|_| "Valkey is unavailable")?;
    let identity = BrowserAuthority::new(
        BrowserStore::new(store.clone()),
        Arc::new(directory),
        BrowserAuthorityConfig::new(settings, keys, audit, Vec::new()),
    )
    .await
    .map_err(|_| "workflow identity authority unavailable")?;
    let service = workflow_service(store, &env)?;
    let runtime = BrowserRuntime::new(
        Arc::new(identity),
        Arc::new(service),
        &browser.external_origin,
        browser.actions,
        browser.mutations,
        false,
    )
    .map_err(|_| "invalid workflow runtime")?;
    let listener = TcpListener::bind(listen).await?;
    let address = listener.local_addr()?;
    println!(
        "{}",
        serde_json::json!({"address":address.to_string(),"mode":"workflow-console"})
    );
    serve_workflow_console(listener, tls, runtime, async {
        let _ = tokio::signal::ctrl_c().await;
    })
    .await?;
    Ok(())
}
