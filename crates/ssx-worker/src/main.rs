//! Packaged durable native research worker.
use clap::{Parser, Subcommand};
use ssx_domain::{SavedSearchId, TenantId};
use ssx_infra::valkey::{
    Valkey, saved_census::SavedCensus, saved_report_census::SavedReportCensus,
};
use ssx_mcp::workflow_runtime;
use std::{
    collections::BTreeMap,
    future::Future,
    io,
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::timeout,
};

const READINESS_RESPONSE: &[u8; 6] = b"ready\n";

#[derive(Parser)]
#[command(version, about = "SlopSearX durable native workflow worker")]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Claim and execute provisioned durable research jobs.
    Research {
        /// Enable a startup and shutdown probe on a loopback address.
        #[arg(long, value_parser = readiness_address)]
        readiness_listen: Option<SocketAddr>,
    },
    /// Probe an initialized worker inside the same network namespace.
    CheckReadiness {
        #[arg(long, value_parser = readiness_address)]
        address: SocketAddr,
    },
    /// Read one bounded page of opaque saved-search state metadata.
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
    /// Read one bounded report/index page for an exact saved definition.
    SavedReports {
        #[arg(long)]
        tenant: String,
        #[arg(long)]
        definition_id: String,
        #[command(flatten)]
        options: SavedReportOptions,
    },
}

#[derive(clap::Args)]
struct SavedReportOptions {
    /// Report-key SCAN cursor (starts at zero); if JSON next_report_cursor is null, pass --report-scan-exhausted next call.
    #[arg(long)]
    report_cursor: Option<u64>,
    /// Mark report-key SCAN exhausted; omit --report-cursor.
    #[arg(long)]
    report_scan_exhausted: bool,
    /// Sorted-index offset (starts at zero); if JSON next_index_offset is null, pass --index-exhausted next call.
    #[arg(long)]
    index_offset: Option<u64>,
    /// Mark sorted-index paging exhausted; omit --index-offset.
    #[arg(long)]
    index_exhausted: bool,
    /// Requested size of each scan and index window, from 1 through 64.
    ///
    /// Valkey SCAN treats this as a hint. The response combines both windows.
    #[arg(long, default_value_t = 16)]
    count: usize,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let Args { command } = Args::parse();
    match command {
        Command::Research { readiness_listen } => research_worker(readiness_listen).await,
        Command::CheckReadiness { address } => check_readiness(address).await.map_err(Into::into),
        Command::InspectState {
            command: InspectStateCommand::SavedDefinitions { tenant, cursor },
        } => inspect_saved_definitions(&tenant, cursor).await,
        Command::InspectState {
            command:
                InspectStateCommand::SavedReports {
                    tenant,
                    definition_id,
                    options,
                },
        } => inspect_saved_reports(&tenant, &definition_id, options).await,
    }
}

async fn inspect_saved_definitions(
    tenant: &str,
    cursor: u64,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let tenant = TenantId::new(tenant).map_err(|_| "invalid --tenant")?;
    let store = operator_store()?;
    let page = SavedCensus::new(&store, tenant).page(cursor).await;
    // Close the owned handle on both successful and failed census reads.
    store.close().await;
    let page = page.map_err(|_| "saved definition census unavailable or malformed")?;
    let output =
        serde_json::to_string(&page).map_err(|_| "saved definition census serialization failed")?;
    println!("{output}");
    Ok(())
}

fn operator_store() -> Result<Valkey, Box<dyn std::error::Error + Send + Sync>> {
    let valkey_url = std::env::var("VALKEY_URL")
        .ok()
        .filter(|value| !value.is_empty())
        .ok_or("VALKEY_URL is required")?;
    Valkey::new(&valkey_url, Duration::from_secs(2)).map_err(|_| "invalid VALKEY_URL".into())
}

async fn inspect_saved_reports(
    tenant: &str,
    definition_id: &str,
    options: SavedReportOptions,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if !(1..=64).contains(&options.count)
        || (options.report_scan_exhausted && options.report_cursor.is_some())
        || (options.index_exhausted && options.index_offset.is_some())
    {
        return Err("invalid saved report census options".into());
    }
    let tenant = TenantId::new(tenant).map_err(|_| "invalid saved report census request")?;
    let definition_id =
        SavedSearchId::new(definition_id).map_err(|_| "invalid saved report census request")?;
    let report_cursor = if options.report_scan_exhausted {
        None
    } else {
        Some(options.report_cursor.unwrap_or(0))
    };
    let index_offset = if options.index_exhausted {
        None
    } else {
        Some(options.index_offset.unwrap_or(0))
    };
    if report_cursor.is_none() && index_offset.is_none() {
        return Err("at least one saved report cursor must remain active".into());
    }
    let store = operator_store()?;
    let page = SavedReportCensus::new(&store, tenant)
        .page(&definition_id, report_cursor, index_offset, options.count)
        .await;
    store.close().await;
    let page = page.map_err(|_| "saved report census unavailable or malformed")?;
    let output =
        serde_json::to_string(&page).map_err(|_| "saved report census serialization failed")?;
    println!("{output}");
    Ok(())
}

fn readiness_address(value: &str) -> Result<SocketAddr, &'static str> {
    let address: SocketAddr = value.parse().map_err(|_| "invalid readiness address")?;
    if !address.ip().is_loopback() || address.port() == 0 {
        return Err("readiness requires a loopback address with a nonzero port");
    }
    Ok(address)
}

async fn check_readiness(address: SocketAddr) -> io::Result<()> {
    timeout(Duration::from_secs(1), async {
        let mut stream = TcpStream::connect(address).await?;
        let mut response = [0; READINESS_RESPONSE.len()];
        stream.read_exact(&mut response).await?;
        if &response != READINESS_RESPONSE {
            return Err(io::Error::other("worker readiness response did not match"));
        }
        Ok(())
    })
    .await?
}

async fn serve_readiness(listener: TcpListener) -> io::Result<()> {
    loop {
        let (mut stream, _) = listener.accept().await?;
        // A stalled or disconnected probe cannot stop the worker.
        let _ = timeout(Duration::from_secs(1), stream.write_all(READINESS_RESPONSE)).await;
    }
}

async fn research_worker(
    readiness_listen: Option<SocketAddr>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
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
    let (registry, runtime, evidence_owner) =
        workflow_runtime::assemble(store.clone(), tenants, connected.clone(), &env).await?;

    // Start the sole lease-fenced pool only after runtime readiness and grant
    // checks succeed. No work is accepted by this process before this point.
    if let Err(error) = registry.start_research_worker().await {
        evidence_owner.stop_admission();
        let _ = runtime.shutdown().await;
        store.close().await;
        return Err(error);
    }
    let readiness = async {
        let listener = match readiness_listen {
            Some(address) => Some(TcpListener::bind(address).await?),
            None => None,
        };
        println!(
            "{}",
            serde_json::json!({"mode":"durable-research-worker","ready":true})
        );
        match listener {
            Some(listener) => tokio::select! {
                () = stop_signal => Ok(()),
                result = serve_readiness(listener) => result,
            },
            None => {
                stop_signal.await;
                Ok(())
            }
        }
    }
    .await;
    connected.store(false, Ordering::Relaxed);
    evidence_owner.stop_admission();
    registry.close().await;
    let runtime_shutdown = runtime.shutdown().await;
    store.close().await;
    readiness?;
    runtime_shutdown.map_err(io::Error::other)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readiness_address_rejects_non_loopback_and_ephemeral_ports() {
        assert!(readiness_address("127.0.0.1:8081").is_ok());
        assert!(readiness_address("[::1]:8081").is_ok());
        assert!(readiness_address("0.0.0.0:8081").is_err());
        assert!(readiness_address("[::]:8081").is_err());
        assert!(readiness_address("127.0.0.1:0").is_err());
    }

    #[tokio::test]
    async fn readiness_probe_requires_the_worker_response() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let unrelated = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            stream.write_all(b"other\n").await.unwrap();
        });
        assert!(check_readiness(address).await.is_err());
        unrelated.await.unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let worker = tokio::spawn(serve_readiness(listener));
        check_readiness(address).await.unwrap();
        worker.abort();
        assert!(worker.await.unwrap_err().is_cancelled());
    }
}
