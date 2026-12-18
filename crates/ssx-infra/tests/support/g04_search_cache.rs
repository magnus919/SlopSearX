//! Recomputable state, immutable evidence, and packaged GitHub cache authority.
#[path = "owned_loopback_fixture.rs"]
#[allow(dead_code)] // This fixture stops its listener after the cache reads.
mod owned_loopback_fixture;

use crate::{
    fixture::*,
    persistence::{Binary, Store, server_ms, sha256},
};
use owned_loopback_fixture::OwnedLoopback;
use serde_json::json;
use ssx_application::{
    cache::{
        AnswerCache, CacheAdmission, CacheEntry, CacheKeyInput, CacheTtls, CacheWriteOutcome,
        CanonicalCache, RoutingBudgetIdentity, RoutingIdentity, SearchCacheKey, answer_key,
        composed_key, source_base_key,
    },
    policy::{ScopeProposal, SearchPolicy},
    scope::ScopeResolver,
    snapshot::SnapshotLookup,
};
use ssx_config::{Config, EngineConfig, Secret};
use ssx_domain::{
    SearchRequest,
    rate::{EngineKey, QuotaConfig},
};
use ssx_infra::{
    search::Suggestions,
    suggest::{SuggestionService, cache_key as suggestion_key},
    valkey::{
        Valkey,
        cache::ValkeyCache,
        rate::DistributedQuota,
        search_runtime::{RuntimeSearchSettings, SearchRuntime, assemble_search},
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

const GITHUB_QUERY: &str = "g04 offline github";
const SUGGESTION_QUERY: &str = "g04 cached suggestion";
const PROVIDER_SUGGESTION: &str = "fixture fallback suggestion";

async fn restored_suggestion_probe(backend: Arc<Valkey>) -> serde_json::Value {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let counts = Arc::new([AtomicUsize::new(0), AtomicUsize::new(0)]);
    let observed = counts.clone();
    let fixture: OwnedLoopback<()> = OwnedLoopback::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut headers = Vec::new();
            {
                let mut reader = BufReader::new(&mut socket).take(4096);
                while !headers.ends_with(b"\r\n\r\n") {
                    assert!(reader.read_until(b'\n', &mut headers).await.unwrap() > 0);
                }
            }
            let (index, body) = if headers.starts_with(b"GET /brave?") {
                (0, json!({"results":[]}))
            } else {
                assert!(headers.starts_with(b"GET /duckduckgo?"));
                (1, json!(["g04", [PROVIDER_SUGGESTION]]))
            };
            observed[index].fetch_add(1, Ordering::SeqCst);
            let body = serde_json::to_vec(&body).unwrap();
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            socket.write_all(header.as_bytes()).await.unwrap();
            socket.write_all(&body).await.unwrap();
            socket.shutdown().await.unwrap();
        }
    });

    let service = |store| {
        SuggestionService::with_endpoints(
            "g04-fixture-token".into(),
            store,
            format!("http://{address}/brave"),
            format!("http://{address}/duckduckgo"),
        )
    };
    let measure = || counts.each_ref().map(|count| count.load(Ordering::SeqCst));
    let uncached = service(None);
    let control = uncached.fetch(QUERY).await;
    assert_eq!(control, [PROVIDER_SUGGESTION]);
    uncached.shutdown().await;
    let control_requests = measure();
    assert_eq!(control_requests, [1, 1]);

    let restored = service(Some(backend));
    assert!(restored.fetch(QUERY).await.is_empty());
    let after_empty = measure();
    assert_eq!(after_empty, control_requests);
    assert_eq!(
        restored.fetch(SUGGESTION_QUERY).await,
        ["fixture suggestion"]
    );
    restored.shutdown().await;
    let after_populated = measure();
    assert_eq!(after_populated, after_empty);
    assert_eq!(fixture.stop_and_join().await, None);
    let request_counts = |start: [usize; 2], end: [usize; 2]| json!({"brave":end[0] - start[0],"duckduckgo":end[1] - start[1]});
    json!({
        "uncached_result":control,
        "uncached_requests":request_counts([0, 0], control_requests),
        "restored_empty_requests":request_counts(control_requests, after_empty),
        "restored_populated_requests":request_counts(after_empty, after_populated)
    })
}

fn routing(runtime: &SearchRuntime) -> RoutingIdentity {
    let policy = &runtime.policy;
    RoutingIdentity {
        catalog: None,
        sensitive: policy.policy.sensitive_engines.clone(),
        tier1: policy.resolver.tier1.clone(),
        budget: policy
            .resolver
            .budget
            .as_ref()
            .map(|budget| RoutingBudgetIdentity {
                max_engines: budget.max_engines,
                max_cost_class: budget.max_cost_class.clone(),
                coverage_target: budget.coverage_target,
            }),
        ranking_strategy: runtime.config.ranking.strategy.clone(),
        work_group_version: "scholarly-work-v3".into(),
        rerank_identity: None,
        routing_extension: None,
    }
}

// Two narrowly scoped source-bound key inputs. The current key must hit
// through the real runtime before a miss with the legacy key is counted.
fn github_key(runtime: &SearchRuntime, request: &SearchRequest, epoch: &str) -> SearchCacheKey {
    let github = "github".to_owned();
    let fingerprint = sha256(&serde_json::to_vec(&runtime.config.engines.get(&github)).unwrap());
    let generation = format!("{}:{fingerprint}{epoch}", env!("CARGO_PKG_VERSION"));
    let mut routing = routing(runtime);
    let with_health = routing
        .budget
        .as_ref()
        .is_some_and(|budget| budget.max_engines > 0);
    let eligibility = runtime
        .policy
        .catalog
        .engines()
        .iter()
        .map(|engine| {
            (
                &engine.name,
                engine.active,
                engine.enabled,
                engine.auth_ready,
                engine.circuit_open,
                &engine.cost_class,
                with_health.then_some((&engine.health_status, engine.health_stale)),
            )
        })
        .collect::<Vec<_>>();
    let proposal = ScopeProposal::generic(request.clone());
    let scope = runtime.policy.preview(&proposal).unwrap().scope;
    assert_eq!(scope.selected_engines, ["github"]);
    routing.routing_extension = Some(
        ssx_json::to_string(&(
            &routing.routing_extension,
            [(&github, &generation)],
            eligibility,
            &scope.selected_engines,
            &scope.jev_scores,
            None::<String>,
            &request.page,
        ))
        .unwrap(),
    );
    composed_key(
        &CacheKeyInput {
            query: request.query.clone(),
            language: request.language.clone(),
            safesearch: request.safesearch.into(),
            engines: request.engines.clone().unwrap(),
            page: request.page.as_number().clone(),
            ..Default::default()
        },
        &routing,
        request.interactive_timeout_ms,
        request.generate_suggestions,
    )
}

async fn github_runtime(runtime: &Store<'_>, token: Option<&str>) -> SearchRuntime {
    let mut config = Config::default();
    let mut github = EngineConfig {
        base_url: "https://127.0.0.1:1".into(),
        ..Default::default()
    };
    if let Some(token) = token {
        github.api_key = Secret::new(Some(token.to_owned()));
    }
    config.engines.insert("github".into(), github);
    let env = BTreeMap::new();
    let settings = RuntimeSearchSettings::from_environment(&env, &config.ranking.strategy).unwrap();
    assemble_search(
        runtime.native(),
        config,
        &BTreeSet::from(["github".into()]),
        settings,
        SearchPolicy::default(),
        ScopeResolver::default(),
        CacheTtls::default(),
    )
    .await
    .unwrap()
}

async fn github_cache_boundary(runtime: &Store<'_>) {
    let anonymous = github_runtime(runtime, None).await;
    let original = github_runtime(runtime, Some("fixture-original-credential")).await;
    let rotated = github_runtime(runtime, Some("fixture-rotated-credential")).await;
    let request = SearchRequest {
        query: GITHUB_QUERY.into(),
        engines: Some(vec!["github".into()]),
        ..Default::default()
    };
    let old = github_key(&original, &request, "");
    let current = github_key(&anonymous, &request, ":authorization-v1");
    assert_eq!(old, github_key(&anonymous, &request, ""));
    assert_eq!(
        current,
        github_key(&original, &request, ":authorization-v1")
    );
    assert_eq!(current, github_key(&rotated, &request, ":authorization-v1"));
    assert_ne!(old, current);

    // The shared production admission path denies GitHub before an HTTP request.
    let engine = EngineKey::new("github").unwrap();
    let quota = DistributedQuota::new(runtime.native(), QuotaConfig::new(60.0, 60.0).unwrap());
    assert_eq!(quota.publish_cooldown(&engine, 180.0).await.unwrap(), 180);
    let cache = CanonicalCache::new(
        Arc::new(ValkeyCache::new(runtime.native())),
        CacheTtls::default(),
    );
    for (key, title) in [
        (&old, "retired authenticated fixture"),
        (&current, "current anonymous fixture"),
    ] {
        assert_eq!(
            cache
                .write(
                    key,
                    &canonical(GITHUB_QUERY, "github", title),
                    &[],
                    CacheAdmission::Complete
                )
                .await,
            CacheWriteOutcome::Stored
        );
    }
    let candidate = anonymous
        .search
        .search(ScopeProposal::generic(request.clone()))
        .await
        .unwrap();
    assert!(candidate.cached);
    assert_eq!(candidate.results[0].title, "current anonymous fixture 1");
    let old_payload = raw(runtime, old.as_str());
    for configured in [&original, &rotated] {
        let denied = configured
            .search
            .search(ScopeProposal::generic(request.clone()))
            .await
            .unwrap();
        assert!(!denied.cached);
        assert!(denied.results.is_empty());
        assert_eq!(denied.engine_outcomes.len(), 1);
        assert_eq!(denied.engine_outcomes[0].status, "rate_limited");
    }
    assert_eq!(
        redis::cmd("DEL")
            .arg(current.as_str())
            .query::<usize>(&mut runtime.connection())
            .unwrap(),
        1
    );
    let cold = anonymous
        .search
        .search(ScopeProposal::generic(request))
        .await
        .unwrap();
    assert!(!cold.cached);
    assert!(cold.results.is_empty());
    assert_eq!(cold.engine_outcomes.len(), 1);
    assert_eq!(cold.engine_outcomes[0].status, "rate_limited");
    assert_eq!(raw(runtime, old.as_str()), old_payload);
    for runtime in [anonymous, original, rotated] {
        runtime.shutdown().await.unwrap();
    }
}

#[tokio::test]
#[ignore = "run the G04 gate with pinned private Valkey"]
async fn g04_search_cache_recompute_and_snapshot_preservation() {
    let binary = Binary::pinned();
    let mut primary = Store::start(&binary, None);
    let epoch = server_ms(&mut primary.connection()).div_euclid(1000) as f64;
    let backend = primary.native();
    let (snapshot, snapshot_key) = write_snapshot(&backend, now(epoch)).await;
    let fixture = canonical(QUERY, "fixture", "canonical cold replay");
    let request = CacheKeyInput {
        query: QUERY.into(),
        ..Default::default()
    };
    let legacy_key = source_base_key(&request);
    let identity = RoutingIdentity {
        catalog: None,
        sensitive: BTreeSet::new(),
        tier1: BTreeSet::new(),
        budget: None,
        ranking_strategy: "presence".into(),
        work_group_version: "scholarly-work-v3".into(),
        rerank_identity: None,
        routing_extension: None,
    };
    let native_key = composed_key(&request, &identity, None, false);
    let answer = answer_key(QUERY);
    let suggestions = suggestion_key(QUERY);
    let positive_suggestions = suggestion_key(SUGGESTION_QUERY);
    let cache = CanonicalCache::new(
        Arc::new(ValkeyCache::new(backend.clone())),
        CacheTtls::default(),
    );
    assert!(cache.read(&native_key, false).await.is_none());
    assert_eq!(
        cache
            .write(&legacy_key, &fixture, &[], CacheAdmission::Complete)
            .await,
        CacheWriteOutcome::Stored
    );
    assert!(cache.read(&native_key, false).await.is_none());
    assert_eq!(
        cache
            .write(&native_key, &fixture, &[], CacheAdmission::Complete)
            .await,
        CacheWriteOutcome::Stored
    );
    let answers = AnswerCache::new(Arc::new(ValkeyCache::new(backend.clone())), ttl(3600));
    answers
        .set(QUERY, &ssx_json::json!({"answer":"fixture answer"}))
        .await
        .unwrap();
    // Simulated prior cache publication. A cache-hit through the real native
    // suggestion service must avoid calling either provider.
    backend
        .put(&suggestions, br#"{"suggestions":[]}"#, ttl(1790))
        .await
        .unwrap();
    backend
        .put(
            &positive_suggestions,
            br#"{"suggestions":["fixture suggestion"]}"#,
            ttl(1800),
        )
        .await
        .unwrap();
    let allowed = BTreeSet::from([
        snapshot_key.clone(),
        legacy_key.to_string(),
        native_key.to_string(),
        answer.clone(),
        suggestions.clone(),
        positive_suggestions.clone(),
    ]);
    let warm = inventory(&primary, &allowed).unwrap();
    assert_eq!(warm.len(), 6);
    assert!(
        (1_798_000..=1_802_000)
            .contains(&(warm[&positive_suggestions].1 - (epoch * 1000.0) as i64))
    );
    let (restored, proof) = recover(&binary, &mut primary, &allowed);
    let backend = restored.native();
    let cache = CanonicalCache::new(
        Arc::new(ValkeyCache::new(backend.clone())),
        CacheTtls::default(),
    );
    let answer_cache = AnswerCache::new(Arc::new(ValkeyCache::new(backend.clone())), ttl(3600));
    let CacheEntry::Canonical(full) = cache.read(&native_key, false).await.unwrap() else {
        panic!("expected complete retained canonical entry");
    };
    let view = full.view(BTreeSet::from(["results".into()]), Some(1), true);
    assert_eq!(view.results().len(), 1);
    assert_eq!(view.canonical().response().results.len(), 2);
    assert_eq!(
        answer_cache.get(QUERY).await.unwrap()["answer"],
        ssx_json::json!("fixture answer")
    );
    let suggestion_probe = restored_suggestion_probe(backend).await;
    assert_eq!(inventory(&restored, &allowed).unwrap(), warm);

    assert_eq!(
        redis::cmd("DEL")
            .arg(
                [
                    legacy_key.as_str(),
                    native_key.as_str(),
                    &answer,
                    &suggestions,
                    &positive_suggestions
                ]
                .as_slice()
            )
            .query::<usize>(&mut restored.connection())
            .unwrap(),
        5
    );
    assert!(cache.read(&legacy_key, false).await.is_none());
    assert!(cache.read(&native_key, false).await.is_none());
    assert!(answer_cache.get(QUERY).await.is_none());
    let cold = inventory(&restored, &allowed).unwrap();
    assert_eq!(
        cold,
        Inventory::from([(snapshot_key.clone(), warm[&snapshot_key].clone())])
    );
    assert_eq!(
        cache
            .write(&native_key, &fixture, &[], CacheAdmission::Complete)
            .await,
        CacheWriteOutcome::Stored
    );
    assert_eq!(
        cache.read(&native_key, false).await,
        Some(CacheEntry::Canonical(fixture))
    );
    let scope = snapshots(&restored, epoch + 1.0);
    assert!(
        matches!(scope.read(&snapshot).await, SnapshotLookup::Found(value) if value.id() == &snapshot && value.total() == 2)
    );
    assert_eq!(
        inventory(&restored, &allowed).unwrap()[&snapshot_key],
        warm[&snapshot_key]
    );

    github_cache_boundary(&restored).await;
    publish(
        "cache_recompute",
        proof,
        json!({
            "query":QUERY,"snapshot_id":snapshot.as_str(),"snapshot_sha256":sha256(&raw(&restored, &snapshot_key)),
            "snapshot_deadline_ms":warm[&snapshot_key].1,"read_at":epoch+1.0,
            "legacy_key":legacy_key.as_str(),"native_key":native_key.as_str(),"answer_key":answer,
            "suggestion_key":suggestions, "positive_suggestion_key":positive_suggestions,
            "positive_suggestion_query":SUGGESTION_QUERY, "suggestion_probe":suggestion_probe,
            "cache_deadlines_ms":[warm[legacy_key.as_str()].1,warm[native_key.as_str()].1,warm[&answer].1,warm[&suggestions].1,warm[&positive_suggestions].1],
            "controlled_recompute_only":true,
            "controls":["separate_search_keys","unsliced_view","compatible_answer_and_suggestion_hits",
                "exact_cache_key_drain","snapshot_unchanged","native_cache_repopulated",
                "old_github_auth_cache_isolated_from_anonymous","configured_github_cache_bypass_after_rotation"]
        }),
    );
}
