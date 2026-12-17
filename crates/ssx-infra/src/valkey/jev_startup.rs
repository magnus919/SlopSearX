//! Optional Jev startup shared by packaged search and the F12 regression.
use crate::{
    http::Cancellation,
    jev::{JevConfig, JevRouter},
    rerank::{self, HostReranker, JevReranker, NoopUsage},
    search::RerankStage,
};
use ssx_registry::Registry;
use std::sync::Arc;

pub(super) async fn prepare_jev(
    routing: Option<JevConfig>,
    reranking: Option<rerank::JevConfig>,
    registry: &Registry,
    deadline: tokio::time::Instant,
) -> (Option<JevRouter>, Option<Arc<dyn RerankStage>>) {
    let jev = if let Some(routing) = routing {
        match JevRouter::new_ready(routing, registry.clone(), deadline, Cancellation::default())
            .await
        {
            Ok((router, _)) => Some(router),
            Err(error) => {
                // The required outbound client is already ready. Do not publish
                // partially enabled Jev or retain its distinct cache identity.
                eprintln!("Optional Jev disabled after startup HTTP preparation failed: {error:?}");
                return (None, None);
            }
        }
    } else {
        None
    };
    let reranker = reranking.map(|reranking| {
        let provider = Arc::new(JevReranker::new(reranking, Arc::new(NoopUsage)));
        Arc::new(HostReranker::new(provider)) as Arc<dyn RerankStage>
    });
    (jev, reranker)
}
