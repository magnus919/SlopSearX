//! Packaged durable native research worker.
use clap::{Parser, Subcommand};
use ssx_domain::TenantId;
use ssx_infra::valkey::{Valkey, saved_census::SavedCensus};
use ssx_mcp::workflow_runtime;
use std::{
    collections::BTreeMap,
    future::Future,
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

#[derive(Parser)]
#[command(about = "SlopSearX durable native workflow worker")]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Claim and execute provisioned durable research jobs.
    Research,
    /// Read one bounded page of opaque saved-search definition metadata.
    InspectState {
        #[command(subcommand)]
        command: InspectStateCommand,
    },
}

#[derive(Subcommand)]
enum InspectStateCommand {
    /// Read one page for exactly the supplied tenant.
    SavedDefinitions {
        #[arg(long)]
        tenant: String,
        #[arg(long, default_value_t = 0)]
        cursor: u64,
    },
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let Args { command } = Args::parse();
    match command {
        Command::Research => research_worker().await,
        Command::InspectState {
            command: InspectStateCommand::SavedDefinitions { tenant, cursor },
        } => inspect_saved_definitions(&tenant, cursor).await,
    }
}

async fn inspect_saved_definitions(
    tenant: &str,
    cursor: u64,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let tenant = TenantId::new(tenant).map_err(|_| "invalid --tenant")?;
    let valkey_url = std::env::var("VALKEY_URL")
        .ok()
        .filter(|value| !value.is_empty())
        .ok_or("VALKEY_URL is required")?;
    let store =
        Valkey::new(&valkey_url, Duration::from_secs(2)).map_err(|_| "invalid VALKEY_URL")?;
    let page = SavedCensus::new(&store, tenant).page(cursor).await;
    // Close the owned handle on both successful and failed census reads.
    store.close().await;
    let page = page.map_err(|_| "saved definition census unavailable or malformed")?;
    let output =
        serde_json::to_string(&page).map_err(|_| "saved definition census serialization failed")?;
    println!("{output}");
    Ok(())
}

async fn research_worker() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let env: BTreeMap<_, _> = std::env::vars().collect();
    let tenants = workflow_runtime::parse_tenants(&env)?;
    let valkey_url = env
        .get("VALKEY_URL")
        .filter(|value| !value.is_empty())
        .ok_or("VALKEY_URL is required")?;
    let store = Arc::new(
        Valkey::new(valkey_url, Duration::from_secs(2)).map_err(|_| "invalid VALKEY_URL")?,
    );
    store.ping().await.map_err(|_| "Valkey is unavailable")?;
    let stop_signal = shutdown_signal()?;
    let connected = Arc::new(AtomicBool::new(true));
    let (registry, search, evidence_owner) =
        workflow_runtime::assemble(store.clone(), tenants, connected.clone(), &env).await?;

    // Start the sole lease-fenced pool only after runtime readiness and grant
    // checks succeed. No work is accepted by this process before this point.
    if let Err(error) = registry.start_research_worker().await {
        evidence_owner.stop_admission();
        search.shutdown().await;
        store.close().await;
        return Err(error);
    }
    println!(
        "{}",
        serde_json::json!({"mode":"durable-research-worker","ready":true})
    );
    stop_signal.await;
    connected.store(false, Ordering::Relaxed);
    evidence_owner.stop_admission();
    registry.close().await;
    search.shutdown().await;
    store.close().await;
    Ok(())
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
