//! O01 legacy-shaped observations and actual native telemetry delivery.
use super::persistence::{Store, server_ms};
use serde_json::{Value, json};
use ssx_application::{Audit, Metrics, health::OutcomeOrigin};
use ssx_domain::{
    AdapterResponse, EngineOutcome, EngineStatus, FiniteF64, SearchRequest, SearchResponse,
    SearchResult,
};
use ssx_infra::observability::{Options, Telemetry};
use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::{UnixListener, UnixStream},
    time::timeout,
};

const LEGACY_STREAM: &str = "query_audit:2024-01-02";
const LEGACY_STATS: &str = "engine_stats:wikipedia:2024-01-02";
const LEGACY_ID: &str = "1704153600100-0";
const RETENTION_MS: i64 = 7_776_000_000;
const UNKNOWN: &str = "g04:uncertain-observation";
const OUTER_BOUND: Duration = Duration::from_secs(6);

fn deadline(store: &Store<'_>, key: &str) -> i64 {
    redis::cmd("PEXPIRETIME")
        .arg(key)
        .query(&mut store.connection())
        .unwrap()
}

fn stats(store: &Store<'_>, key: &str) -> BTreeMap<String, i64> {
    redis::cmd("HGETALL")
        .arg(key)
        .query(&mut store.connection())
        .unwrap()
}

fn audit_fields(store: &Store<'_>, key: &str) -> Vec<(String, BTreeMap<String, String>)> {
    redis::cmd("XRANGE")
        .arg(key)
        .arg("-")
        .arg("+")
        .query::<redis::streams::StreamRangeReply>(&mut store.connection())
        .unwrap()
        .ids
        .into_iter()
        .map(|row| {
            let fields = row
                .map
                .into_iter()
                .map(|(name, value)| {
                    let value: String = redis::from_redis_value(value).unwrap();
                    (name, value)
                })
                .collect();
            (row.id, fields)
        })
        .collect()
}

fn keys(store: &Store<'_>, prefix: &str) -> Vec<String> {
    redis::cmd("KEYS")
        .arg(format!("{prefix}*"))
        .query(&mut store.connection())
        .unwrap()
}

pub fn seed_legacy(store: &Store<'_>) -> Value {
    let fields = [
        ("query", "G04 historical synthetic query"),
        ("client_ip", "192.0.2.19"),
        ("timestamp", "2024-01-02T00:00:00.100Z"),
        ("engines", "wikipedia,brave,openalex"),
        ("engines_ok", "1"),
        ("engines_error", "1"),
        ("engines_timeout", "1"),
        ("total_results", "3"),
        ("latency_ms", "112.0"),
    ];
    let counter_fields = [
        ("queries", 3),
        ("results_returned", 3),
        ("errors", 1),
        ("rate_limited", 1),
        ("total_latency_ms", 112),
        ("total_score", 125),
    ];
    let mut conn = store.connection();
    let before = server_ms(&mut conn);
    let mut stream = redis::cmd("XADD");
    stream
        .arg(LEGACY_STREAM)
        .arg("MAXLEN")
        .arg("~")
        .arg(10_000)
        .arg(LEGACY_ID);
    for (field, value) in fields {
        stream.arg(field).arg(value);
    }
    assert_eq!(stream.query::<String>(&mut conn).unwrap(), LEGACY_ID);
    let mut hash = redis::cmd("HSET");
    hash.arg(LEGACY_STATS);
    for (field, value) in counter_fields {
        hash.arg(field).arg(value);
    }
    assert_eq!(hash.query::<u8>(&mut conn).unwrap(), 6);
    for key in [LEGACY_STREAM, LEGACY_STATS] {
        assert_eq!(
            redis::cmd("PEXPIRE")
                .arg(key)
                .arg(RETENTION_MS)
                .query::<u8>(&mut conn)
                .unwrap(),
            1
        );
        let actual = deadline(store, key);
        assert!((before + RETENTION_MS..=server_ms(&mut conn) + RETENTION_MS).contains(&actual));
    }
    let rows = audit_fields(store, LEGACY_STREAM);
    assert_eq!(
        rows,
        [(
            LEGACY_ID.into(),
            fields
                .into_iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect()
        )]
    );
    let counters = stats(store, LEGACY_STATS);
    assert_eq!(
        counters,
        counter_fields
            .into_iter()
            .map(|(k, v)| (k.into(), v))
            .collect()
    );
    json!({
        "stream":{"key":LEGACY_STREAM,"entries":rows,"deadline_ms":deadline(store,LEGACY_STREAM)},
        "hash":{"key":LEGACY_STATS,"fields":counters,"deadline_ms":deadline(store,LEGACY_STATS)}
    })
}

fn url(store: &Store<'_>) -> String {
    format!("unix://{}", store.socket().display())
}

fn request() -> SearchRequest {
    SearchRequest {
        query: "G04 native secret-shaped synthetic query".into(),
        client_identifier: Some("192.0.2.21".into()),
        ..Default::default()
    }
}

fn response() -> SearchResponse {
    SearchResponse {
        engine_outcomes: vec![EngineOutcome {
            engine: "wikipedia".into(),
            status: "ok".into(),
            result_count: 1,
            ..Default::default()
        }],
        ..Default::default()
    }
}

async fn acknowledged_telemetry(store: &Store<'_>) {
    let telemetry = Telemetry::new(
        Options::default(),
        Some(&url(store)),
        vec!["wikipedia".into()],
        vec![],
    )
    .unwrap();
    telemetry.query(&request(), &response(), Duration::from_millis(12));
    telemetry.query(
        &request(),
        &SearchResponse {
            cached: true,
            ..response()
        },
        Duration::from_millis(99),
    );
    let observed = AdapterResponse {
        results: vec![SearchResult {
            score: FiniteF64::new(0.125).unwrap(),
            ..Default::default()
        }],
        latency_ms: FiniteF64::new(12.9).unwrap(),
        ..Default::default()
    };
    let error = AdapterResponse {
        latency_ms: FiniteF64::new(25.1).unwrap(),
        status: EngineStatus::Error,
        ..Default::default()
    };
    telemetry.engine_outcome("wikipedia", &observed, OutcomeOrigin::AdapterReturned);
    telemetry.engine_outcome("wikipedia", &error, OutcomeOrigin::AdapterReturned);
    telemetry.engine_outcome("wikipedia", &error, OutcomeOrigin::CallerCancelled);
    telemetry.shutdown().await;
    assert_eq!(telemetry.delivery.written.load(Ordering::Relaxed), 3);
    assert_eq!(telemetry.delivery.failed.load(Ordering::Relaxed), 0);
    assert_eq!(telemetry.delivery.dropped.load(Ordering::Relaxed), 0);
}

// Forward the exact telemetry transaction to the private Valkey, then suppress
// its reply. The observation exists to the verifier, but the writer cannot
// classify the write as successful and must not issue it again.
async fn lose_commit_reply(listener: UnixListener, upstream_path: std::path::PathBuf) -> usize {
    let (mut client, _) = listener.accept().await.unwrap();
    let mut upstream = UnixStream::connect(upstream_path).await.unwrap();
    let (mut requests, mut replies) = client.split();
    let (mut results, mut commands) = upstream.split();
    let sent_commit = AtomicBool::new(false);
    let withheld = AtomicBool::new(false);
    let send = async {
        const EXEC: &[u8] = b"$4\r\nEXEC\r\n";
        let mut tail = Vec::new();
        let mut commit_count = 0;
        let mut buffer = [0; 8192];
        loop {
            let n = requests.read(&mut buffer).await.unwrap();
            if n == 0 {
                return commit_count;
            }
            tail.extend_from_slice(&buffer[..n]);
            let new_commits = tail
                .windows(EXEC.len())
                .filter(|window| *window == EXEC)
                .count();
            if new_commits != 0 {
                commit_count += new_commits;
                sent_commit.store(true, Ordering::SeqCst);
            }
            if tail.len() >= EXEC.len() {
                tail.drain(..tail.len() + 1 - EXEC.len());
            }
            commands.write_all(&buffer[..n]).await.unwrap();
        }
    };
    let receive = async {
        let mut buffer = [0; 8192];
        loop {
            let n = results.read(&mut buffer).await.unwrap();
            if n == 0 {
                return;
            }
            if sent_commit.load(Ordering::SeqCst) {
                withheld.store(true, Ordering::SeqCst);
            } else {
                replies.write_all(&buffer[..n]).await.unwrap();
            }
        }
    };
    let count = tokio::select! {
        count = send => count,
        () = receive => panic!("private telemetry upstream closed early"),
    };
    assert!(withheld.load(Ordering::SeqCst));
    count
}

async fn interrupted_telemetry(store: &Store<'_>) {
    let path = store.socket().with_file_name("proxy.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let session = tokio::spawn(lose_commit_reply(listener, store.socket()));
    let telemetry = Telemetry::new(
        Options {
            operation_timeout: Duration::from_millis(900),
            ..Default::default()
        },
        Some(&format!("unix://{}", path.display())),
        vec!["wikipedia".into()],
        vec![],
    )
    .unwrap();
    telemetry.query(&request(), &response(), Duration::from_millis(19));
    telemetry.shutdown().await;
    assert_eq!(telemetry.delivery.written.load(Ordering::Relaxed), 0);
    assert_eq!(telemetry.delivery.failed.load(Ordering::Relaxed), 1);
    assert_eq!(telemetry.delivery.dropped.load(Ordering::Relaxed), 0);
    drop(telemetry);
    let mut session = session;
    let command_count = match timeout(OUTER_BOUND, &mut session).await {
        Ok(result) => result.unwrap(),
        Err(error) => {
            session.abort();
            let _ = session.await;
            panic!("private telemetry proxy did not close: {error}");
        }
    };
    assert_eq!(command_count, 1);
    let encoded = json!({"outcome":"unknown-to-writer","retries":0,"operator_fixture_only":true});
    let receipt: String = redis::cmd("SET")
        .arg(UNKNOWN)
        .arg(encoded.to_string())
        .arg("NX")
        .query(&mut store.connection())
        .unwrap();
    assert_eq!(receipt, "OK");
}

pub async fn exercise(store: &Store<'_>) -> Value {
    let before = server_ms(&mut store.connection());
    acknowledged_telemetry(store).await;
    interrupted_telemetry(store).await;
    let upper = server_ms(&mut store.connection()) + RETENTION_MS;
    let mut native_streams = BTreeMap::new();
    let mut latency = Vec::new();
    for key in keys(store, "query_audit:")
        .into_iter()
        .filter(|key| key != LEGACY_STREAM)
    {
        let at = deadline(store, &key);
        assert!((before + RETENTION_MS..=upper).contains(&at));
        let entries = audit_fields(store, &key);
        for (_, field) in &entries {
            assert_eq!(field["query"], "[redacted]");
            assert_eq!(field["client_ip"], "[redacted]");
            assert_eq!(field["engines"], "wikipedia");
            assert_eq!(field["total_results"], "1");
            assert_eq!(field["engines_ok"], "1");
            latency.push(field["latency_ms"].clone());
        }
        native_streams.insert(key, json!({"entries":entries,"deadline_ms":at}));
    }
    latency.sort_unstable();
    assert_eq!(latency, ["12.0", "19.0"]);
    let mut native_stats = BTreeMap::new();
    let mut counts = BTreeMap::<String, i64>::new();
    for key in keys(store, "engine_stats:wikipedia:")
        .into_iter()
        .filter(|key| key != LEGACY_STATS)
    {
        let at = deadline(store, &key);
        assert!((before + RETENTION_MS..=upper).contains(&at));
        let fields = stats(store, &key);
        for (field, value) in &fields {
            *counts.entry(field.clone()).or_default() += value;
        }
        native_stats.insert(key, json!({"fields":fields,"deadline_ms":at}));
    }
    assert_eq!(
        counts,
        BTreeMap::from([
            ("queries".into(), 2),
            ("results_returned".into(), 1),
            ("errors".into(), 1),
            ("rate_limited".into(), 0),
            ("total_latency_ms".into(), 37),
            ("total_score".into(), 125),
        ])
    );
    assert!(keys(store, "engine_stats:g04-never-observed:").is_empty());
    json!({"native_streams":native_streams,"native_stats":native_stats,
        "acknowledged_deliveries":3,"unknown_observation_retries":0,
        "unknown_to_writer":true,"unknown_committed_rows":1,"missing_stats_remain_absent":true})
}
