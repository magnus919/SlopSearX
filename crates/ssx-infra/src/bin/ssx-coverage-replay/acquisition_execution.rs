//! Execute a registered acquisition operation through the native search service.
#[cfg(all(unix, any(target_os = "linux", test)))]
use super::acquisition_guard::LiveCapture;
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

#[derive(Clone, Copy)]
enum AcquisitionIo<'a> {
    Replay(&'a Arc<EngineReplay>),
    #[cfg(all(unix, any(target_os = "linux", test)))]
    Live(&'a Arc<LiveCapture>),
}

async fn search(
    operation: &Operation,
    schedule: &Value,
    io: AcquisitionIo<'_>,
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
        let max_requests = operation.engine_calls[name];
        let pacing = if engine == Engine::Arxiv {
            Duration::from_micros(pacing)
        } else {
            Duration::ZERO
        };
        let request_duration = Duration::from_secs(request_timeout);
        let (limit, generation) = match io {
            AcquisitionIo::Replay(replay) => (
                GuardedTransport::new(
                    endpoint,
                    replay.for_engine(engine),
                    max_requests,
                    pacing,
                    request_duration,
                    operation_deadline,
                )
                .with_stage_window(execution.window.cloned())
                .with_stage_traffic(execution.traffic.cloned())
                .with_archive(execution.archive, &operation.operation_id),
                "coverage-acquisition-operation-replay/1",
            ),
            #[cfg(all(unix, any(target_os = "linux", test)))]
            AcquisitionIo::Live(capture) => (
                GuardedTransport::for_live(
                    endpoint,
                    capture.clone(),
                    operation.operation_id.clone(),
                    max_requests,
                    pacing,
                    request_duration,
                    operation_deadline,
                ),
                "coverage-acquisition-native-operation/1",
            ),
        };
        let limit = Arc::new(limit);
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
                generation: generation.into(),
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

fn parser_helper() -> Result<std::path::PathBuf, String> {
    let executable = std::env::current_exe().map_err(|error| error.to_string())?;
    Ok(executable.with_file_name(format!("ssx-atom-parser{}", std::env::consts::EXE_SUFFIX)))
}

pub(super) fn open_parser() -> Result<AtomPool, String> {
    AtomPool::new(parser_helper()?, NonZeroUsize::MIN).map_err(|error| error.to_string())
}

#[cfg(target_os = "linux")]
pub(super) fn open_collection_parser() -> Result<AtomPool, String> {
    use std::{fs, os::unix::fs::MetadataExt};

    let helper = parser_helper()?;
    let metadata = fs::symlink_metadata(&helper)
        .map_err(|error| format!("native acquisition parser is unavailable: {error}"))?;
    if !metadata.is_file()
        || ![0, nix::unistd::geteuid().as_raw()].contains(&metadata.uid())
        || metadata.mode() & 0o111 == 0
        || metadata.mode() & 0o6022 != 0
        || metadata.len() == 0
    {
        return Err("native acquisition parser must be a private executable file".into());
    }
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
    let mut receipt = uninvoked_operation(operation, schedule, reason);
    receipt.output["replay"] = json!(replay.receipt());
    receipt
}

#[cfg(all(unix, any(target_os = "linux", test)))]
pub(super) fn uninvoked_live(
    operation: &Operation,
    schedule: &Value,
    reason: &str,
) -> OperationReceipt {
    let mut receipt = uninvoked_operation(operation, schedule, reason);
    receipt.output["schema"] = json!("coverage-acquisition-native-operation/1");
    receipt
}

fn uninvoked_operation(operation: &Operation, schedule: &Value, reason: &str) -> OperationReceipt {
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
    execute_operation(
        operation,
        schedule,
        AcquisitionIo::Replay(replay),
        parser,
        execution,
    )
    .await
}

#[cfg(all(unix, any(target_os = "linux", test)))]
pub(super) async fn execute_live(
    operation: &Operation,
    schedule: &Value,
    capture: &Arc<LiveCapture>,
    parser: &AtomPool,
    execution: &ExecutionControls<'_>,
) -> Result<OperationReceipt, String> {
    execute_operation(
        operation,
        schedule,
        AcquisitionIo::Live(capture),
        parser,
        execution,
    )
    .await
}

async fn execute_operation(
    operation: &Operation,
    schedule: &Value,
    io: AcquisitionIo<'_>,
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
    } = search(operation, schedule, io, parser, execution).await?;
    let (band_valid, target_found) = disposition(operation, response.as_ref(), &mut reasons);
    let (schema, replay_receipt) = match io {
        AcquisitionIo::Replay(replay) => {
            let receipt = replay.receipt();
            if receipt.denied_requests != 0 {
                reasons.push("replay_request_denied".into());
            }
            if !receipt.unused_scenario_ids.is_empty() {
                reasons.push("replay_scenario_unused".into());
            }
            (
                "slopsearx-coverage-acquisition-operation-replay/1",
                Some(receipt),
            )
        }
        #[cfg(all(unix, any(target_os = "linux", test)))]
        AcquisitionIo::Live(_) => ("coverage-acquisition-native-operation/1", None),
    };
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
    output["schema"] = json!(schema);
    if let Some(replay_receipt) = replay_receipt {
        output["replay"] = json!(replay_receipt);
    }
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

#[cfg(all(unix, test))]
mod live_tests {
    use super::*;
    use crate::{
        acquisition_wire::AcquisitionWire,
        frozen_pools::{document, tests::scratch, write_once},
        frozen_request_ledger::index_in_directory,
        owned_wire,
        saved_package::DIRECTORY_FLAGS,
        transport::digest,
    };
    use nix::{dir::Dir, sys::stat::Mode};
    use std::{fs::DirBuilder, os::unix::fs::DirBuilderExt};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    #[tokio::test]
    async fn live_operation_ranks_a_native_result_and_binds_both_source_exchanges() {
        let root = scratch();
        DirBuilder::new().mode(0o700).create(&root.0).unwrap();
        let manifest = document(&json!({
            "stage_uuid": "7a52c9ff-8b36-4af7-a005-625cb5689bec"
        }))
        .unwrap();
        write_once(&root.0.join("acquisition-manifest.json"), &manifest).unwrap();

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let loopback = format!("http://{}/w/api.php", listener.local_addr().unwrap())
            .parse()
            .unwrap();
        let client = owned_wire::client_builder()
            .https_only(false)
            .build()
            .unwrap();
        let capture = Arc::new(
            LiveCapture::open(
                &root.0,
                AcquisitionWire::with_test_client(
                    client,
                    super::super::acquisition_guard::RESPONSE_LIMIT,
                )
                .with_test_loopback(loopback),
                Instant::now(),
                Arc::new(|| Ok(Duration::from_secs(5))),
            )
            .unwrap(),
        );
        let payloads = [
            r#"["Article",["Article"],["Description"],["https://en.wikipedia.org/wiki/Article"]]"#,
            r#"{"query":{"pages":{"7":{"title":"Article","extract":"A deterministic native result."}}}}"#,
        ];
        let server = tokio::spawn(async move {
            for body in payloads {
                let (mut stream, _) =
                    tokio::time::timeout(Duration::from_secs(6), listener.accept())
                        .await
                        .expect("native acquisition did not dispatch the expected request")
                        .unwrap();
                let mut raw = Vec::new();
                while !raw.ends_with(b"\r\n\r\n") {
                    raw.push(stream.read_u8().await.unwrap());
                    assert!(raw.len() < 4096);
                }
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(response.as_bytes()).await.unwrap();
                stream.shutdown().await.unwrap();
            }
        });
        let operation = Operation {
            operation_id: "navigation-1".into(),
            kind: "navigation".into(),
            query: "Article".into(),
            engines: vec!["wikipedia".into()],
            band: None,
            target_url: Some("https://en.wikipedia.org/wiki/Article".into()),
            engine_calls: BTreeMap::from([("wikipedia".into(), 2)]),
        };
        let schedule = json!({
            "request_timeout_seconds": 5,
            "logical_query_timeout_seconds": 6,
            "arxiv_physical_pacing_microseconds": 0,
        });
        let parser = AtomPool::new("unused-parser".into(), NonZeroUsize::MIN).unwrap();
        let receipt = execute_live(
            &operation,
            &schedule,
            &capture,
            &parser,
            &ExecutionControls::default(),
        )
        .await
        .unwrap();
        server.await.unwrap();
        assert!(receipt.complete, "{}", receipt.output);
        assert_eq!(receipt.output["pool_count"], 1);
        assert_eq!(receipt.output["target_found_at_rank1"], true);
        assert_eq!(
            receipt.output["engine_calls"]["wikipedia"],
            json!({"admitted": 2, "denied": 0, "maximum": 2})
        );
        assert!(receipt.output.get("replay").is_none());

        let mut dir = Dir::open(&root.0, DIRECTORY_FLAGS, Mode::empty()).unwrap();
        let index = index_in_directory(&mut dir, &digest(&manifest), 2).unwrap();
        let index: Value = serde_json::from_slice(&index).unwrap();
        for (entry, response) in index["entries"].as_array().unwrap().iter().zip(payloads) {
            assert_eq!(entry["operation_id"], "navigation-1");
            assert_eq!(entry["raw_response_complete"], true);
            assert_eq!(entry["raw_response_sha256"], digest(response.as_bytes()));
        }
    }
}
