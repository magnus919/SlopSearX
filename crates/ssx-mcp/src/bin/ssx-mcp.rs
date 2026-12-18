//! Native direct MCP entry point for a provisioned OAuth resource server.
use ssx_domain::oauth::{OAuthSettings, OAuthTtls};
use ssx_infra::valkey::{Valkey, oauth::OAuthStore};
use ssx_mcp::{Result, oauth::OAuthEndpoints, workflow_http::WorkflowHttp, workflow_runtime};
use std::{
    collections::BTreeMap,
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|arg| arg == "--version") && args.next().is_none() {
        println!("ssx-mcp {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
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
    let stateful = match env.get("MCP_NATIVE_HTTP_SESSION_MODE").map(String::as_str) {
        None | Some("stateless") => false,
        Some("stateful") => true,
        Some(_) => return Err("MCP_NATIVE_HTTP_SESSION_MODE must be stateless or stateful".into()),
    };
    let legacy_sse = match env.get("MCP_NATIVE_LEGACY_SSE").map(String::as_str) {
        None | Some("0") => false,
        Some("1") => true,
        Some(_) => return Err("MCP_NATIVE_LEGACY_SSE must be 0 or 1".into()),
    };
    let tenants = workflow_runtime::parse_tenants(&env)?;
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
    let (registry, runtime, evidence_owner) =
        workflow_runtime::assemble(store.clone(), tenants, connected.clone(), &env).await?;
    let stop = CancellationToken::new();
    let host = match WorkflowHttp::start_with_transport_modes(
        listener, registry, authority, stop, stateful, legacy_sse,
    )
    .await
    {
        Ok(host) => host,
        Err(error) => {
            evidence_owner.stop_admission();
            let _ = runtime.shutdown().await;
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
    let runtime_shutdown = runtime.shutdown().await;
    signal?;
    drained?;
    runtime_shutdown.map_err(std::io::Error::other)?;
    Ok(())
}

fn required<'a>(env: &'a BTreeMap<String, String>, key: &str) -> Result<&'a str> {
    env.get(key)
        .map(String::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("{key} is required").into())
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
