//! W03 complete calls over the actual authenticated native HTTP transport.
#[cfg(unix)]
#[path = "../../ssx-infra/tests/support/packaged_loopback.rs"]
mod packaged_loopback;

#[path = "t06_support/server.rs"]
mod private_valkey;
#[path = "w03_support/saved_tenants.rs"]
mod saved_tenants;
mod w03_support;
use rmcp::{
    ServiceExt,
    model::*,
    transport::{
        StreamableHttpClientTransport, streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use serde_json::{Value, json};
use ssx_mcp::{
    Result,
    harness::{Host, http_router_for},
    oauth::NetworkAuth,
    research_planning::PlanningRegistry,
};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
async fn call<S: rmcp::Service<rmcp::RoleClient>>(
    client: &rmcp::service::RunningService<rmcp::RoleClient, S>,
    name: &str,
    args: Value,
) -> Value {
    let result = client
        .call_tool(
            CallToolRequestParams::new(name.to_owned())
                .with_arguments(args.as_object().unwrap().clone()),
        )
        .await
        .unwrap();
    let value = serde_json::to_value(result).unwrap();
    assert_ne!(value["isError"], json!(true), "{value}");
    let body: Value = serde_json::from_str(value["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        value["structuredContent"], body,
        "complete structuredContent must match text"
    );
    body
}
fn bounded_body(value: &Value) -> String {
    let body = serde_json::to_string(value).expect("wire body serialization");
    let mut chars = body.chars();
    let mut bounded: String = chars.by_ref().take(16_384).collect();
    if chars.next().is_some() {
        bounded.push_str("...[truncated]");
    }
    bounded
}
fn require_job(job: &Value) {
    assert!(
        job.get("error").is_none(),
        "expected job, complete business response={}",
        bounded_body(job)
    );
    assert!(
        job["job_id"].as_str().is_some(),
        "missing job identity, response={}",
        bounded_body(job)
    );
    assert!(
        matches!(
            job["state"].as_str(),
            Some(
                "queued" | "running" | "succeeded" | "partial" | "failed" | "cancelled" | "expired"
            )
        ),
        "invalid job state, response={}",
        bounded_body(job)
    );
}
/// A terminal job can still be owned while its worker joins/clears/releases.
/// Only a real missing source lease is retirement; read errors fail closed.
async fn lease_released(
    store: &ssx_infra::valkey::Valkey,
    key: &str,
    mut held_seen: Option<(std::sync::Arc<tokio::sync::Semaphore>, Vec<u8>)>,
) -> bool {
    loop {
        match store.get(key).await {
            ssx_infra::valkey::Read::Missing => return true,
            ssx_infra::valkey::Read::Found(bytes) => {
                if let Some((seen, expected)) = held_seen.take() {
                    assert_eq!(bytes, expected, "controlled held lease token changed");
                    seen.add_permits(1);
                }
            }
            other => panic!("lease observation failed: {other:?}"),
        }
        tokio::task::yield_now().await;
    }
}
async fn settled<S: rmcp::Service<rmcp::RoleClient>>(
    client: &rmcp::service::RunningService<rmcp::RoleClient, S>,
    fixture: &w03_support::fixture::Fixture,
    mut job: Value,
) -> Value {
    tokio::time::timeout(Duration::from_secs(10), async {
        require_job(&job);
        let id = job["job_id"].as_str().unwrap().to_owned();
        while [Some("queued"), Some("running")].contains(&job["state"].as_str()) {
            tokio::time::sleep(Duration::from_millis(10)).await;
            job = call(client, "slopsearx_get_job", json!({"job_id":id})).await;
            require_job(&job);
            assert_eq!(
                job["job_id"].as_str(),
                Some(id.as_str()),
                "job identity changed: {}",
                bounded_body(&job)
            );
        }
        let tenant = w03_support::tenant();
        let key = ssx_infra::valkey::keys::research("lease", &tenant, &id).unwrap();
        assert!(
            lease_released(&fixture.store, &key, None).await,
            "terminal job lease was not observed released"
        );
        job
    })
    .await
    .unwrap()
}

fn research_case(case: &str, observed: Value) {
    println!(
        "W03_O05_RESEARCH {}",
        json!({"case":case,"observed":observed})
    );
}

async fn verify_source_research_coverage() -> Result<()> {
    use ssx_domain::EngineStatus;
    use std::sync::atomic::Ordering;

    let server = private_valkey::Server::start();
    let (inactive_registry, inactive) = w03_support::setup(server.url()).await;
    let inactive_cancel = CancellationToken::new();
    let inactive_host = Host::start(
        http_router_for(
            inactive_registry.clone(),
            PlanningRegistry::catalogs(),
            inactive_cancel.clone(),
        ),
        inactive_cancel,
    )
    .await?;
    let (cap, descriptor) = (
        inactive.policy.catalog.get("brave").unwrap(),
        inactive.registry.descriptor("brave").unwrap(),
    );
    assert_eq!(descriptor.auth_class, ssx_registry::AuthClass::Required);
    assert!(!cap.auth_ready && !cap.active);
    let inactive_client = ()
        .serve(StreamableHttpClientTransport::with_client(
            reqwest::Client::builder().no_proxy().build()?,
            StreamableHttpClientTransportConfig::with_uri(format!(
                "http://{}/mcp",
                inactive_host.address
            )),
        ))
        .await?;
    let keys_before: u64 = redis::cmd("DBSIZE").query(&mut server.connection())?;
    let denied = call(
        &inactive_client,
        "slopsearx_start_research",
        json!({
            "question":"keyless production admission",
            "initial_plan":[{"query":"refusal","engines":["wikipedia","brave"]}],
        }),
    )
    .await;
    assert_eq!(denied["error"]["code"], "invalid_scope");
    assert_eq!(
        denied["error"]["message"],
        "unknown or inactive engines: brave (inactive)"
    );
    assert!(denied.get("job_id").is_none());
    let keys_after: u64 = redis::cmd("DBSIZE").query(&mut server.connection())?;
    assert_eq!(keys_after, keys_before);
    assert_eq!(inactive.calls(), 0);
    research_case(
        "inactive-keyless-admission",
        json!({
            "error":denied["error"]["code"], "credential_configured":cap.auth_ready, "active":cap.active,
            "durable_keys_created":keys_after - keys_before,"dispatches":inactive.calls()
        }),
    );
    inactive_client.cancel().await?;
    inactive_registry.close().await;
    inactive_host.shutdown().await?;
    inactive.service.shutdown().await;

    let engines = [
        ("wikipedia", EngineStatus::Ok, 3),
        ("arxiv", EngineStatus::Ok, 0),
        ("stackexchange", EngineStatus::Error, 0),
        ("duckduckgo", EngineStatus::Timeout, 0),
        // The original test injects an active adapter even though no key is
        // configured. Only the deterministic fixture may occupy this slot.
        ("brave", EngineStatus::Ok, 1),
    ]
    .map(|(name, status, count)| w03_support::fixture::FakeEngine {
        name: name.into(),
        calls: Default::default(),
        dispatch_receipt: None,
        count,
        status,
        delay: Duration::ZERO,
        results: None,
    });
    let fixture = w03_support::fixture::Fixture::with_policy(
        server.url(),
        ssx_application::policy::SearchPolicy {
            grants: ["research"].into_iter().map(str::to_owned).collect(),
            ..Default::default()
        },
        engines.into(),
        &[],
    )
    .await;
    let cap = fixture.policy.catalog.get("brave").unwrap();
    assert!(!cap.auth_ready && cap.active);
    let registry = PlanningRegistry::new(w03_support::planning(&fixture), fixture.surface.clone());
    let cancel = CancellationToken::new();
    let host = Host::start(
        http_router_for(
            registry.clone(),
            PlanningRegistry::catalogs(),
            cancel.clone(),
        ),
        cancel,
    )
    .await?;
    let client = ()
        .serve(StreamableHttpClientTransport::with_client(
            reqwest::Client::builder().no_proxy().build()?,
            StreamableHttpClientTransportConfig::with_uri(format!("http://{}/mcp", host.address)),
        ))
        .await?;
    let scenarios: [(&str, &[&str], &str); 6] = [
        ("subquery text", &["wikipedia"], "done"),
        ("source empty", &["arxiv"], "done"),
        ("source failure", &["stackexchange"], "failed"),
        ("source mixed", &["arxiv", "duckduckgo"], "failed"),
        ("source summary", &["wikipedia", "arxiv"], "done"),
        ("source active keyless", &["brave"], "done"),
    ];
    let mut observations = Vec::new();
    for (query, engines, state) in scenarios {
        let job = call(
            &client,
            "slopsearx_start_research",
            json!({
                "question":query, "initial_plan":[{"query":query,"engines":engines}]
            }),
        )
        .await;
        let job = settled(&client, &fixture, job).await;
        let got = call(
            &client,
            "slopsearx_get_job",
            json!({"job_id":job["job_id"]}),
        )
        .await;
        assert_eq!(got["job_id"], job["job_id"]);
        assert_eq!(got["queries"], job["queries"]);
        assert_eq!(got["progress"], json!({"completed":1,"total":1}));
        assert_eq!(got["queries"][0]["index"], 0);
        assert_eq!(got["queries"][0]["query"], query);
        assert_eq!(got["queries"][0]["state"], state);
        observations.push(got);
    }
    let [
        success_job,
        empty_job,
        failed_job,
        mixed_job,
        summary_job,
        keyless_job,
    ]: [Value; 6] = observations
        .try_into()
        .expect("every source scenario executed");
    let [success, empty, failed, mixed, summary, keyless] = [
        &success_job,
        &empty_job,
        &failed_job,
        &mixed_job,
        &summary_job,
        &keyless_job,
    ]
    .map(|job| &job["queries"][0]);
    let entry = |engine, status, bucket, token, count| {
        json!({
            "engine":engine,"status":status,"bucket":bucket,"failure_class":token,"result_count":count
        })
    };
    let wikipedia = entry("wikipedia", "ok", "successful", "ok", 3);
    let arxiv = entry("arxiv", "ok", "empty", "ok", 0);
    let stack = entry("stackexchange", "error", "failed", "error", 0);
    let timeout = entry("duckduckgo", "timeout", "failed", "timeout", 0);
    assert_eq!(success["engine_coverage"], json!([wikipedia]));
    assert_eq!(empty["engine_coverage"], json!([arxiv]));
    assert_eq!(failed["engine_coverage"], json!([stack]));
    assert_eq!(mixed["engine_coverage"], json!([arxiv, timeout]));
    assert_eq!(summary["engine_coverage"], json!([wikipedia, arxiv]));
    assert_eq!(empty["result_count"], 0);
    assert!(empty["error"].is_null());
    assert_eq!(success["result_count"], 3);
    assert!(success["error"].is_null());
    assert!(failed["error"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(mixed["error"].as_str().is_some_and(|s| !s.is_empty()));
    for (case, query) in [
        ("query-success", success),
        ("query-empty", empty),
        ("query-failure", failed),
        ("query-mixed", mixed),
    ] {
        research_case(
            case,
            json!({"state":query["state"],"result_count":query["result_count"],
            "has_error":!query["error"].is_null(),"coverage":query["engine_coverage"]}),
        );
    }
    let counts = &summary["coverage"];
    assert_eq!(
        counts,
        &json!({"attempted":2,"successful":1,"empty":1,"failed":0,"unavailable":0,"not_selected":0})
    );
    let attempted = ["successful", "empty", "failed", "unavailable"]
        .iter()
        .map(|key| counts[*key].as_u64().unwrap())
        .sum::<u64>();
    assert_eq!(counts["attempted"], attempted);
    research_case("get-job-summary", counts.clone());
    let active_keyless = entry("brave", "ok", "unavailable", "auth_required", 1);
    assert_eq!(keyless["engine_coverage"], json!([active_keyless]));
    let brave_dispatches = fixture.engines["brave"].calls.load(Ordering::SeqCst);
    assert_eq!(brave_dispatches, 1);
    research_case(
        "query-active-keyless",
        json!({
            "coverage":keyless["engine_coverage"],"key_configured":cap.auth_ready,"mock_dispatches":brave_dispatches
        }),
    );

    let id = success["query_id"].as_str().unwrap();
    assert!(
        id.strip_prefix("ssx-")
            .is_some_and(|raw| raw.len() == 12 && raw.as_bytes().iter().all(u8::is_ascii_hexdigit))
    );
    let cursor = success["cursor"].as_str().unwrap();
    assert!(!cursor.is_empty());
    let attempt = &success["attempts"][0];
    assert_eq!(attempt["query_id"], id);
    assert_eq!(attempt["cursor"], cursor);
    let store = fixture
        .surface
        .state()
        .snapshots
        .for_tenant(w03_support::tenant());
    let bare = id.strip_prefix("ssx-").unwrap();
    let ssx_application::snapshot::SnapshotLookup::Found(retained) = store
        .read(&ssx_domain::SnapshotId::new(cursor).unwrap())
        .await
    else {
        panic!("missing authoritative research snapshot");
    };
    assert_eq!(retained.query_id().as_str(), bare);
    let records = ssx_infra::valkey::research::ResearchStore::new(
        fixture.store.clone(),
        w03_support::tenant(),
    );
    let job_id = ssx_domain::JobId::new(success_job["job_id"].as_str().unwrap()).unwrap();
    let ssx_infra::valkey::research::JobRead::Found(raw_job) = records.load(&job_id).await else {
        panic!("missing authoritative research job");
    };
    assert_eq!(raw_job.queries[0].query_id.as_deref(), Some(bare));
    assert_eq!(
        raw_job.queries[0].attempts[0].query_id.as_deref(),
        Some(bare)
    );
    research_case(
        "get-job-query",
        json!({
            "completed":success_job["progress"]["completed"],"index":success["index"],"state":success["state"],"query_id_prefix":&id[..4],
            "has_cursor":!cursor.is_empty(),"attempt_matches":attempt["query_id"] == id,
            "raw_query_id_preserved":raw_job.queries[0].query_id.as_deref() == Some(bare) && retained.query_id().as_str() == bare,"coverage":success["engine_coverage"]
        }),
    );
    let results = call(&client, "slopsearx_read_results", json!({"cursor":cursor})).await;
    assert_eq!(results["query"], "subquery text");
    assert_eq!(results["meta"]["query_id"], id);
    let result_id = results["results"][0]["result_id"].as_str().unwrap();
    let result = call(
        &client,
        "slopsearx_read_result",
        json!({"result_id":result_id}),
    )
    .await;
    assert_eq!(result["result_id"], result_id);
    assert_eq!(result["provenance"]["query"], "subquery text");
    assert_eq!(result["provenance"]["query_id"], id);
    assert_eq!(result["snapshot"]["query_id"], id);
    assert_eq!(result["snapshot"]["cursor"], cursor);
    assert_eq!(result["retrieval"]["provenance"]["query_id"], id);
    let entities = call(&client, "slopsearx_read_entities", json!({"cursor":cursor})).await;
    assert_eq!(entities["meta"]["query_id"], id);
    assert_eq!(fixture.calls(), 8);
    research_case(
        "snapshot-expansion",
        json!({
            "query":results["query"],"ids_match":result["provenance"]["query_id"] == id && results["meta"]["query_id"] == id,
            "result_matches":result["result_id"] == result_id,"cursor_matches":result["snapshot"]["cursor"] == cursor,
            "results":results["results"].as_array().unwrap().len(),"mock_dispatches":fixture.calls(),
        }),
    );
    client.cancel().await?;
    registry.close().await;
    host.shutdown().await?;
    fixture.service.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn actual_authenticated_http_preview_execute_followup_replay_and_completion() -> Result<()> {
    #[cfg(unix)]
    if packaged_loopback::run_isolated(
        "actual_authenticated_http_preview_execute_followup_replay_and_completion",
    )? {
        return Ok(());
    }
    let server = private_valkey::Server::start();
    let (registry, fixture) = w03_support::setup(server.url()).await;
    let cancel = CancellationToken::new();
    let auth = NetworkAuth::Static(ssx_domain::oauth::Secret::new("w03-token".into())?);
    let router = http_router_for(
        registry.clone(),
        PlanningRegistry::catalogs(),
        cancel.clone(),
    )
    .map(|r| auth.mount(r));
    let host = Host::start(router, cancel).await?;
    let url = format!("http://{}/mcp", host.address);
    let http = reqwest::Client::builder().no_proxy().build()?;
    assert_eq!(
        http.post(&url)
            .json(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}))
            .send()
            .await?
            .status(),
        401
    );
    assert_eq!(fixture.calls(), 0);
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(reqwest::header::AUTHORIZATION, "Bearer w03-token".parse()?);
    let http = reqwest::Client::builder()
        .no_proxy()
        .default_headers(headers)
        .build()?;
    let transport = StreamableHttpClientTransport::with_client(
        http,
        StreamableHttpClientTransportConfig::with_uri(url),
    );
    let client = ().serve(transport).await?;
    // Business refusals remain successful MCP calls with complete matching text
    // and structuredContent; declared-type failures above/below stay framework errors.
    assert_eq!(
        call(&client, "slopsearx_start_research", json!({"question":" "})).await,
        json!({"error":{"code":"invalid_input","message":"question is required","field":"question"}})
    );
    assert_eq!(
        call(&client, "slopsearx_get_job", json!({"job_id":"missing"})).await,
        json!({"error":{"code":"invalid_job_id","message":"unknown job id","field":"job_id"}})
    );
    assert_eq!(
        call(
            &client,
            "slopsearx_start_research",
            json!({"question":"q","strategy":"invented"})
        )
        .await,
        json!({"error":{"code":"invalid_input","message":"unknown strategy 'invented'","field":"strategy","valid_alternatives":["triangulate","broad","fresh","counterevidence"]}})
    );
    assert_eq!(fixture.calls(), 0);
    let tools = client.list_all_tools().await?;
    let names: Vec<_> = tools.iter().map(|t| t.name.as_ref()).collect();
    for name in ssx_mcp::research_planning::TOOL_NAMES {
        assert!(names.contains(&name));
    }
    for name in [
        "max_queries",
        "max_attempts",
        "max_engine_attempts",
        "max_results",
    ] {
        let mut args =
            json!({"question":"invalid","initial_plan":[{"query":"q","engines":["wikipedia"]}]});
        args[name] = json!(true);
        let invalid = client
            .call_tool(
                CallToolRequestParams::new("slopsearx_start_research")
                    .with_arguments(args.as_object().unwrap().clone()),
            )
            .await?;
        assert!(invalid.is_error.unwrap_or(false));
    }
    assert_eq!(fixture.calls(), 0);
    // Frozen descriptors prohibit undeclared top-level keys. Exercise the
    // actual authenticated transport before any job/budget/provider work.
    let keys_before: u64 = redis::cmd("DBSIZE").query(&mut server.connection())?;
    let declared_calls = [
        (
            "slopsearx_plan_research",
            json!({"question":"q","subquestions":[]}),
        ),
        (
            "slopsearx_plan_query_variants",
            json!({"question":"q","variants":[]}),
        ),
        (
            "slopsearx_plan_research_followup",
            json!({"job_id":"missing","query":"q","parent_attempt_id":"missing","evidence_result_ids":[],"rationale":"q"}),
        ),
        ("slopsearx_start_research", json!({"question":"q"})),
        ("slopsearx_get_job", json!({"job_id":"missing"})),
        ("slopsearx_cancel_job", json!({"job_id":"missing"})),
        ("slopsearx_retry_research", json!({"job_id":"missing"})),
        (
            "slopsearx_extend_research",
            json!({"job_id":"missing","query":"q"}),
        ),
        (
            "slopsearx_update_research",
            json!({"job_id":"missing","subquestion_states":{}}),
        ),
    ];
    assert_eq!(
        declared_calls.len(),
        ssx_mcp::research_planning::TOOL_NAMES.len()
    );
    for (name, mut args) in declared_calls {
        args["unexpected"] = json!(true);
        let invalid = client
            .call_tool(
                CallToolRequestParams::new(name).with_arguments(args.as_object().unwrap().clone()),
            )
            .await?;
        assert!(
            invalid.is_error.unwrap_or(false),
            "undeclared tool argument must reject before execution: {name}"
        );
        let serialized = serde_json::to_value(invalid)?;
        assert_eq!(
            serialized["content"][0]["text"],
            "undeclared tool argument: unexpected"
        );
        assert_eq!(fixture.calls(), 0);
        let keys_after: u64 = redis::cmd("DBSIZE").query(&mut server.connection())?;
        assert_eq!(
            keys_after, keys_before,
            "undeclared call must not create durable work: {name}"
        );
    }
    let misspelled = client
        .call_tool(
            CallToolRequestParams::new("slopsearx_start_research").with_arguments(
                json!({"question":"q","max_query":1})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await?;
    assert!(
        misspelled.is_error.unwrap_or(false),
        "misspelled option must not use defaults"
    );
    assert_eq!(
        serde_json::to_value(misspelled)?["content"][0]["text"],
        "undeclared tool argument: max_query"
    );
    assert_eq!(fixture.calls(), 0);
    assert_eq!(
        redis::cmd("DBSIZE").query::<u64>(&mut server.connection())?,
        keys_before
    );
    println!(
        "W03_UNDECLARED_ARGUMENTS_COMPLETE tools=9 misspelled=1 actual_http=true provider_calls=0 durable_key_count_unchanged=true"
    );
    let preview=call(&client,"slopsearx_plan_research",json!({"question":"compare maintenance and alternatives","engines":["wikipedia"],"subquestions":[{"id":"a","question":"maintenance"},{"id":"b","question":"alternatives"}],"max_queries":4,"max_attempts":4,"max_engine_attempts":4})).await;
    assert_eq!(preview["dispatched"], json!(false));
    assert_eq!(fixture.calls(), 0);
    let job = call(
        &client,
        preview["execution"]["tool"].as_str().unwrap(),
        preview["execution"]["arguments"].clone(),
    )
    .await;
    let job = settled(&client, &fixture, job).await;
    assert_eq!(fixture.calls(), 3);
    let original = job["queries"][1]["attempts"][0].clone();
    let captured = call(
        &client,
        "slopsearx_read_results",
        json!({"cursor":original["cursor"]}),
    )
    .await;
    let followup=call(&client,"slopsearx_plan_research_followup",json!({"job_id":job["job_id"],"query":"new maintenance lead","parent_attempt_id":original["attempt_id"],"evidence_result_ids":[original["admitted_result_ids"][0]],"subquestion_id":"a","rationale":"Investigate this reading lead","engines":["wikipedia"]})).await;
    assert_eq!(followup["dispatched"], json!(false));
    assert_eq!(fixture.calls(), 3);
    let mut args = followup["execution"]["arguments"].clone();
    args["continuation_key"] = json!("evidence-step");
    let extended = call(&client, "slopsearx_extend_research", args.clone()).await;
    assert!(extended.get("error").is_none(), "{extended}");
    assert_eq!(extended["queries"][1]["attempts"][0], original);
    assert_eq!(
        extended["queries"][3]["evidence_result_ids"],
        args["evidence_result_ids"]
    );
    assert_eq!(fixture.calls(), 4);
    let replay = call(&client, "slopsearx_extend_research", args.clone()).await;
    assert_eq!(replay["budgets"], extended["budgets"]);
    assert_eq!(replay["queries"], extended["queries"]);
    assert_eq!(fixture.calls(), 4);
    let mut conflict = args.clone();
    conflict["query"] = json!("different");
    assert_eq!(
        call(&client, "slopsearx_extend_research", conflict).await,
        json!({"error":{"code":"idempotency_conflict","message":"continuation_key was used for another request"}})
    );
    let request = json!({"job_id":job["job_id"],"subquestion_states":{"a":"resolved"},"complete":true,"rationale":"enough leads"});
    let done = call(&client, "slopsearx_update_research", request.clone()).await;
    assert_eq!(done["unresolved_subquestions"], json!(["b"]));
    assert_eq!(done["queries"], extended["queries"]);
    assert_eq!(
        call(&client, "slopsearx_update_research", request).await,
        done
    );
    assert_eq!(
        call(
            &client,
            "slopsearx_retry_research",
            json!({"job_id":job["job_id"]})
        )
        .await["state"],
        done["state"]
    );
    assert_eq!(
        call(
            &client,
            "slopsearx_read_results",
            json!({"cursor":original["cursor"]})
        )
        .await["results"],
        captured["results"]
    );
    let variant=call(&client,"slopsearx_plan_query_variants",json!({"question":"CVE-2026-12345","variants":["CVE-2026-12345 advisory"],"engines":["wikipedia"],"max_queries":2})).await;
    let variant_job = call(
        &client,
        "slopsearx_start_research",
        variant["execution"]["arguments"].clone(),
    )
    .await;
    assert_eq!(
        variant_job["queries"][1]["planning_method"],
        json!("terminology_expansion")
    );
    let variant_job = settled(&client, &fixture, variant_job).await;
    assert_eq!(variant_job["stop_reason"], json!("query_budget_exhausted"));
    assert_eq!(fixture.calls(), 6);
    client.cancel().await?;
    registry.close().await;
    host.shutdown().await?;
    saved_tenants::verify(&fixture).await?;
    #[cfg(unix)]
    saved_tenants::verify_installed(&fixture, server.url()).await?;
    fixture.service.shutdown().await;
    tokio::time::timeout(Duration::from_secs(55), verify_source_research_coverage()).await??;
    Ok(())
}
#[tokio::test]
async fn budget_exhaustion_completion_and_exact_cap_replay_over_actual_http() -> Result<()> {
    let server = private_valkey::Server::start();
    let (registry, fixture) = w03_support::setup(server.url()).await;
    let cancel = CancellationToken::new();
    let host = Host::start(
        http_router_for(
            registry.clone(),
            PlanningRegistry::catalogs(),
            cancel.clone(),
        ),
        cancel,
    )
    .await?;
    let http = reqwest::Client::builder().no_proxy().build()?;
    let client = ()
        .serve(StreamableHttpClientTransport::with_client(
            http,
            StreamableHttpClientTransportConfig::with_uri(format!("http://{}/mcp", host.address)),
        ))
        .await?;
    for (max_queries, max_results, reason) in [
        (4, 1, "result_budget_exhausted"),
        (1, 20, "query_budget_exhausted"),
    ] {
        let job=call(&client,"slopsearx_start_research",json!({"question":"bounded","max_queries":max_queries,"max_results":max_results,"initial_plan":[{"query":"bounded","engines":["wikipedia"]}]})).await;
        let job = settled(&client, &fixture, job).await;
        assert_eq!(job["stop_reason"], json!(reason));
        assert_eq!(job["caller_completed"], json!(false));
        let request = json!({"job_id":job["job_id"],"subquestion_states":{},"complete":true,"rationale":"bounded evidence is sufficient"});
        let done = call(&client, "slopsearx_update_research", request.clone()).await;
        assert_eq!(
            done["stop_reason"],
            json!(reason),
            "completion_response={}",
            bounded_body(&done)
        );
        assert_eq!(done["caller_completed"], json!(true));
        assert_eq!(
            call(&client, "slopsearx_update_research", request.clone()).await,
            done
        );
        let mut conflict = request;
        conflict["rationale"] = json!("different decision");
        assert_eq!(
            call(&client, "slopsearx_update_research", conflict).await["error"]["code"],
            json!("idempotency_conflict")
        );
    }
    client.cancel().await?;
    registry.close().await;
    host.shutdown().await?;
    fixture.service.shutdown().await;
    Ok(())
}
struct ProcessClient {
    child: tokio::process::Child,
    input: Option<tokio::process::ChildStdin>,
    output: tokio::io::BufReader<tokio::process::ChildStdout>,
    id: u64,
}
impl ProcessClient {
    async fn start(url: &str, mode: &str) -> Result<Self> {
        let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_planning-qualification"))
            .args([mode, url])
            .env_clear()
            .env("PATH", "")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::inherit())
            .kill_on_drop(true)
            .spawn()?;
        let input = child.stdin.take();
        let output = tokio::io::BufReader::new(child.stdout.take().unwrap());
        let mut c = Self {
            child,
            input,
            output,
            id: 0,
        };
        c.rpc("initialize",json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"w03-test","version":"1"}})).await?;
        use tokio::io::AsyncWriteExt;
        c.input
            .as_mut()
            .unwrap()
            .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n")
            .await?;
        Ok(c)
    }
    async fn rpc(&mut self, method: &str, params: Value) -> Result<Value> {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        self.id += 1;
        let mut bytes = serde_json::to_vec(
            &json!({"jsonrpc":"2.0","id":self.id,"method":method,"params":params}),
        )?;
        bytes.push(b'\n');
        self.input.as_mut().unwrap().write_all(&bytes).await?;
        self.input.as_mut().unwrap().flush().await?;
        loop {
            let mut line = String::new();
            let n = tokio::time::timeout(Duration::from_secs(15), self.output.read_line(&mut line))
                .await??;
            assert!(n > 0, "native stdio unexpected EOF");
            let row: Value = serde_json::from_str(&line)?;
            if row["id"] == json!(self.id) {
                assert!(row.get("error").is_none(), "{row}");
                return Ok(row["result"].clone());
            }
        }
    }
    async fn call(&mut self, name: &str, args: Value) -> Result<Value> {
        let result = self
            .rpc("tools/call", json!({"name":name,"arguments":args}))
            .await?;
        assert_ne!(result["isError"], json!(true), "{result}");
        let body: Value = serde_json::from_str(result["content"][0]["text"].as_str().unwrap())?;
        assert_eq!(body, result["structuredContent"]);
        Ok(body)
    }
    async fn finish(mut self) -> Result<()> {
        drop(self.input.take());
        let result = tokio::time::timeout(Duration::from_secs(10), self.child.wait()).await??;
        assert!(result.success(), "native process failed {result}");
        Ok(())
    }
}
#[tokio::test]
async fn real_native_stdio_process_preserves_complete_descriptors_preview_and_evidence_replay()
-> Result<()> {
    let server = private_valkey::Server::start();
    let mut c = ProcessClient::start(server.url(), "stdio").await?;
    assert_eq!(
        c.call("slopsearx_get_job", json!({"job_id":"missing"}))
            .await?,
        json!({"error":{"code":"invalid_job_id","message":"unknown job id","field":"job_id"}})
    );
    assert_eq!(
        c.call("slopsearx_start_research", json!({"question":" "}))
            .await?,
        json!({"error":{"code":"invalid_input","message":"question is required","field":"question"}})
    );
    let catalog = c.rpc("tools/list", json!({})).await?;
    assert_eq!(catalog["tools"], PlanningRegistry::descriptors()["tools"]);
    let preview=c.call("slopsearx_plan_research",json!({"question":"compare maintenance and alternatives","engines":["wikipedia"],"subquestions":[{"id":"a","question":"maintenance"}],"max_queries":3})).await?;
    assert_eq!(preview["dispatched"], json!(false));
    let mut job = c
        .call(
            "slopsearx_start_research",
            preview["execution"]["arguments"].clone(),
        )
        .await?;
    let until = tokio::time::Instant::now() + Duration::from_secs(10);
    while [Some("queued"), Some("running")].contains(&job["state"].as_str()) {
        assert!(tokio::time::Instant::now() < until);
        tokio::time::sleep(Duration::from_millis(10)).await;
        job = c
            .call("slopsearx_get_job", json!({"job_id":job["job_id"]}))
            .await?;
    }
    let original = job["queries"][0]["attempts"][0].clone();
    let followup=c.call("slopsearx_plan_research_followup",json!({"job_id":job["job_id"],"query":"new evidence","parent_attempt_id":original["attempt_id"],"evidence_result_ids":[original["admitted_result_ids"][0]],"rationale":"Inspect this lead","subquestion_id":"a","engines":["wikipedia"]})).await?;
    let mut args = followup["execution"]["arguments"].clone();
    args["continuation_key"] = json!("stdio-step");
    let extended = c.call("slopsearx_extend_research", args.clone()).await?;
    assert_eq!(extended["queries"][0]["attempts"][0], original);
    assert_eq!(extended["budgets"]["used"]["attempts"], json!(3));
    let replay = c.call("slopsearx_extend_research", args).await?;
    assert_eq!(replay["queries"], extended["queries"]);
    assert_eq!(replay["budgets"], extended["budgets"]);
    c.finish().await?;

    let mut composed = ProcessClient::start(server.url(), "stdio-with-evidence").await?;
    let mut expected = ssx_mcp::search_surface::SearchSurface::descriptors();
    let tools = expected["tools"].as_array_mut().unwrap();
    tools.extend(ssx_mcp::evidence::tools::descriptors());
    let planning = PlanningRegistry::descriptors();
    tools.extend(
        planning["tools"].as_array().unwrap()[ssx_mcp::search_surface::TOOL_NAMES.len()..]
            .iter()
            .cloned(),
    );
    assert_eq!(
        composed.rpc("tools/list", json!({})).await?["tools"],
        expected["tools"]
    );
    assert_eq!(
        composed.rpc("prompts/list", json!({})).await?["prompts"],
        expected["prompts"]
    );
    let denied = composed
        .call(
            "slopsearx_read_retrieval_receipts",
            json!({"result_id":"missing"}),
        )
        .await?;
    assert_eq!(denied["error"]["code"], "tool_disabled");
    composed.finish().await?;
    verify_staged_stdio(server.url()).await?;
    verify_dossier_read_stdio(server.url()).await?;
    verify_dossier_admission_stdio().await?;
    Ok(())
}

async fn verify_dossier_read_stdio(url: &str) -> Result<()> {
    let mut client = ProcessClient::start(url, "stdio-with-dossier").await?;
    let tool = "slopsearx_get_dependency_dossier";
    let frozen: Value = serde_json::from_str(include_str!("../fixtures/python-sse.json"))?;
    let descriptor = frozen["observations"]["public_tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == tool)
        .unwrap();
    let mut expected = PlanningRegistry::descriptors();
    expected["tools"]
        .as_array_mut()
        .unwrap()
        .push(descriptor.clone());
    assert_eq!(
        client.rpc("tools/list", json!({})).await?["tools"],
        expected["tools"]
    );
    let report = client
        .call(tool, json!({"job_id": "w09-owned-dossier"}))
        .await?;
    assert_eq!(report["contract"], "slopsearx.dependency_dossier");
    assert_eq!(report["job_id"], "w09-owned-dossier");
    assert_eq!(report["requested_identity"]["package"], "requests");
    assert_eq!(report["state"], "queued");
    let foreign = client
        .call(tool, json!({"job_id": "w09-foreign-dossier"}))
        .await?;
    let missing = client
        .call(tool, json!({"job_id": "w09-missing-dossier"}))
        .await?;
    assert_eq!(foreign, missing);
    assert_eq!(foreign["error"]["code"], "invalid_job_id");
    for bad in [json!(0), json!(1.0), json!(true)] {
        let invalid = client
            .call(
                tool,
                json!({"job_id": "w09-owned-dossier", "max_results": bad}),
            )
            .await?;
        assert_eq!(invalid["error"]["code"], "invalid_input");
    }
    assert_eq!(
        client
            .call(
                tool,
                json!({"job_id": "w09-foreign-dossier", "tenant": "other-tenant"})
            )
            .await?["error"]["code"],
        "invalid_input"
    );
    client.finish().await?;
    Ok(())
}

async fn verify_dossier_admission_stdio() -> Result<()> {
    let server = private_valkey::Server::start();
    let mut client = ProcessClient::start(server.url(), "stdio-with-dossier-admission").await?;
    let start = "slopsearx_start_dependency_dossier";
    let read = "slopsearx_get_dependency_dossier";
    let catalog = client.rpc("tools/list", json!({})).await?;
    let frozen: Value = serde_json::from_str(include_str!("../fixtures/python-sse.json"))?;
    let descriptor = frozen["observations"]["public_tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == start)
        .unwrap();
    assert_eq!(
        catalog["tools"].as_array().unwrap().last(),
        Some(descriptor)
    );
    let source = json!({"contract":"slopsearx.artifact_ref","version":1,"kind":"snapshot","id":"w09-dossier-source"});
    let mut args = json!({"ecosystem":"pypi","package":"requests","version":"2.0","idempotency_key":"w09-dossier-request","source":source});
    let mut missing = args.clone();
    missing["source"]["id"] = json!("w09-missing-source");
    assert_eq!(
        client.call(start, missing).await?["error"]["code"],
        "source_not_found"
    );
    let mut invalid = args.clone();
    invalid["tenant"] = json!("other-tenant");
    assert_eq!(
        client.call(start, invalid).await?["error"]["code"],
        "invalid_input"
    );

    let queued = client.call(start, args.clone()).await?;
    assert_eq!(queued["contract"], "slopsearx.dependency_dossier");
    assert_eq!(queued["replay"], false);
    assert_eq!(queued["source"]["artifact"], source);
    let id = queued["job_id"]
        .as_str()
        .expect("admitted dossier identity");
    let replay = client.call(start, args.clone()).await?;
    assert_eq!(replay["job_id"], id);
    assert_eq!(replay["replay"], true);
    args["version"] = json!("3.0");
    assert_eq!(
        client.call(start, args).await?["error"]["code"],
        "idempotency_conflict"
    );

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let dossier = client.call(read, json!({"job_id":id})).await?;
        match dossier["state"].as_str() {
            Some("queued" | "running") => {
                assert!(tokio::time::Instant::now() < deadline, "{dossier}");
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Some("succeeded") => {
                assert_eq!(dossier["source"]["artifact"], source);
                assert_eq!(dossier["budget"]["used_adapter_calls"], 2);
                assert_eq!(dossier["lineage"][0]["to"], source);
                break;
            }
            _ => panic!("unexpected dossier state: {dossier}"),
        }
    }
    client.finish().await?;
    Ok(())
}

async fn verify_staged_stdio(url: &str) -> Result<()> {
    let mut client = ProcessClient::start(url, "stdio-with-staged").await?;
    let catalog = client.rpc("tools/list", json!({})).await?;
    let baseline = PlanningRegistry::descriptors();
    let frozen: Value = serde_json::from_str(include_str!("../fixtures/python-sse.json"))?;
    let staged_names = [
        "slopsearx_preview_staged_search",
        "slopsearx_search_staged",
        "slopsearx_get_staged_search",
        "slopsearx_retry_staged_search",
    ];
    let expected: Vec<_> = baseline["tools"]
        .as_array()
        .unwrap()
        .iter()
        .chain(
            frozen["observations"]["public_tools"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|tool| {
                    tool["name"]
                        .as_str()
                        .is_some_and(|name| staged_names.contains(&name))
                }),
        )
        .cloned()
        .collect();
    assert_eq!(catalog["tools"], json!(expected));

    let input = json!({"query":"staged native eligibility","initial_scope":{"engines":["wikipedia"]},"objectives":{"deadline_ms":10000,"max_engine_calls":2}});
    let preview = client.call(staged_names[0], input.clone()).await?;
    assert_eq!(preview["dispatch"], false);
    assert!(preview["plan_digest"].is_string());
    let mut submission = input;
    submission["idempotency_key"] = json!("w09-staged-stdio");
    submission["max_results"] = json!(0);
    let invalid = client.call(staged_names[1], submission.clone()).await?;
    assert_eq!(invalid["error"]["field"], "max_results");
    submission["max_results"] = json!(1);
    let admitted = client.call(staged_names[1], submission.clone()).await?;
    assert_eq!(admitted["plan_digest"], preview["plan_digest"]);
    let id = &admitted["operation_id"];
    assert!(id.is_string());
    let replay = client.call(staged_names[1], submission).await?;
    assert_eq!(&replay["operation_id"], id);
    let get_args = json!({"operation_id":id, "max_results":1});
    let until = tokio::time::Instant::now() + Duration::from_secs(6);
    let completed = loop {
        let current = client.call(staged_names[2], get_args.clone()).await?;
        assert!(current["error"].is_null(), "{current}");
        if !matches!(current["state"].as_str(), Some("queued" | "running")) {
            break current;
        }
        assert!(tokio::time::Instant::now() < until, "{current}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(
        completed["meta"]["result_status"], "available",
        "{completed}"
    );
    assert_eq!(completed["results"].as_array().unwrap().len(), 1);
    assert!(completed["results"][0]["result_id"].is_string());
    let refused = client
        .call(
            staged_names[3],
            json!({"operation_id":id,"retry_key":"finished-native-stage"}),
        )
        .await?;
    assert_eq!(refused["error"]["code"], "no_retryable_work");
    client.finish().await
}
async fn legacy_event(
    stream: &mut reqwest::Response,
    pending: &mut Vec<u8>,
) -> Result<(String, String)> {
    loop {
        if let Some(i) = pending.windows(2).position(|s| s == b"\n\n") {
            let bytes: Vec<_> = pending.drain(..i + 2).collect();
            let text = String::from_utf8(bytes)?;
            let kind = text
                .lines()
                .find_map(|s| s.strip_prefix("event: "))
                .unwrap_or("message")
                .to_owned();
            let data = text
                .lines()
                .filter_map(|s| s.strip_prefix("data: "))
                .collect::<Vec<_>>()
                .join("\n");
            if !data.is_empty() {
                return Ok((kind, data));
            }
        }
        let bytes = tokio::time::timeout(Duration::from_secs(10), stream.chunk())
            .await??
            .ok_or("legacy EOF")?;
        pending.extend_from_slice(&bytes);
        assert!(pending.len() < 1024 * 1024);
    }
}
#[tokio::test]
async fn actual_authenticated_legacy_sse_preview_has_exact_output_and_zero_dispatch() -> Result<()>
{
    use std::sync::Arc;
    let server = private_valkey::Server::start();
    let (registry, fixture) = w03_support::setup(server.url()).await;
    let cancel = CancellationToken::new();
    let handler = registry.clone();
    let legacy = ssx_mcp::legacy::Legacy::with_factory(
        Arc::new(move |wire, owner| handler.clone().bind_connection(wire, owner)),
        PlanningRegistry::catalogs(),
        "/messages/",
        Duration::from_secs(60),
        cancel.clone(),
    )?;
    let auth = NetworkAuth::Static(ssx_domain::oauth::Secret::new("w03-token".into())?);
    let host = Host::start(auth.mount(legacy.router("/sse")?), cancel).await?;
    let base = format!("http://{}", host.address);
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(reqwest::header::AUTHORIZATION, "Bearer w03-token".parse()?);
    let http = reqwest::Client::builder()
        .no_proxy()
        .default_headers(headers)
        .build()?;
    let mut stream = http.get(format!("{base}/sse")).send().await?;
    let mut pending = Vec::new();
    let (kind, endpoint) = legacy_event(&mut stream, &mut pending).await?;
    assert_eq!(kind, "endpoint");
    let post = format!("{base}{endpoint}");
    let init = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"w03-legacy","version":"1"}}});
    assert!(
        http.post(&post)
            .json(&init)
            .send()
            .await?
            .status()
            .is_success()
    );
    let _ = legacy_event(&mut stream, &mut pending).await?;
    http.post(&post)
        .json(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
        .send()
        .await?;
    let source: Value = serde_json::from_str(include_str!(
        "../../../docs/rust-rewrite/w03/source-observation-001.json"
    ))?;
    let row = &source["observations"][1];
    http.post(&post).json(&json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"slopsearx_plan_query_variants","arguments":row["arguments"]}})).send().await?;
    let (_, text) = legacy_event(&mut stream, &mut pending).await?;
    let response: Value = serde_json::from_str(&text)?;
    assert_eq!(response["result"]["structuredContent"], row["output"]);
    assert_eq!(fixture.calls(), 0);
    drop(stream);
    registry.close().await;
    host.shutdown().await?;
    fixture.service.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn actual_http_default_strategies_deadline_and_idempotent_admission() -> Result<()> {
    let server = private_valkey::Server::start();
    let (registry, fixture) = w03_support::setup(server.url()).await;
    let cancel = CancellationToken::new();
    let auth = NetworkAuth::Static(ssx_domain::oauth::Secret::new("w03-token".into())?);
    let host = Host::start(
        http_router_for(
            registry.clone(),
            PlanningRegistry::catalogs(),
            cancel.clone(),
        )
        .map(|r| auth.mount(r)),
        cancel,
    )
    .await?;
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(reqwest::header::AUTHORIZATION, "Bearer w03-token".parse()?);
    let http = reqwest::Client::builder()
        .no_proxy()
        .default_headers(headers)
        .build()?;
    let client = ()
        .serve(StreamableHttpClientTransport::with_client(
            http,
            StreamableHttpClientTransportConfig::with_uri(format!("http://{}/mcp", host.address)),
        ))
        .await?;
    for (i, strategy) in ["triangulate", "broad", "fresh"].into_iter().enumerate() {
        let args = json!({"question":format!("default source templates {strategy}"),"strategy":strategy,"max_queries":1,"max_engines_per_query":1,"idempotency_key":format!("{strategy}-once"),"deadline":"2099-01-01T00:00:00+00:00"});
        let initial = call(&client, "slopsearx_start_research", args.clone()).await;
        assert_eq!(initial["strategy"], json!(strategy), "{initial:?}");
        assert_eq!(initial["queries"].as_array().unwrap().len(), 1);
        assert_eq!(initial["deadline"].as_str().unwrap().len(), 32);
        let done = settled(&client, &fixture, initial).await;
        assert_eq!(fixture.calls(), i + 1);
        let mut replay = call(&client, "slopsearx_start_research", args).await;
        assert_eq!(
            replay["note"],
            json!("returned existing job for idempotency_key")
        );
        replay.as_object_mut().unwrap().remove("note");
        let mut expected = done.clone();
        expected.as_object_mut().unwrap().remove("note");
        expected.as_object_mut().unwrap().remove("created_at");
        assert_eq!(replay, expected);
        assert_eq!(fixture.calls(), i + 1);
        // Source returns retained ordinary idempotency status before validating
        // new budgets/deadline/plan. These new arguments cannot dispatch work.
        let replay_edited=call(&client,"slopsearx_start_research",json!({"question":"edited replay","strategy":strategy,"idempotency_key":format!("{strategy}-once"),"max_results":0,"deadline":"invalid","initial_plan":[{"query":"forged new query","engines":["wikipedia"],"requires_intent_grant":false}]})).await;
        assert_eq!(replay_edited["job_id"], done["job_id"]);
        assert_eq!(replay_edited["queries"], done["queries"]);
        assert_eq!(replay_edited["budgets"], done["budgets"]);
        assert_eq!(
            replay_edited["note"],
            json!("returned existing job for idempotency_key")
        );
        assert_eq!(fixture.calls(), i + 1);
    }
    // The accepted T06 fake intentionally declares only general categories.
    // Its reference-template scope begins with inactive arxiv, so the same
    // current policy must deny counterevidence atomically before dispatch.
    let reference = call(&client,"slopsearx_start_research",json!({"question":"reference template eligibility","strategy":"counterevidence","max_queries":1,"max_engines_per_query":1})).await;
    assert_eq!(reference["error"]["code"], json!("invalid_scope"));
    assert_eq!(
        reference["error"]["message"],
        json!("unknown or inactive engines: arxiv (inactive)")
    );
    let invalid = call(
        &client,
        "slopsearx_start_research",
        json!({"question":"bad date","deadline":"invalid"}),
    )
    .await;
    assert_eq!(invalid["error"]["code"], json!("invalid_input"));
    let source = call(
        &client,
        "slopsearx_start_research",
        json!({"question":"composition","source":{"kind":"snapshot","id":"forged"}}),
    )
    .await;
    assert_eq!(source["error"]["code"], json!("source_malformed"));
    assert_eq!(
        source["error"]["message"],
        json!("source artifact is malformed")
    );
    assert_eq!(fixture.calls(), 3);
    client.cancel().await?;
    registry.close().await;
    host.shutdown().await?;
    fixture.service.shutdown().await;
    Ok(())
}

// Same appended test source must run against both the published per-start
// runtime and the proposed runtime. No private production API is referenced.
mod bounded_workers {
    use super::*;
    use ssx_application::{NoopSink, PortFuture, SearchEngine, cache::RoutingIdentity};
    use ssx_domain::{
        AdapterResponse, EngineStatus, JobId, SearchRequest, SearchResult, TenantId,
        research::ResearchCeilings,
    };
    use ssx_infra::{
        research_planning::AdaptiveResearch,
        research_runner::RunnerConfig,
        search::{
            EngineBinding, SearchConfig, SearchDependencies, SearchService, SystemSearchClock,
        },
        valkey::research::{JobRead, ResearchStore},
    };
    use std::{
        collections::BTreeMap,
        num::NonZeroU64,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };
    use tokio::sync::{Notify, watch};
    type Client = rmcp::service::RunningService<rmcp::RoleClient, ()>;
    struct HeldEngine {
        active: AtomicUsize,
        peak: AtomicUsize,
        started: AtomicUsize,
        changed: Notify,
        release: watch::Sender<bool>,
    }
    impl HeldEngine {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                active: AtomicUsize::new(0),
                peak: AtomicUsize::new(0),
                started: AtomicUsize::new(0),
                changed: Notify::new(),
                release: watch::channel(false).0,
            })
        }
        async fn started_at_least(&self, expected: usize) {
            loop {
                let changed = self.changed.notified();
                if self.started.load(Ordering::SeqCst) >= expected {
                    return;
                }
                changed.await;
            }
        }
    }
    struct Active<'a>(&'a AtomicUsize);
    impl Drop for Active<'_> {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }
    impl SearchEngine for HeldEngine {
        fn search<'a>(&'a self, request: &'a SearchRequest) -> PortFuture<'a, AdapterResponse> {
            Box::pin(async move {
                let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
                let _active = Active(&self.active);
                self.peak.fetch_max(active, Ordering::SeqCst);
                let number = self.started.fetch_add(1, Ordering::SeqCst) + 1;
                self.changed.notify_waiters();
                let mut release = self.release.subscribe();
                while !*release.borrow() {
                    if release.changed().await.is_err() {
                        break;
                    }
                }
                AdapterResponse {
                    status: EngineStatus::Ok,
                    results: vec![SearchResult {
                        url: format!("https://example.test/bounded/{number}"),
                        title: request.query.clone(),
                        engine: "wikipedia".into(),
                        engines: ["wikipedia".into()].into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                }
            })
        }
    }
    fn args(number: usize) -> Value {
        json!({"question":format!("bounded unique question {number}"),"initial_plan":[{"query":format!("bounded unique query {number}"),"engines":["wikipedia"]}],"max_queries":1,"max_attempts":1,"max_engine_attempts":1,"max_results":10,"idempotency_key":format!("bounded-{number}")})
    }
    async fn client(url: &str) -> Result<Client> {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            reqwest::header::AUTHORIZATION,
            "Bearer w03-bounded".parse()?,
        );
        let http = reqwest::Client::builder()
            .no_proxy()
            .default_headers(headers)
            .build()?;
        Ok(()
            .serve(StreamableHttpClientTransport::with_client(
                http,
                StreamableHttpClientTransportConfig::with_uri(url.to_owned()),
            ))
            .await?)
    }
    async fn host(registry: &PlanningRegistry) -> Result<Host> {
        let stop = CancellationToken::new();
        let auth = NetworkAuth::Static(ssx_domain::oauth::Secret::new("w03-bounded".into())?);
        Host::start(
            http_router_for(registry.clone(), PlanningRegistry::catalogs(), stop.clone())
                .map(|router| auth.mount(router)),
            stop,
        )
        .await
    }
    async fn load(store: &ResearchStore, id: &str) -> ssx_domain::research::ResearchJob {
        match store.load(&JobId::new(id).unwrap()).await {
            JobRead::Found(job) => *job,
            other => panic!("admitted job disappeared: {other:?}"),
        }
    }
    async fn terminal(store: &ResearchStore, id: &str) -> ssx_domain::research::ResearchJob {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let job = load(store, id).await;
                if !["queued", "running"].contains(&job.state.as_str()) {
                    return job;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("durably admitted queued job did not eventually settle")
    }
    fn lease_count(server: &private_valkey::Server, ids: &[String]) -> usize {
        ids.iter()
            .filter(|id| {
                redis::cmd("EXISTS")
                    .arg(format!("mcp:joblease:default:{id}"))
                    .query::<bool>(&mut server.connection())
                    .unwrap()
            })
            .count()
    }
    fn service(fixture: &w03_support::fixture::Fixture, engine: Arc<HeldEngine>) -> SearchService {
        SearchService::new(
            SearchConfig::default(),
            SearchDependencies {
                policy: fixture.policy.clone(),
                engines: BTreeMap::from([(
                    "wikipedia".into(),
                    EngineBinding {
                        engine,
                        generation: "w03-bounded-fixture".into(),
                        timeout: Duration::from_secs(30),
                        scrape: false,
                    },
                )]),
                routing_identity: RoutingIdentity {
                    catalog: None,
                    sensitive: fixture.policy.policy.sensitive_engines.clone(),
                    tier1: fixture.policy.resolver.tier1.clone(),
                    budget: None,
                    ranking_strategy: "presence".into(),
                    work_group_version: "scholarly-work-v3".into(),
                    rerank_identity: None,
                    routing_extension: None,
                },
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
        .unwrap()
    }
    #[tokio::test]
    async fn authenticated_multistart_uses_configured_durable_workers_and_joins_shutdown()
    -> Result<()> {
        // The existing five wire tests use default=1; exercise both configured
        // cardinalities here through separate authenticated transport sessions.
        for workers in [1usize, 2] {
            let server = private_valkey::Server::start();
            let (unused, fixture) = w03_support::setup(server.url()).await;
            unused.close().await;
            let engine = HeldEngine::new();
            let search = service(&fixture, engine.clone());
            let store = ResearchStore::new(fixture.store.clone(), TenantId::new("default")?);
            let planning = AdaptiveResearch::new(
                store.clone(),
                search.clone(),
                fixture.surface.state().snapshots.clone(),
                RunnerConfig {
                    owner: format!("w03-bounded-{workers}"),
                    lease_seconds: NonZeroU64::new(2).unwrap(),
                    poll_interval: Duration::from_millis(10),
                    workers: NonZeroU64::new(workers as u64).unwrap(),
                    ceilings: ResearchCeilings {
                        queries: 20,
                        engines_per_query: 10,
                        results: 500,
                    },
                },
                500,
            )
            .unwrap();
            let registry = PlanningRegistry::new(planning.clone(), fixture.surface.clone());
            let host = host(&registry).await?;
            let url = format!("http://{}/mcp", host.address);
            assert_eq!(
                reqwest::Client::new()
                    .post(&url)
                    .json(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}))
                    .send()
                    .await?
                    .status(),
                401
            );
            assert_eq!(engine.started.load(Ordering::SeqCst), 0);
            let first = client(&url).await?;
            let second = client(&url).await?;
            let mut ids = Vec::new();
            for number in 0..8 {
                let client = if number % 2 == 0 { &first } else { &second };
                let job = call(client, "slopsearx_start_research", args(number)).await;
                ids.push(
                    job["job_id"]
                        .as_str()
                        .expect("admitted start must return durable ID")
                        .to_owned(),
                );
            }
            tokio::time::timeout(Duration::from_secs(5), engine.started_at_least(workers))
                .await
                .expect("workers never reached controlled provider");
            // A finite observation window is not the red oracle: old code must
            // actually enter worker+1's provider future, then fail this bound.
            let overflow = tokio::time::timeout(
                Duration::from_millis(500),
                engine.started_at_least(workers + 1),
            )
            .await
            .is_ok();
            if overflow {
                let observed = engine.peak.load(Ordering::SeqCst);
                engine.release.send_replace(true);
                registry.close().await;
                first.cancel().await?;
                second.cancel().await?;
                host.shutdown().await?;
                search.shutdown().await;
                fixture.service.shutdown().await;
                assert!(
                    observed <= workers,
                    "W03 configured worker bound violated: observed provider peak {observed}, configured {workers}; admitted starts must queue durably"
                );
                return Err("overflow cleanup reached unexpected successful assertion".into());
            }
            assert_eq!(engine.active.load(Ordering::SeqCst), workers);
            assert_eq!(lease_count(&server, &ids), workers);
            let mut running = Vec::new();
            let mut queued = Vec::new();
            for id in &ids {
                let job = load(&store, id).await;
                if job.queries[0].attempts.is_empty() {
                    assert_eq!(job.state, "queued");
                    assert_eq!(job.budget_used.get("attempts").copied().unwrap_or(0), 0);
                    queued.push(id.clone());
                } else {
                    assert_eq!(job.queries[0].attempts.len(), 1);
                    assert_eq!(job.budget_used["attempts"], 1);
                    assert_eq!(job.budget_used["engine_attempts"], 1);
                    running.push(id.clone());
                }
            }
            assert_eq!(running.len(), workers);
            assert_eq!(queued.len(), 8 - workers);
            // Idempotent admission while held neither grows durable identity nor
            // gives the shared pool another supervisor's worth of claims.
            let replay = call(&second, "slopsearx_start_research", args(0)).await;
            assert_eq!(replay["job_id"], ids[0]);
            assert_eq!(store.list_recent(None, 200).await.unwrap().len(), 8);
            assert_eq!(engine.started.load(Ordering::SeqCst), workers);
            // Cancel one queued and one active job; cancellation remains a
            // durable intent, charged attempts are not refunded or duplicated.
            call(&first, "slopsearx_cancel_job", json!({"job_id":queued[0]})).await;
            call(
                &second,
                "slopsearx_cancel_job",
                json!({"job_id":running[0]}),
            )
            .await;
            let cancelled = terminal(&store, &running[0]).await;
            assert_eq!(cancelled.state, "cancelled");
            assert_eq!(cancelled.budget_used["attempts"], 1);
            tokio::time::timeout(Duration::from_secs(5), engine.started_at_least(workers + 1))
                .await
                .unwrap();
            assert!(engine.peak.load(Ordering::SeqCst) <= workers);
            engine.release.send_replace(true);
            for id in &ids {
                let job = terminal(&store, id).await;
                if id == &queued[0] {
                    assert!(job.queries[0].attempts.is_empty());
                } else {
                    assert_eq!(job.queries[0].attempts.len(), 1);
                    assert_eq!(job.budget_used["attempts"], 1);
                    assert_eq!(job.budget_used["engine_attempts"], 1);
                }
                assert!(
                    !job.caller_completed,
                    "worker must not impersonate caller completion"
                );
            }
            assert_eq!(engine.started.load(Ordering::SeqCst), 7);
            registry.close().await;
            assert_eq!(engine.active.load(Ordering::SeqCst), 0);
            assert_eq!(lease_count(&server, &ids), 0);
            first.cancel().await?;
            second.cancel().await?;
            host.shutdown().await?;
            // Restart recovery: a durable job admitted outside this registry is
            // found by successful idempotent replay, without creating a new job.
            let before_recovery = engine.started.load(Ordering::SeqCst);
            let recovery_args = args(100);
            let (queued_job, created) = planning
                .admit(
                    TenantId::new("default")?,
                    &ssx_json::from_str(&recovery_args.to_string())?,
                )
                .await
                .unwrap();
            assert!(created);
            let registry = PlanningRegistry::new(planning.clone(), fixture.surface.clone());
            let recovery_host = super::bounded_workers::host(&registry).await?;
            let recovery_client = client(&format!("http://{}/mcp", recovery_host.address)).await?;
            let replay = call(&recovery_client, "slopsearx_start_research", recovery_args).await;
            assert_eq!(replay["job_id"], queued_job.job_id);
            let recovered = terminal(&store, &queued_job.job_id).await;
            assert_eq!(recovered.state, "succeeded");
            assert_eq!(recovered.queries[0].state, "done");
            assert_eq!(recovered.queries[0].result_count, 1);
            assert!(
                recovered.queries[0]
                    .cursor
                    .as_ref()
                    .is_some_and(|cursor| !cursor.is_empty())
            );
            assert_eq!(recovered.queries[0].attempts.len(), 1);
            assert_eq!(recovered.queries[0].attempts[0].state, "done");
            assert_eq!(
                recovered.queries[0].attempts[0].admitted_result_ids.len(),
                1
            );
            assert_eq!(recovered.budget_used["attempts"], 1);
            assert_eq!(recovered.budget_used["engine_attempts"], 1);
            assert_eq!(recovered.budget_used["results"], 1);
            assert_eq!(
                engine.started.load(Ordering::SeqCst),
                before_recovery + 1,
                "cold replay must execute exactly one actual provider call"
            );
            assert_eq!(store.list_recent(None, 200).await.unwrap().len(), 9);
            // Shutdown while all configured workers hold provider futures. The
            // remaining queue must remain durable, not an in-memory task list.
            engine.release.send_replace(false);
            let before = engine.started.load(Ordering::SeqCst);
            let mut shutdown_ids = Vec::new();
            for number in 200..(200 + workers + 2) {
                let job = call(&recovery_client, "slopsearx_start_research", args(number)).await;
                shutdown_ids.push(job["job_id"].as_str().unwrap().to_owned());
            }
            tokio::time::timeout(
                Duration::from_secs(5),
                engine.started_at_least(before + workers),
            )
            .await
            .unwrap();
            tokio::time::timeout(Duration::from_secs(5), registry.close())
                .await
                .expect("registry close failed to join its pool and owned captures");
            assert_eq!(engine.active.load(Ordering::SeqCst), 0);
            assert_eq!(
                lease_count(&server, &shutdown_ids),
                0,
                "no owned lease remains after joined shutdown"
            );
            let mut retained_queue = 0;
            let mut queued_replays = Vec::new();
            for id in &shutdown_ids {
                let job = load(&store, id).await;
                if job.queries[0].attempts.is_empty() {
                    assert_eq!(job.state, "queued");
                    retained_queue += 1;
                    let number = job
                        .question
                        .split_whitespace()
                        .last()
                        .unwrap()
                        .parse::<usize>()
                        .unwrap();
                    queued_replays.push((id.clone(), args(number)));
                } else {
                    assert_eq!(job.queries[0].attempts.len(), 1);
                    assert_eq!(job.budget_used["attempts"], 1);
                }
            }
            assert_eq!(retained_queue, 2);
            let calls_after_close = engine.started.load(Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert_eq!(
                engine.started.load(Ordering::SeqCst),
                calls_after_close,
                "closed pool must not dispatch queued work"
            );
            assert!(engine.peak.load(Ordering::SeqCst) <= workers);
            recovery_client.cancel().await?;
            recovery_host.shutdown().await?;
            // Queued work survives joined shutdown and executes after replay in
            // a replacement registry, using the same durable job identity.
            engine.release.send_replace(true);
            let registry = PlanningRegistry::new(planning.clone(), fixture.surface.clone());
            let restart_host = super::bounded_workers::host(&registry).await?;
            let restart_client = client(&format!("http://{}/mcp", restart_host.address)).await?;
            let before_restart = engine.started.load(Ordering::SeqCst);
            let (queued_id, queued_args) = queued_replays.last().unwrap().clone();
            let replay = call(&restart_client, "slopsearx_start_research", queued_args).await;
            assert_eq!(replay["job_id"], queued_id);
            for (id, _) in &queued_replays {
                let restored = terminal(&store, id).await;
                assert_eq!(restored.state, "succeeded");
                assert_eq!(restored.queries[0].state, "done");
                assert_eq!(restored.queries[0].result_count, 1);
                assert!(
                    restored.queries[0]
                        .cursor
                        .as_ref()
                        .is_some_and(|cursor| !cursor.is_empty())
                );
                assert_eq!(restored.queries[0].attempts.len(), 1);
                assert_eq!(restored.queries[0].attempts[0].state, "done");
                assert_eq!(restored.queries[0].attempts[0].admitted_result_ids.len(), 1);
                assert_eq!(restored.budget_used["attempts"], 1);
                assert_eq!(restored.budget_used["engine_attempts"], 1);
                assert_eq!(restored.budget_used["results"], 1);
            }
            assert_eq!(
                engine.started.load(Ordering::SeqCst),
                before_restart + queued_replays.len(),
                "restart must execute exactly the retained queued provider calls"
            );
            assert_eq!(
                store.list_recent(None, 200).await.unwrap().len(),
                9 + workers + 2
            );
            registry.close().await;
            assert_eq!(engine.active.load(Ordering::SeqCst), 0);
            assert_eq!(lease_count(&server, &shutdown_ids), 0);
            assert!(engine.peak.load(Ordering::SeqCst) <= workers);
            restart_client.cancel().await?;
            restart_host.shutdown().await?;
            search.shutdown().await;
            fixture.service.shutdown().await;
        }
        Ok(())
    }
}

/// Terminal outcome is distinct from a released authoritative lease.
#[tokio::test]
async fn terminal_budget_completion_waits_for_actual_lease_release_over_http() -> Result<()> {
    use ssx_domain::{AttemptId, JobId, LeaseToken};
    use ssx_infra::{
        search::{SearchClock as _, SystemSearchClock},
        valkey::{Read, TokenSource, research::ResearchStore},
    };
    use std::{num::NonZeroU64, sync::Arc};
    let server = private_valkey::Server::start();
    let (registry, fixture) = w03_support::setup(server.url()).await;
    // Direct execution joins the actual worker retirement before this control
    // takes its independent real lease. No initial observer race can mask red.
    let planning = w03_support::planning(&fixture);
    let tenant = w03_support::tenant();
    let args = json!({"question":"bounded held retirement","max_queries":4,"max_results":1,"initial_plan":[{"query":"bounded","engines":["wikipedia"]}]});
    let admitted = planning
        .start(tenant.clone(), &ssx_json::from_str(&args.to_string())?)
        .await
        .unwrap();
    let (_stop, rx) = tokio::sync::watch::channel(false);
    let terminal = planning
        .run(tenant.clone(), &admitted.job_id, rx)
        .await
        .unwrap();
    assert_eq!(
        terminal.stop_reason.as_deref(),
        Some("result_budget_exhausted")
    );
    let cancel = CancellationToken::new();
    let host = Host::start(
        http_router_for(
            registry.clone(),
            PlanningRegistry::catalogs(),
            cancel.clone(),
        ),
        cancel,
    )
    .await?;
    let client = ()
        .serve(StreamableHttpClientTransport::with_client(
            reqwest::Client::builder().no_proxy().build()?,
            StreamableHttpClientTransportConfig::with_uri(format!("http://{}/mcp", host.address)),
        ))
        .await?;
    let jobs = ResearchStore::new(fixture.store.clone(), tenant);
    let id = JobId::new(&terminal.job_id).unwrap();
    let job_key = ssx_infra::valkey::keys::research("job", jobs.tenant(), id.as_str()).unwrap();
    let lease_key = ssx_infra::valkey::keys::research("lease", jobs.tenant(), id.as_str()).unwrap();
    struct HeldTokens;
    impl TokenSource<JobId> for HeldTokens {
        fn next_token(&mut self) -> LeaseToken<JobId> {
            LeaseToken::new("w03-terminal-retirement-held").unwrap()
        }
    }
    let held = jobs
        .claim_prepared(
            &id,
            "w03-retirement-control",
            NonZeroU64::new(60).unwrap(),
            &mut HeldTokens,
            SystemSearchClock.capture().0,
            || AttemptId::new("w03-retirement-unused-attempt").unwrap(),
            true,
            |_| Ok(()),
        )
        .await
        .unwrap()
        .unwrap();
    let job_before = fixture.store.get(&job_key).await;
    let lease_before = fixture.store.get(&lease_key).await;
    let request = json!({"job_id":terminal.job_id,"subquestion_states":{},"complete":true,"rationale":"bounded evidence is sufficient"});
    let calls_before = fixture.calls();
    let busy = call(&client, "slopsearx_update_research", request.clone()).await;
    let job_after_busy = fixture.store.get(&job_key).await;
    let lease_after_busy = fixture.store.get(&lease_key).await;
    let calls_after_busy = fixture.calls();
    let seen = Arc::new(tokio::sync::Semaphore::new(0));
    let task = {
        let store = fixture.store.clone();
        let key = lease_key.clone();
        let seen = seen.clone();
        let expected = held.token.as_str().as_bytes().to_vec();
        tokio::spawn(async move { lease_released(&store, &key, Some((seen, expected))).await })
    };
    tokio::time::timeout(Duration::from_secs(10), seen.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    jobs.clear_ownership(&id, &held.token).await.unwrap();
    let released = jobs.release(&id, &held.token).await.unwrap();
    let observed_missing = tokio::time::timeout(Duration::from_secs(10), task)
        .await
        .unwrap()
        .unwrap();
    let lease_after_release = fixture.store.get(&lease_key).await;
    let done = call(&client, "slopsearx_update_research", request.clone()).await;
    let replay = call(&client, "slopsearx_update_research", request).await;
    let calls_after_complete = fixture.calls();
    client.cancel().await?;
    registry.close().await;
    host.shutdown().await?;
    fixture.service.shutdown().await;
    // Primary semantic assertions occur only after release, observer join and
    // transport/worker/search cleanup, including in the omission control.
    assert_eq!(released, ssx_infra::valkey::Ownership::Applied);
    assert_eq!(lease_after_release, Read::Missing);
    println!(
        "W03_LEASE_RETIREMENT_CLEANUP token_released=true lease_missing=true observer_joined=true transport_closed=true workers_joined=true search_closed=true"
    );
    assert!(
        observed_missing,
        "terminal completion requires an actual missing-lease witness after release and join"
    );
    assert!(matches!(job_before, Read::Found(_)));
    assert_eq!(
        lease_before,
        Read::Found(held.token.as_str().as_bytes().to_vec())
    );
    assert_eq!(
        busy,
        json!({"error":{"code":"job_busy","message":"job is owned by a live worker; retry the progress update later"}}),
        "busy_response={}",
        bounded_body(&busy)
    );
    assert_eq!(job_after_busy, job_before);
    assert_eq!(lease_after_busy, lease_before);
    assert_eq!(calls_after_busy, calls_before);
    assert_eq!(
        done["stop_reason"],
        json!("result_budget_exhausted"),
        "completion_response={}",
        bounded_body(&done)
    );
    assert_eq!(
        done["caller_completed"],
        json!(true),
        "completion_response={}",
        bounded_body(&done)
    );
    let [query] = terminal.queries.as_slice() else {
        panic!("expected exactly one retained query");
    };
    let [attempt] = query.attempts.as_slice() else {
        panic!("expected exactly one retained attempt");
    };
    let query_id = query.query_id.as_deref().expect("retained raw query ID");
    assert_eq!(attempt.query_id.as_deref(), Some(query_id));
    assert_eq!(query_id.len(), 12);
    assert!(
        query_id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    );
    // Compare the entire retained query and attempt after independently applying
    // the public ID spelling. The lease and durable-byte checks above stay raw.
    let mut expected = serde_json::to_value(ssx_infra::research_planning::job_summary(&terminal))?;
    let public_id = format!("ssx-{query_id}");
    expected["queries"][0]["query_id"] = json!(public_id);
    expected["queries"][0]["attempts"][0]["query_id"] = json!(public_id);
    assert_eq!(done["queries"], expected["queries"]);
    assert_eq!(done["budgets"], expected["budgets"]);
    assert_eq!(replay, done);
    assert_eq!(calls_after_complete, calls_before);
    println!(
        "W03_TERMINAL_LEASE_RELEASE actual_held_token_observed=true busy_exact=true busy_record_and_lease_unchanged=true missing_observed=true observer_joined=true completion_replayed=true cleanup_complete=true"
    );
    Ok(())
}
