//! Queue research from an authorized, retained staged search.
use super::{BrowserWorkflows, Evidence, Kind, Retained, hex, research_error, valid_id};
use crate::{
    research_planning::{AdaptiveResearch, PlanningError},
    research_runner::RunnerConfig,
    search::{SearchConfig, SearchDependencies, SearchService, SystemSearchClock},
    valkey::{
        research::{NATIVE_RESEARCH_CEILINGS, ResearchStore},
        saved::SavedStore,
    },
};
use sha2::{Digest, Sha256};
use ssx_application::{
    NoopSink, browser_identity::BrowserMutation, cache::RoutingIdentity, scope::CatalogSnapshot,
};
use ssx_domain::{
    ArtifactKind, ArtifactRef, StagedSearchId, TenantId, WallClockTimestamp,
    browser_identity::{BrowserContext, BrowserError},
};
use ssx_json::json;
use std::{collections::BTreeMap, num::NonZeroU64, sync::Arc, time::Duration};

impl BrowserWorkflows {
    pub(super) fn can_compose(&self, context: &BrowserContext) -> bool {
        context.grants.contains("workflow.read")
            && context.grants.contains("workflow.compose")
            && self.kind_granted(Kind::StagedSearch)
            && self.kind_granted(Kind::Research)
    }

    pub(super) async fn compose(
        &self,
        context: &BrowserContext,
        command: BrowserMutation<'_>,
    ) -> Result<(), BrowserError> {
        if !self.can_compose(context) || !valid_id(command.id) {
            return Err(BrowserError::Missing);
        }
        let tenant = TenantId::new(&context.tenant_id).map_err(|_| BrowserError::Missing)?;
        let id = StagedSearchId::new(command.id).map_err(|_| BrowserError::Missing)?;
        let now = SavedStore::new(self.store.clone(), tenant.clone())
            .now()
            .await
            .map_err(super::browser_error)?;
        let now = WallClockTimestamp::new(now).map_err(|_| BrowserError::Unavailable)?;
        let jobs = ResearchStore::new(self.store.clone(), tenant.clone());
        let staged = jobs
            .browser_staged_source(&id, now)
            .await
            .map_err(research_error)?;
        let row = Retained::Staged(staged.record.clone());
        if !self.permitted(&row, now) {
            return Err(BrowserError::Missing);
        }
        let evidence = Evidence::new(self, &tenant);
        evidence.validate_source(&row).await?;
        let fence = jobs
            .browser_composition_fence(staged, command.revision, now)
            .await
            .map_err(research_error)?;
        let source = ArtifactRef::new(ArtifactKind::StagedSearch, id.as_str())
            .map_err(|_| BrowserError::Missing)?;
        let field = |name| {
            command
                .fields
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.as_str())
        };
        let args = json!({
            "source": source.to_value(),
            "question": field("question").unwrap_or_default(),
            "strategy": field("strategy").unwrap_or("triangulate"),
            "idempotency_key": compose_key(context, command.idempotency),
        });
        let sources = evidence.sources();
        let planner = AdaptiveResearch::new(
            jobs,
            self.compose_policy()?,
            sources.snapshots.clone(),
            RunnerConfig {
                owner: "workflow-console-admission".into(),
                lease_seconds: NonZeroU64::new(30).unwrap(),
                poll_interval: Duration::from_secs(1),
                workers: NonZeroU64::new(1).unwrap(),
                ceilings: NATIVE_RESEARCH_CEILINGS,
            },
            self.search_policy.policy.max_query_length,
        )
        .map_err(|_| BrowserError::Unavailable)?;
        planner
            .admit_browser_composed(tenant, &args, sources, &fence, &|job| {
                self.permitted_research(job)
            })
            .await
            .map_err(compose_error)?;
        Ok(())
    }

    fn compose_policy(&self) -> Result<SearchService, BrowserError> {
        let mut policy = self.search_policy.clone();
        policy.catalog = CatalogSnapshot::new(
            policy
                .catalog
                .engines()
                .iter()
                .filter(|engine| engine.enabled && engine.active && engine.auth_ready)
                .cloned()
                .collect(),
        )
        .map_err(|_| BrowserError::Unavailable)?;
        // Admission uses the native planner's policy-only methods. This
        // listener does not construct adapters or execute a worker turn.
        SearchService::new(
            SearchConfig::default(),
            SearchDependencies {
                routing_identity: RoutingIdentity {
                    catalog: None,
                    sensitive: policy.policy.sensitive_engines.clone(),
                    tier1: policy.resolver.tier1.clone(),
                    budget: None,
                    ranking_strategy: "presence".into(),
                    work_group_version: "scholarly-work-v3".into(),
                    rerank_identity: None,
                    routing_extension: None,
                },
                policy,
                engines: BTreeMap::new(),
                cache: None,
                client_admission: None,
                suggestions: None,
                jev: None,
                routing_cache: None,
                metrics: Arc::new(NoopSink),
                supervisor: Arc::new(NoopSink),
                audit: Arc::new(NoopSink),
                cooldowns: None,
                owned_http: vec![],
                owned_stores: vec![],
                clock: Arc::new(SystemSearchClock),
                reranker: None,
            },
        )
        .map_err(|_| BrowserError::Unavailable)
    }
}

fn compose_key(context: &BrowserContext, nonce: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(b"workflow-console-compose-v1");
    for field in [&context.tenant_id[..], &context.principal_id, nonce] {
        hash.update((field.len() as u64).to_be_bytes());
        hash.update(field.as_bytes());
    }
    format!("browser-compose-v1-{}", hex(&hash.finalize()))
}

fn compose_error(error: PlanningError) -> BrowserError {
    match error.code {
        "source_not_found"
        | "source_expired"
        | "source_policy_denied"
        | "source_malformed"
        | "tool_disabled" => BrowserError::Missing,
        "source_unavailable" | "store_unavailable" => BrowserError::Unavailable,
        _ => BrowserError::Conflict,
    }
}
