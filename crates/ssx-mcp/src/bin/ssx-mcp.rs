//! Native direct MCP entry point for a provisioned OAuth resource server.
use ssx_domain::{
    TenantId,
    oauth::{OAuthSettings, OAuthTtls},
};
use ssx_infra::valkey::{Valkey, oauth::OAuthStore};
use ssx_mcp::{Result, oauth::OAuthEndpoints, workflow_http::WorkflowHttp};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

#[path = "installed_mcp/runtime.rs"]
mod runtime;

#[tokio::main]
async fn main() -> Result<()> {
    let env: BTreeMap<_, _> = std::env::vars().collect();
    let address: SocketAddr = format!(
        "{}:{}",
        env.get("MCP_HOST")
            .map(String::as_str)
            .unwrap_or("127.0.0.1"),
        env.get("MCP_PORT").map(String::as_str).unwrap_or("8000"),
    )
    .parse()
    .map_err(|_| "invalid MCP_HOST or MCP_PORT")?;
    let tenants = tenant_list(&env)?;
    let ttls = OAuthTtls::default();
    let settings = OAuthSettings::new(required(&env, "MCP_OAUTH_ISSUER_URL")?, ttls)?;
    let issuer = url::Url::parse(&settings.issuer_url)?;
    if !address.ip().is_loopback() || issuer.path() != "/" {
        return Err("use a loopback listener and a root OAuth issuer URL; terminate public TLS at the reverse proxy".into());
    }
    let store = Arc::new(
        Valkey::new(required(&env, "VALKEY_URL")?, Duration::from_secs(2))
            .map_err(|_| "invalid VALKEY_URL")?,
    );
    let authority = Arc::new(
        OAuthStore::new(
            store.clone(),
            required(&env, "MCP_NATIVE_OAUTH_AUTHORITY")?,
            ttls,
        )
        .map_err(|_| "invalid MCP_NATIVE_OAUTH_AUTHORITY")?,
    );
    let authority = OAuthEndpoints::new(authority, settings)
        .map_err(|_| "invalid MCP_OAUTH_ISSUER_URL")?
        .with_resource_tenants(tenants.clone());
    let listener = TcpListener::bind(address).await?;
    let connected = Arc::new(AtomicBool::new(true));
    let (registry, search, evidence_owner) =
        runtime::assemble(store.clone(), tenants, connected.clone(), &env).await?;
    let stop = CancellationToken::new();
    let host = match WorkflowHttp::start(listener, registry, authority, stop).await {
        Ok(host) => host,
        Err(error) => {
            evidence_owner.stop_admission();
            search.shutdown().await;
            return Err(error);
        }
    };
    println!(
        "{}",
        serde_json::json!({"address":host.address().to_string()})
    );
    let signal = observe_until_shutdown(&store, &connected).await;
    evidence_owner.stop_admission();
    let drained = host.shutdown().await;
    search.shutdown().await;
    signal?;
    drained
}

fn required<'a>(env: &'a BTreeMap<String, String>, key: &str) -> Result<&'a str> {
    env.get(key)
        .map(String::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("{key} is required").into())
}

fn tenant_list(env: &BTreeMap<String, String>) -> Result<BTreeSet<TenantId>> {
    let mut tenants = BTreeSet::new();
    for name in required(env, "MCP_NATIVE_TENANTS")?
        .split(',')
        .map(str::trim)
    {
        if !tenants.insert(TenantId::new(name)?) {
            return Err("duplicate MCP_NATIVE_TENANTS entry".into());
        }
    }
    if tenants.len() > 128 {
        return Err("MCP_NATIVE_TENANTS exceeds 128 entries".into());
    }
    Ok(tenants)
}

async fn observe_until_shutdown(store: &Valkey, connected: &AtomicBool) -> std::io::Result<()> {
    let signal = shutdown_signal();
    tokio::pin!(signal);
    let period = Duration::from_secs(10);
    let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            result = &mut signal => return result,
            _ = tick.tick() => connected.store(store.ping().await.is_ok(), Ordering::Relaxed),
        }
    }
}

async fn shutdown_signal() -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut terminate = signal(SignalKind::terminate())?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result,
            _ = terminate.recv() => Ok(()),
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await
}
