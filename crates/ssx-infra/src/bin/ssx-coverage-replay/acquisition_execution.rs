//! Execute a registered acquisition operation through the real offline search path.
use super::{
    acquisition, configured_adapter, read_bounded,
    transport::{Engine, EngineReplay, MAX_BUNDLE_BYTES},
};
use serde::Deserialize;
use serde_json::{Value, json};
use ssx_application::{
    NoopSink,
    cache::RoutingIdentity,
    normalise_url,
    policy::{PolicyService, ScopeProposal, SearchPolicy},
    scope::{CatalogSnapshot, EngineCapability, ScopeResolver},
};
use ssx_domain::{SearchRequest, SearchResponse, storage};
use ssx_infra::{
    adapters::arxiv_expat::AtomPool,
    http::{Error, ExchangeFuture, Request, Transport},
    search::{EngineBinding, SearchConfig, SearchDependencies, SearchService, SystemSearchClock},
};
use std::{
    collections::BTreeMap, io::Write, num::NonZeroUsize, path::Path, sync::Arc, time::Duration,
};
use tokio::{sync::Mutex, time::Instant};

#[derive(Deserialize)]
pub(super) struct Operation {
    pub(super) operation_id: String,
    kind: String,
    query: String,
    engines: Vec<String>,
    band: Option<String>,
    target_url: Option<String>,
    engine_calls: BTreeMap<String, u8>,
}

#[derive(Default)]
struct DispatchState {
    admitted: u8,
    denied: u8,
    last_dispatch: Option<Instant>,
}

struct LimitedTransport {
    inner: Arc<dyn Transport>,
    max_requests: u8,
    pacing: Duration,
    state: Mutex<DispatchState>,
}

impl Transport for LimitedTransport {
    fn exchange(&self, request: Request) -> ExchangeFuture<'_> {
        Box::pin(async move {
            let mut state = self.state.lock().await;
            if state.admitted >= self.max_requests {
                state.denied = state.denied.saturating_add(1);
                return Err(Error::RequestLimit);
            }
            if let Some(previous) = state.last_dispatch
                && !self.pacing.is_zero()
            {
                tokio::time::sleep_until(previous + self.pacing).await;
            }
            state.last_dispatch = Some(Instant::now());
            state.admitted += 1;
            self.inner.exchange(request).await
        })
    }
}

fn engine_source(name: &str) -> Result<(Engine, &'static str), String> {
    Ok(match name {
        "github" => (Engine::Github, "https://api.github.com"),
        "arxiv" => (Engine::Arxiv, "https://export.arxiv.org/api/query"),
        "openalex" => (Engine::Openalex, "https://api.openalex.org"),
        "wikipedia" => (Engine::Wikipedia, "https://en.wikipedia.org/w/api.php"),
        _ => return Err("unsupported registered acquisition engine".into()),
    })
}

fn capability(name: &str) -> EngineCapability {
    EngineCapability {
        name: name.into(),
        enabled: true,
        active: true,
        available: true,
        categories: vec!["reference".into()],
        media_types: vec![],
        auth_ready: true,
        circuit_open: false,
        cost_class: "free".into(),
        health_status: "unknown".into(),
        health_stale: true,
        enforced_filters: BTreeMap::new(),
    }
}

async fn search(
    operation: &Operation,
    schedule: &Value,
    replay: &Arc<EngineReplay>,
    parser: &AtomPool,
) -> Result<(Option<SearchResponse>, Value, Vec<String>), String> {
    let request_timeout = schedule["request_timeout_seconds"]
        .as_u64()
        .ok_or("invalid scheduled request timeout")?;
    let logical_timeout = schedule["logical_query_timeout_seconds"]
        .as_u64()
        .ok_or("invalid scheduled query timeout")?;
    let pacing = schedule["arxiv_physical_pacing_microseconds"]
        .as_u64()
        .ok_or("invalid scheduled arXiv pacing")?;
    let mut bindings = BTreeMap::new();
    let mut owned_http = Vec::new();
    let mut limits = Vec::new();
    for name in &operation.engines {
        let (engine, base_url) = engine_source(name)?;
        let limit = Arc::new(LimitedTransport {
            inner: replay.for_engine(engine),
            max_requests: operation.engine_calls[name],
            pacing: if engine == Engine::Arxiv {
                Duration::from_micros(pacing)
            } else {
                Duration::ZERO
            },
            state: Mutex::new(DispatchState::default()),
        });
        let (adapter, http) = configured_adapter(
            engine,
            base_url.into(),
            20,
            Some(request_timeout * 1000),
            limit.clone(),
            parser,
        )?;
        owned_http.push(http);
        bindings.insert(
            name.clone(),
            EngineBinding {
                engine: Arc::from(adapter),
                generation: "coverage-acquisition-operation-replay/1".into(),
                timeout: Duration::from_secs(request_timeout),
                scrape: false,
            },
        );
        limits.push((name, limit));
    }

    let policy = PolicyService {
        policy: SearchPolicy::default(),
        catalog: CatalogSnapshot::new(
            operation
                .engines
                .iter()
                .map(|name| capability(name))
                .collect(),
        )?,
        resolver: ScopeResolver {
            catalog_routing: false,
            ..Default::default()
        },
    };
    let routing_identity = RoutingIdentity {
        catalog: None,
        sensitive: policy.policy.sensitive_engines.clone(),
        tier1: policy.resolver.tier1.clone(),
        budget: None,
        ranking_strategy: "presence".into(),
        work_group_version: "scholarly-work-v3".into(),
        rerank_identity: None,
        routing_extension: None,
    };
    let service = SearchService::new(
        SearchConfig::default(),
        SearchDependencies {
            policy,
            engines: bindings,
            routing_identity,
            cache: None,
            client_admission: None,
            suggestions: None,
            jev: None,
            routing_cache: None,
            metrics: Arc::new(NoopSink),
            supervisor: Arc::new(NoopSink),
            audit: Arc::new(NoopSink),
            cooldowns: None,
            owned_http,
            owned_stores: vec![],
            clock: Arc::new(SystemSearchClock),
            reranker: None,
        },
    )
    .map_err(|error| format!("cannot start native acquisition search: {error:?}"))?;
    let proposal = ScopeProposal::generic(SearchRequest {
        query: operation.query.clone(),
        categories: Some(vec!["reference".into()]),
        engines: Some(operation.engines.clone()),
        freshness: "prefer_fresh".into(),
        interactive_timeout_ms: Some(logical_timeout * 1000),
        generate_suggestions: false,
        ..Default::default()
    });
    let result = tokio::time::timeout(
        Duration::from_secs(logical_timeout),
        service.search(proposal),
    )
    .await;
    service.shutdown().await;

    let mut reasons = Vec::new();
    let response = match result {
        Ok(Ok(response)) => Some(response),
        Ok(Err(_)) => {
            reasons.push("search_exception".into());
            None
        }
        Err(_) => {
            reasons.push("logical_query_timeout".into());
            None
        }
    };
    let mut calls = BTreeMap::new();
    for (name, limit) in limits {
        let state = limit.state.lock().await;
        if state.denied != 0 {
            reasons.push(format!("engine_call_budget_exhausted:{name}"));
        }
        calls.insert(
            name,
            json!({
                "maximum": limit.max_requests, "admitted": state.admitted, "denied": state.denied,
            }),
        );
    }
    Ok((response, json!(calls), reasons))
}

fn disposition(
    operation: &Operation,
    response: Option<&SearchResponse>,
    reasons: &mut Vec<String>,
) -> (Option<bool>, Option<bool>) {
    if let Some(response) = response {
        if response.scope.selected_engines != operation.engines {
            reasons.push("scope_mismatch".into());
        }
        if response.ranking_explanation != "tier_then_cross_engine_presence" {
            reasons.push("unexpected_ranking_path".into());
        }
        if response.deadline_exceeded {
            reasons.push("search_deadline_exceeded".into());
        }
        for engine in &response.engine_outcomes {
            if engine.status != "ok" {
                reasons.push(format!(
                    "engine_failure:{}:{}",
                    engine.engine, engine.status
                ));
            }
        }
    }
    if let Some(band) = &operation.band {
        let count = response.map(|result| result.results.len());
        let valid = match (band.as_str(), count) {
            ("research_le_40", Some(count)) => (1..=40).contains(&count),
            ("research_41_80", Some(count)) => (41..=80).contains(&count),
            _ => false,
        };
        if !valid {
            reasons.push("natural_pool_band_mismatch".into());
        }
        if count.is_some_and(|count| count > 80) {
            reasons.push("natural_pool_overflow".into());
        }
        (Some(valid), None)
    } else {
        let rank1 = response.and_then(|result| result.results.first());
        let matched = rank1
            .zip(operation.target_url.as_deref())
            .is_some_and(|(result, target)| normalise_url(&result.url) == normalise_url(target));
        if !matched {
            reasons.push("exact_target_not_rank1".into());
        }
        (None, Some(matched))
    }
}

pub(super) fn read_schedule(
    manifest: &Path,
    manifest_pin: &str,
    plan: &Path,
) -> Result<Value, String> {
    acquisition::prepare(
        &read_bounded(manifest, ssx_json::MAX_JSON_BYTES)?,
        manifest_pin,
        &read_bounded(plan, ssx_json::MAX_JSON_BYTES)?,
    )
}

pub(super) fn open_parser() -> Result<AtomPool, String> {
    let helper = std::env::current_exe()
        .map_err(|error| error.to_string())?
        .with_file_name(format!("ssx-atom-parser{}", std::env::consts::EXE_SUFFIX));
    AtomPool::new(helper, NonZeroUsize::MIN).map_err(|error| error.to_string())
}

pub(super) struct OperationReceipt {
    pub(super) output: Value,
    pub(super) complete: bool,
    pub(super) admitted_requests: u64,
}

pub(super) async fn execute(
    operation: &Operation,
    schedule: &Value,
    replay: &Arc<EngineReplay>,
    parser: &AtomPool,
) -> Result<OperationReceipt, String> {
    let (response, calls, mut reasons) = search(operation, schedule, replay, parser).await?;
    let (band_valid, target_found) = disposition(operation, response.as_ref(), &mut reasons);
    let replay_receipt = replay.receipt();
    if replay_receipt.denied_requests != 0 {
        reasons.push("replay_request_denied".into());
    }
    if !replay_receipt.unused_scenario_ids.is_empty() {
        reasons.push("replay_scenario_unused".into());
    }
    let pool_count = response.as_ref().map(|response| response.results.len());
    let response = response
        .as_ref()
        .map(storage::encode_response)
        .transpose()
        .map_err(|error| error.to_string())?;
    let complete = reasons.is_empty();
    let admitted_requests = calls
        .as_object()
        .into_iter()
        .flat_map(|engines| engines.values())
        .filter_map(|engine| engine["admitted"].as_u64())
        .sum();
    let output = json!({
        "schema": "slopsearx-coverage-acquisition-operation-replay/1",
        "stage": schedule["stage"],
        "stage_uuid": schedule["stage_uuid"],
        "source_revision": schedule["source_revision"],
        "manifest_sha256": schedule["manifest_sha256"],
        "acquisition_plan_sha256": schedule["acquisition_plan_sha256"],
        "execution_profile": schedule["execution_profile"],
        "operation_id": operation.operation_id,
        "kind": operation.kind,
        "query": operation.query,
        "engines": operation.engines,
        "band": operation.band,
        "target_url": operation.target_url,
        "pool_count": pool_count,
        "status": if complete { "complete" } else { "inconclusive" },
        "band_valid": band_valid,
        "target_found_at_rank1": target_found,
        "engine_calls": calls,
        "canonical_response": response,
        "failure_reasons": reasons,
        "provider_requests": 0,
        "fresh_execution_authorized": false,
        "replay": replay_receipt,
    });
    Ok(OperationReceipt {
        output,
        complete,
        admitted_requests,
    })
}

pub(super) async fn cli(
    manifest: &Path,
    manifest_pin: &str,
    plan: &Path,
    id: &str,
    bundle: &Path,
    bundle_pin: &str,
) -> Result<(), String> {
    let schedule = read_schedule(manifest, manifest_pin, plan)?;
    let input = schedule["operations"]
        .as_array()
        .and_then(|operations| {
            operations
                .iter()
                .find(|operation| operation["operation_id"] == id)
        })
        .ok_or("operation is not in the registered schedule")?;
    let operation: Operation = serde_json::from_value(input.clone())
        .map_err(|_| "invalid prepared acquisition operation")?;
    let replay = Arc::new(EngineReplay::from_bytes(
        &read_bounded(bundle, MAX_BUNDLE_BYTES)?,
        bundle_pin,
    )?);
    let parser = open_parser()?;
    let result = execute(&operation, &schedule, &replay, &parser).await;
    parser.shutdown().await.map_err(|error| error.to_string())?;
    let receipt = result?;
    let mut stdout = std::io::stdout().lock();
    serde_json::to_writer(&mut stdout, &receipt.output).map_err(|error| error.to_string())?;
    stdout.write_all(b"\n").map_err(|error| error.to_string())?;
    if receipt.complete {
        Ok(())
    } else {
        Err("acquisition operation replay inconclusive".into())
    }
}
