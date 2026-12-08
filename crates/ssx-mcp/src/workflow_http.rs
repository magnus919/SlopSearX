//! Streamable HTTP listener for the assembled native workflow registry.
use crate::{
    Result,
    harness::{Host, http_router_for_with_session_limits},
    oauth::OAuthEndpoints,
    output_limits::OutputLimits,
    research_planning::PlanningRegistry,
};
use std::net::SocketAddr;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

/// Owns the network listener and workflow workers. The caller owns shared
/// search and Valkey services and can close them after this listener drains.
pub struct WorkflowHttp {
    host: Host,
    registry: PlanningRegistry,
    saved_scheduler: Option<tokio::task::JoinHandle<()>>,
}

impl WorkflowHttp {
    /// Serve the catalog belonging to this registry on the bound listener.
    /// The OAuth authority provisions audience-bound tokens separately from this resource server.
    pub async fn start(
        listener: TcpListener,
        registry: PlanningRegistry,
        authority: OAuthEndpoints,
        shutdown: CancellationToken,
    ) -> Result<Self> {
        Self::start_with_session_mode(listener, registry, authority, shutdown, false).await
    }

    /// Keep authenticated Streamable HTTP sessions in this process when enabled.
    pub async fn start_with_session_mode(
        listener: TcpListener,
        registry: PlanningRegistry,
        authority: OAuthEndpoints,
        shutdown: CancellationToken,
        stateful: bool,
    ) -> Result<Self> {
        let router = http_router_for_with_session_limits(
            registry.clone(),
            registry.runtime_catalogs(),
            shutdown.clone(),
            OutputLimits::new(32 * 1024 * 1024)?,
            stateful,
        )
        .map(|router| authority.mount_resource(router));
        registry.start_dossier_worker().await;
        registry.start_staged_worker().await;
        let host = match Host::start_on(listener, router, shutdown.clone()) {
            Ok(host) => host,
            Err(error) => {
                registry.close().await;
                return Err(error);
            }
        };
        let saved_scheduler = registry.spawn_saved_scheduler(shutdown);
        Ok(Self {
            host,
            registry,
            saved_scheduler,
        })
    }

    pub fn address(&self) -> SocketAddr {
        self.host.address
    }

    pub async fn shutdown(self) -> Result<()> {
        let (host, ()) = tokio::join!(self.host.shutdown(), self.registry.close());
        if let Some(scheduler) = self.saved_scheduler {
            scheduler.await?;
        }
        host
    }
}
