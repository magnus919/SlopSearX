//! Execute a registered acquisition operation through the real offline search path.
use super::{
    acquisition,
    acquisition_archive::AcquisitionArchive,
    acquisition_cooldown::StageCooldown,
    acquisition_guard::{Endpoint, GuardedTransport, StageTimeBudget, StageTrafficBudget},
    configured_adapter, read_bounded,
    transport::{Engine, EngineReplay, MAX_BUNDLE_BYTES},
};
use serde::Deserialize;
use serde_json::{Value, json};
use ssx_application::{
    NoopSink,
    cache::RoutingIdentity,
    normalise_url,
    policy::{PolicyService, ScopeProposal, SearchPolicy},
    rate::RateStore,
    scope::{CatalogSnapshot, EngineCapability, ScopeResolver},
};
use ssx_domain::{SearchRequest, SearchResponse, storage};
use ssx_infra::{
    adapters::arxiv_expat::AtomPool,
    search::{EngineBinding, SearchConfig, SearchDependencies, SearchService, SystemSearchClock},
};
use std::{
    collections::BTreeMap, io::Write, num::NonZeroUsize, path::Path, sync::Arc, time::Duration,
};
use tokio::time::Instant;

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
pub(super) struct ExecutionControls<'a> {
    pub(super) window: Option<&'a StageTimeBudget>,
    pub(super) dispatch_deadline: Option<Instant>,
    pub(super) traffic: Option<&'a Arc<StageTrafficBudget>>,
    pub(super) archive: Option<&'a Arc<AcquisitionArchive>>,
    pub(super) cooldowns: Option<&'a Arc<StageCooldown>>,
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

struct SearchReceipt {
    response: Option<SearchResponse>,
    calls: Value,
    controls: Value,
    reasons: Vec<String>,
    stage_stop_reason: Option<&'static str>,
}

async fn search(
    operation: &Operation,
    schedule: &Value,
    replay: &Arc<EngineReplay>,
    parser: &AtomPool,
    execution: &ExecutionControls<'_>,
) -> Result<SearchReceipt, String> {
    let request_timeout = schedule["request_timeout_seconds"]
        .as_u64()
        .ok_or("invalid scheduled request timeout")?;
    let logical_timeout = schedule["logical_query_timeout_seconds"]
        .as_u64()
        .ok_or("invalid scheduled query timeout")?;
    let pacing = schedule["arxiv_physical_pacing_microseconds"]
        .as_u64()
        .ok_or("invalid scheduled arXiv pacing")?;
    let now = Instant::now();
    let mut operation_deadline = now + Duration::from_secs(logical_timeout);
    if let Some(dispatch_deadline) = execution.dispatch_deadline {
        operation_deadline = operation_deadline.min(dispatch_deadline);
    }
    let mut bindings = BTreeMap::new();
    let mut owned_http = Vec::new();
    let mut limits = Vec::new();
    for name in &operation.engines {
        let endpoint = Endpoint::registered(name)?;
        let engine = endpoint.engine;
        let base_url = endpoint.base_url;
        let limit = Arc::new(
            GuardedTransport::new(
                endpoint,
                replay.for_engine(engine),
                operation.engine_calls[name],
                if engine == Engine::Arxiv {
                    Duration::from_micros(pacing)
                } else {
                    Duration::ZERO
                },
                Duration::from_secs(request_timeout),
                operation_deadline,
            )
            .with_stage_window(execution.window.cloned())
            .with_stage_traffic(execution.traffic.cloned())
            .with_archive(execution.archive, &operation.operation_id),
        );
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
            cooldowns: execution
                .cooldowns
                .cloned()
                .map(|store| store as Arc<dyn RateStore>),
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
    let result = tokio::time::timeout_at(operation_deadline, service.search(proposal)).await;
    service.shutdown().await;

    let mut reasons = Vec::new();
    let search_failed = matches!(&result, Ok(Err(_)));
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
    let mut controls = BTreeMap::new();
    let mut authentication_failed = false;
    let mut transport_integrity_failed = false;
    for (name, limit) in limits {
        let state = limit.state.lock().expect("acquisition state mutex");
        authentication_failed |= state.authentication_failed;
        transport_integrity_failed |= state.transport_integrity_failed();
        if state.budget_denied != 0 {
            reasons.push(format!("engine_call_budget_exhausted:{name}"));
        }
        if state.stage_budget_denied != 0 {
            reasons.push(format!("stage_transport_budget_exhausted:{name}"));
        }
        if state.policy_denied != 0 {
            reasons.push(format!("engine_transport_guard_rejected:{name}"));
        }
        if let Some(cooldowns) = execution.cooldowns
            && let Some(observed) = &state.first_rate_limit
        {
            cooldowns.record(name, &operation.operation_id, observed.archive_slot);
        }
        controls.insert(name.to_owned(), json!(state.attempts));
        calls.insert(
            name,
            json!({
                "maximum": limit.max_requests, "admitted": state.admitted, "denied": state.budget_denied.saturating_add(state.stage_budget_denied).saturating_add(state.policy_denied),
            }),
        );
    }
    let stage_stop_reason = if transport_integrity_failed {
        Some("transport-integrity-or-budget-failure")
    } else if authentication_failed {
        Some("provider-authentication-failure")
    } else if search_failed
        || response.as_ref().is_some_and(|response| {
            response.engine_outcomes.iter().any(|outcome| {
                matches!(
                    outcome.status.as_str(),
                    "blocked" | "auth_required" | "error"
                )
            })
        })
    {
        Some("provider-security-or-integrity-failure")
    } else {
        None
    };
    Ok(SearchReceipt {
        response,
        calls: json!(calls),
        controls: json!(controls),
        reasons,
        stage_stop_reason,
    })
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
    pub(super) stage_stop_reason: Option<&'static str>,
}

fn operation_binding(operation: &Operation, schedule: &Value) -> Value {
    json!({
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
        "provider_requests": 0,
        "fresh_execution_authorized": false,
    })
}

pub(super) fn uninvoked(
    operation: &Operation,
    schedule: &Value,
    replay: &EngineReplay,
    reason: &'static str,
) -> OperationReceipt {
    let mut output = operation_binding(operation, schedule);
    let mut calls = BTreeMap::new();
    let mut controls = BTreeMap::new();
    for name in &operation.engines {
        calls.insert(
            name,
            json!({"maximum": operation.engine_calls[name], "admitted": 0, "denied": 0}),
        );
        controls.insert(name, json!([]));
    }
    output["invocation"] = json!("not_invoked");
    output["status"] = json!("inconclusive");
    output["pool_count"] = Value::Null;
    output["band_valid"] = Value::Null;
    output["target_found_at_rank1"] = Value::Null;
    output["canonical_response"] = Value::Null;
    output["engine_calls"] = json!(calls);
    output["physical_controls"] = json!(controls);
    output["failure_reasons"] = json!([reason]);
    output["replay"] = json!(replay.receipt());
    OperationReceipt {
        output,
        complete: false,
        stage_stop_reason: None,
    }
}

pub(super) async fn execute(
    operation: &Operation,
    schedule: &Value,
    replay: &Arc<EngineReplay>,
    parser: &AtomPool,
    execution: &ExecutionControls<'_>,
) -> Result<OperationReceipt, String> {
    let prior_cooldowns = execution
        .cooldowns
        .map(|store| store.prior_observations(&operation.engines))
        .unwrap_or_default();
    let SearchReceipt {
        response,
        calls,
        controls,
        mut reasons,
        stage_stop_reason,
    } = search(operation, schedule, replay, parser, execution).await?;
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
    let mut output = operation_binding(operation, schedule);
    output["pool_count"] = json!(pool_count);
    output["status"] = json!(if complete { "complete" } else { "inconclusive" });
    output["band_valid"] = json!(band_valid);
    output["target_found_at_rank1"] = json!(target_found);
    output["engine_calls"] = calls;
    output["physical_controls"] = controls;
    output["canonical_response"] = json!(response);
    output["failure_reasons"] = json!(reasons);
    output["replay"] = json!(replay_receipt);
    if !prior_cooldowns.is_empty() {
        output["prior_engine_cooldowns"] = json!(prior_cooldowns);
    }
    Ok(OperationReceipt {
        output,
        complete,
        stage_stop_reason,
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
    let result = execute(
        &operation,
        &schedule,
        &replay,
        &parser,
        &ExecutionControls::default(),
    )
    .await;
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
