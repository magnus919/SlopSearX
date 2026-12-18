//! Packaged research worker against a private Valkey and loopback provider fixtures.
#![cfg(unix)]

#[path = "../../ssx-infra/tests/support/packaged_loopback.rs"]
mod packaged_loopback;

use ssx_domain::{
    FiniteF64, JobId, TenantId,
    research::{ResearchJob, ResearchQuery},
};
use ssx_infra::valkey::{
    Valkey,
    research::{JobRead, ResearchStore},
};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const WORKER: &str = env!("CARGO_BIN_EXE_ssx-worker");
const DEADLINE: Duration = Duration::from_secs(20);

struct Scratch(PathBuf);
impl Scratch {
    fn create() -> Self {
        let root = std::env::var_os("SLOPSEARX_TEST_TEMP_ROOT")
            .or_else(|| std::env::var_os("RUNNER_TEMP"))
            .map(PathBuf::from)
            .expect("private fixture root required");
        assert!(root.is_absolute() && root.is_dir());
        static NEXT_FIXTURE: AtomicUsize = AtomicUsize::new(0);
        let scope = NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed);
        let path = root.join(format!("o04-worker-{}-{scope}", std::process::id()));
        fs::create_dir(&path).expect("create private fixture directory");
        Self(path)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn private_valkey(dir: &Path) -> (Process, PathBuf) {
    let executable = std::env::var_os("SLOPSEARX_TEST_VALKEY_SERVER")
        .expect("pinned private Valkey executable required");
    let socket = dir.join("v");
    let mut process = Process(
        Command::new(executable)
            .args([
                "--port",
                "0",
                "--save",
                "",
                "--appendonly",
                "no",
                "--daemonize",
                "no",
                "--unixsocketperm",
                "700",
                "--dir",
            ])
            .arg(dir)
            .arg("--unixsocket")
            .arg(&socket)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .expect("start disposable Valkey"),
    );
    let end = Instant::now() + DEADLINE;
    while UnixStream::connect(&socket).is_err() {
        assert!(
            process.0.try_wait().unwrap().is_none(),
            "Valkey exited early"
        );
        assert!(Instant::now() < end, "Valkey startup deadline exceeded");
        thread::sleep(Duration::from_millis(10));
    }
    (process, socket)
}

fn upstream_fixture(
    bodies: &'static [&'static str],
    bearer: Option<&'static str>,
    content_type: &'static str,
) -> (SocketAddr, thread::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let worker = thread::spawn(move || {
        let mut requests = Vec::new();
        for body in bodies {
            let end = Instant::now() + DEADLINE;
            let mut stream = loop {
                assert!(Instant::now() < end, "upstream fixture request timeout");
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5))
                    }
                    Err(error) => panic!("fixture accept: {error}"),
                }
            };
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            stream
                .set_write_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(&stream);
            let mut request = String::new();
            reader.read_line(&mut request).unwrap();
            requests.push(request);
            let mut authorized = false;
            let expected = bearer.map(|key| format!("Bearer {key}"));
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
                if let Some((name, value)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("authorization")
                {
                    authorized = expected.as_deref() == Some(value.trim());
                }
            }
            assert_eq!(
                authorized,
                bearer.is_some(),
                "private fixture authorization placement"
            );
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        }
        requests
    });
    (address, worker)
}

fn seed(tenant: &str, job_id: &str) -> ResearchJob {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64();
    ResearchJob {
        job_id: job_id.into(),
        tenant: tenant.into(),
        question: "fixture query".into(),
        strategy: "triangulate".into(),
        budget_limits: BTreeMap::from([
            ("queries".into(), 1),
            ("engines_per_query".into(), 1),
            ("attempts".into(), 1),
            ("engine_attempts".into(), 1),
            ("results".into(), 10),
        ]),
        budget_used: BTreeMap::from([
            ("attempts".into(), 0),
            ("engine_attempts".into(), 0),
            ("results".into(), 0),
        ]),
        created_at: FiniteF64::new(now).unwrap(),
        deadline: FiniteF64::new(now + 90.0).unwrap(),
        queries: vec![ResearchQuery {
            query: "fixture query".into(),
            intent: "web".into(),
            engines: vec!["wikipedia".into()],
            requires_intent_grant: false,
            ..Default::default()
        }],
        ..Default::default()
    }
}

async fn load(store: &ResearchStore, id: &str) -> ResearchJob {
    match store.load(&JobId::new(id).unwrap()).await {
        JobRead::Found(job) => *job,
        other => panic!("job read: {other:?}"),
    }
}

fn worker_command(config: &Path, socket: &Path, fixture: SocketAddr) -> Command {
    let mut command = Command::new(WORKER);
    command
        .arg("research")
        .env_clear()
        .env("VALKEY_URL", format!("unix://{}", socket.display()))
        .env("SLOPSEARX_CONFIG", config)
        .env("MCP_NATIVE_TENANTS", "worker-owner")
        .env("MCP_NATIVE_ENGINES", "wikipedia")
        .env("HTTP_PROXY", format!("http://{fixture}"))
        .env("HTTPS_PROXY", format!("http://{fixture}"))
        .env("NO_PROXY", "127.0.0.1")
        .stdin(Stdio::null());
    command
}

fn wait_for_exit(worker: &mut Process, reason: &str) -> ExitStatus {
    let end = Instant::now() + DEADLINE;
    loop {
        if let Some(exit) = worker.0.try_wait().unwrap() {
            return exit;
        }
        assert!(Instant::now() < end, "{reason}");
        thread::sleep(Duration::from_millis(10));
    }
}

#[tokio::test]
async fn packaged_research_worker_completes_provisioned_job_and_joins_on_sigterm() {
    if packaged_loopback::run_isolated(
        "packaged_research_worker_completes_provisioned_job_and_joins_on_sigterm",
    )
    .unwrap()
    {
        return;
    }
    let scratch = Scratch::create();
    let (_valkey_process, socket) = private_valkey(&scratch.0);
    let (upstream, fixture) = upstream_fixture(
        &[
            r#"["fixture query",["O04 article"],[],[]]"#,
            r#"{"query":{"pages":{"1":{"title":"O04 article","extract":"private fixture result"}}}}"#,
        ],
        None,
        "application/json",
    );
    let (library, library_fixture) = upstream_fixture(
        &[r#"{"docs":[{"key":"/works/OL1W","title":"Packaged Worker Library"}]}"#],
        None,
        "application/json",
    );
    let (reddit, reddit_fixture) = upstream_fixture(
        &[
            r#"{"data":{"children":[{"data":{"title":"Packaged Worker Reddit","url":"https://example.invalid/worker-reddit","permalink":"/r/fixture/1"}}]}}"#,
        ],
        Some("worker-reddit-fixture"),
        "application/json",
    );
    let (arxiv, arxiv_fixture) = upstream_fixture(
        &[
            r#"<feed xmlns="http://www.w3.org/2005/Atom"><entry><id>https://arxiv.org/abs/2301.00002</id><updated>2025-01-01T00:00:00Z</updated><published>2025-01-01T00:00:00Z</published><title>Installed worker Atom paper</title><summary>Private fixture abstract</summary><author><name>Fixture Author</name></author></entry></feed>"#,
        ],
        None,
        "application/atom+xml",
    );
    let backend = std::sync::Arc::new(
        Valkey::new(
            &format!("unix://{}", socket.display()),
            Duration::from_secs(2),
        )
        .unwrap(),
    );
    backend.ping().await.unwrap();
    let tenant = TenantId::new("worker-owner").unwrap();
    let foreign = TenantId::new("foreign-owner").unwrap();
    let jobs = ResearchStore::new(backend.clone(), tenant.clone());
    let foreign_jobs = ResearchStore::new(backend.clone(), foreign);
    jobs.create(&seed("worker-owner", "job-worker-owned"))
        .await
        .unwrap();
    let mut library_job = seed("worker-owner", "job-worker-library");
    library_job.queries[0].engines = vec!["openlibrary".into()];
    jobs.create(&library_job).await.unwrap();
    let mut reddit_job = seed("worker-owner", "job-worker-reddit");
    reddit_job.queries[0].engines = vec!["reddit".into()];
    jobs.create(&reddit_job).await.unwrap();
    let mut arxiv_job = seed("worker-owner", "job-worker-arxiv");
    arxiv_job.queries[0].engines = vec!["arxiv".into()];
    jobs.create(&arxiv_job).await.unwrap();
    foreign_jobs
        .create(&seed("foreign-owner", "job-foreign-owned"))
        .await
        .unwrap();
    let config = scratch.0.join("config.yml");
    let endpoints = [
        ("wikipedia", upstream, "/w/api.php"),
        ("openlibrary", library, "/openlibrary"),
        ("europepmc", library, "/europepmc"),
        ("reddit", reddit, "/reddit"),
        ("arxiv", arxiv, "/arxiv"),
    ];
    let mut engines = serde_json::Map::new();
    for &(engine, endpoint, path) in &endpoints {
        engines.insert(
            engine.to_owned(),
            serde_json::json!({
                "base_url": format!("http://{endpoint}{path}"),
                "enabled": engine != "europepmc",
            }),
        );
    }
    fs::write(
        &config,
        serde_json::to_vec(&serde_json::json!({"engines": engines})).unwrap(),
    )
    .unwrap();
    let checked_worker_command = |engines| {
        let mut command = worker_command(&config, &socket, upstream);
        command.env("MCP_NATIVE_ENGINES", engines);
        packaged_loopback::verify_config(&endpoints, &command).unwrap();
        command
    };
    let mut denied = Process(
        checked_worker_command("wikipedia")
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start worker without the research grant"),
    );
    let exit = wait_for_exit(&mut denied, "worker ignored the missing research grant");
    assert!(
        !exit.success(),
        "worker accepted the missing research grant"
    );
    let mut diagnostics = String::new();
    denied
        .0
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut diagnostics)
        .unwrap();
    assert!(
        diagnostics.contains("MCP_GRANT_RESEARCH=1"),
        "{diagnostics}"
    );
    let mut disabled = Process(
        checked_worker_command("europepmc")
            .env("MCP_GRANT_RESEARCH", "true")
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start worker selecting a disabled adapter"),
    );
    let exit = wait_for_exit(&mut disabled, "worker accepted a disabled adapter");
    assert!(!exit.success(), "worker accepted a disabled adapter");
    diagnostics.clear();
    disabled
        .0
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut diagnostics)
        .unwrap();
    assert!(
        diagnostics.contains("selected adapter is disabled by configuration"),
        "{diagnostics}"
    );
    let owned_jobs = [
        "job-worker-owned",
        "job-worker-library",
        "job-worker-reddit",
        "job-worker-arxiv",
    ];
    for id in owned_jobs {
        assert_eq!(load(&jobs, id).await.state, "queued");
    }

    let mut worker = Process(
        checked_worker_command("wikipedia,openlibrary,reddit,arxiv")
            .env("MCP_GRANT_RESEARCH", "true")
            .env("ENGINE_REDDIT_API_KEY", "worker-reddit-fixture")
            .stdout(Stdio::piped())
            .spawn()
            .expect("start packaged worker"),
    );
    let stdout = worker.0.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = thread::spawn(move || {
        let mut line = String::new();
        let result = BufReader::new(stdout).read_line(&mut line).map(|_| line);
        let _ = tx.send(result);
    });
    let ready = rx
        .recv_timeout(DEADLINE)
        .expect("worker readiness deadline")
        .unwrap();
    assert!(
        ready.contains("durable-research-worker") && ready.contains("true"),
        "{ready}"
    );
    let end = Instant::now() + DEADLINE;
    for id in owned_jobs {
        let completed = loop {
            let owned = load(&jobs, id).await;
            if matches!(
                owned.state.as_str(),
                "succeeded" | "partial" | "failed" | "expired"
            ) {
                break owned;
            }
            assert!(
                Instant::now() < end,
                "worker did not finish seeded job: {owned:?}"
            );
            tokio::time::sleep(Duration::from_millis(40)).await;
        };
        assert_eq!(completed.state, "succeeded", "{completed:?}");
        assert_eq!(completed.queries[0].attempts.len(), 1, "{completed:?}");
        assert_eq!(
            completed.queries[0].attempts[0].result_count, 1,
            "{completed:?}"
        );
    }
    assert_eq!(
        load(&foreign_jobs, "job-foreign-owned").await.state,
        "queued"
    );
    let requests = fixture.join().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(requests[0].contains("action=opensearch"));
    assert!(requests[1].contains("action=query"));
    let library_requests = library_fixture.join().unwrap();
    let reddit_requests = reddit_fixture.join().unwrap();
    let arxiv_requests = arxiv_fixture.join().unwrap();
    assert_eq!(arxiv_requests.len(), 1);
    assert!(arxiv_requests[0].starts_with("GET /arxiv?search_query=all%3A%22fixture+query%22&"));
    assert_eq!(reddit_requests.len(), 1);
    assert!(reddit_requests[0].starts_with("GET /reddit/search?q=fixture+query&"));
    assert!(!reddit_requests[0].contains("worker-reddit-fixture"));
    assert_eq!(library_requests.len(), 1);
    assert!(
        library_requests[0].starts_with("GET /openlibrary?")
            && library_requests[0].contains("q=fixture+query"),
        "{library_requests:?}"
    );
    assert!(
        Command::new("/bin/kill")
            .args(["-TERM", &worker.0.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    let exit = wait_for_exit(&mut worker, "worker did not join on SIGTERM");
    assert!(exit.success(), "worker exited unsuccessfully: {exit}");
    reader.join().unwrap();
    backend.close().await;
    println!("W03_O04_WORKER_BINARY={WORKER}");
    println!(
        "W03_O04_WORKER_HARNESS={}",
        std::env::current_exe().unwrap().display()
    );
}

#[tokio::test]
async fn packaged_inspect_state_saved_definitions_is_scoped_redacted_and_read_only() {
    use ssx_domain::{FiniteF64, TenantId, saved::SavedDefinition};
    use ssx_infra::valkey::{Read, Valkey, keys};
    use std::{
        num::NonZeroU64,
        path::Path,
        time::{SystemTime, UNIX_EPOCH},
    };
    fn record(tenant: &TenantId, id: &str, now: f64) -> SavedDefinition {
        SavedDefinition {
            search_id: id.into(),
            tenant: tenant.as_str().into(),
            query: format!("private query payload {id}"),
            engines: vec!["wikipedia".into()],
            interval_seconds: 60,
            retention_seconds: 3600,
            max_results: 10,
            max_reports: 20,
            created_at: FiniteF64::new(now - 120.0).unwrap(),
            expires_at: FiniteF64::new(now + 3600.0).unwrap(),
            next_due: FiniteF64::new(now + 1800.0).unwrap(),
            revision: 7,
            paused: false,
            policy_fingerprint: "private-policy-fingerprint".into(),
            last_slot: 2,
            latest_run_id: None,
            baseline: None,
            lease_token: Some("private-lease-secret".into()),
            lease_expires_at: FiniteF64::new(now + 60.0).unwrap(),
            deleted: false,
        }
    }
    async fn slot_bytes(store: &Valkey, slots: &[String]) -> Vec<Vec<u8>> {
        let mut values = Vec::with_capacity(slots.len());
        for key in slots {
            match store.get(key).await {
                Read::Found(raw) => values.push(raw),
                other => panic!("fixture source read: {other:?}"),
            }
        }
        values
    }
    fn invoke(
        socket: &Path,
        tenant: &str,
        cursor: Option<u64>,
        invalid_cursor: bool,
    ) -> std::process::Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ssx-worker"));
        command
            .args(["inspect-state", "saved-definitions", "--tenant", tenant])
            .env_clear()
            .env("VALKEY_URL", format!("unix://{}", socket.display()));
        if let Some(cursor) = cursor {
            command.args(["--cursor", &cursor.to_string()]);
        }
        if invalid_cursor {
            command.args(["--cursor", "not-a-cursor"]);
        }
        command
            .stdin(Stdio::null())
            .output()
            .expect("run packaged inspect-state command")
    }

    fn definition_ids(
        socket: &Path,
        tenant: &TenantId,
        mut page: serde_json::Value,
    ) -> std::collections::BTreeSet<String> {
        let tenant_id = page["tenant_id"].clone();
        let mut ids = std::collections::BTreeSet::new();
        for _ in 0..128 {
            assert_eq!(page["tenant_id"], tenant_id);
            for row in page["definitions"].as_array().unwrap() {
                ids.insert(row["definition_id"].as_str().unwrap().to_owned());
            }
            let cursor = page["next_cursor"].as_u64().unwrap();
            if cursor == 0 {
                return ids;
            }
            let next = invoke(socket, tenant.as_str(), Some(cursor), false);
            assert!(
                next.status.success(),
                "{}",
                String::from_utf8_lossy(&next.stderr)
            );
            page = serde_json::from_slice(&next.stdout).unwrap();
        }
        panic!("saved definition scan did not finish");
    }

    let scratch = Scratch::create();
    let (_valkey_process, socket) = private_valkey(&scratch.0);
    let store = Valkey::new(
        &format!("unix://{}", socket.display()),
        Duration::from_secs(2),
    )
    .unwrap();
    store.ping().await.unwrap();
    let parent = TenantId::new("operator-team").unwrap();
    let child = TenantId::new("operator-team:child").unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64();
    let ttl = NonZeroU64::new(7200).unwrap();
    let mut slots = Vec::new();
    for index in 0..520 {
        let id = format!("saved-{index:03}");
        let definition = record(&parent, &id, now);
        let key = keys::saved("definition", &parent, Some(&id)).unwrap();
        let bytes = serde_json::to_vec(&definition).unwrap();
        store.put(&key, &bytes, ttl).await.unwrap();
        slots.push(key);
    }
    for tenant in [&parent, &child] {
        let definition = record(tenant, "same-id", now);
        let key = keys::saved("definition", tenant, Some("same-id")).unwrap();
        let bytes = serde_json::to_vec(&definition).unwrap();
        store.put(&key, &bytes, ttl).await.unwrap();
        slots.push(key);
    }

    let before = slot_bytes(&store, &slots).await;
    let first = invoke(&socket, parent.as_str(), Some(0), false);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let first: serde_json::Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(
        first["consistency"],
        "sequential_read_only_not_transactional"
    );
    assert_eq!(first["tenant_id"].as_str().unwrap().len(), 64);
    assert!(first["next_cursor"].as_u64().unwrap() > 0);
    assert!(first["definitions"].as_array().unwrap().len() <= 128);
    assert_eq!(
        first["returned_definitions"].as_u64(),
        first["definitions"]
            .as_array()
            .map(|rows| rows.len() as u64)
    );
    assert!(
        first["definitions"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["state"] == "active" && row["revision"] == 7)
    );

    let output = serde_json::to_string(&first).unwrap();
    let child_output = invoke(&socket, child.as_str(), Some(0), false);
    assert!(
        child_output.status.success(),
        "{}",
        String::from_utf8_lossy(&child_output.stderr)
    );
    let child_page: serde_json::Value = serde_json::from_slice(&child_output.stdout).unwrap();
    assert_ne!(child_page["tenant_id"], first["tenant_id"]);
    let parent_ids = definition_ids(&socket, &parent, first);
    let child_ids = definition_ids(&socket, &child, child_page);
    assert_eq!(parent_ids.len(), 521);
    assert_eq!(child_ids.len(), 1);
    assert!(parent_ids.is_disjoint(&child_ids));

    for private in [
        "operator-team",
        "same-id",
        "saved-000",
        "private query payload",
        "private-policy-fingerprint",
        "private-lease-secret",
        "mcp:saved:v1",
        socket.to_str().unwrap(),
    ] {
        assert!(!output.contains(private), "census output leaked {private}");
    }

    let invalid = invoke(&socket, parent.as_str(), None, true);
    assert!(!invalid.status.success());
    assert!(invalid.stdout.is_empty());
    let diagnostics = String::from_utf8_lossy(&invalid.stderr);
    for private in [
        "operator-team",
        "private query payload",
        "private-policy-fingerprint",
        "private-lease-secret",
        socket.to_str().unwrap(),
    ] {
        assert!(
            !diagnostics.contains(private),
            "invalid invocation diagnostics leaked {private}"
        );
    }
    let after = slot_bytes(&store, &slots).await;
    assert_eq!(
        before, after,
        "operator inspection mutated saved definitions"
    );
    store.close().await;
}

#[tokio::test]
async fn packaged_inspect_state_saved_reports_is_scoped_redacted_and_read_only() {
    use ssx_domain::{FiniteF64, SavedSearchId, TenantId, saved::SavedDefinition};
    use ssx_infra::valkey::{Read, Valkey, keys};
    use std::{
        num::NonZeroU64,
        time::{SystemTime, UNIX_EPOCH},
    };

    fn invoke(
        socket: &Path,
        tenant: &str,
        definition_id: &str,
        extra: &[&str],
    ) -> std::process::Output {
        let mut command = Command::new(WORKER);
        command
            .args([
                "inspect-state",
                "saved-reports",
                "--tenant",
                tenant,
                "--definition-id",
                definition_id,
            ])
            .args(extra)
            .env_clear()
            .env("VALKEY_URL", format!("unix://{}", socket.display()))
            .stdin(Stdio::null());
        command
            .output()
            .expect("run packaged saved-report inspection")
    }

    fn record(tenant: &TenantId, id: &str, now: f64) -> SavedDefinition {
        SavedDefinition {
            search_id: id.into(),
            tenant: tenant.as_str().into(),
            query: format!("private report-definition query {id}"),
            engines: vec!["wikipedia".into()],
            interval_seconds: 60,
            retention_seconds: 3600,
            max_results: 10,
            max_reports: 20,
            created_at: FiniteF64::new(now - 120.0).unwrap(),
            expires_at: FiniteF64::new(now + 3600.0).unwrap(),
            next_due: FiniteF64::new(now + 1800.0).unwrap(),
            revision: 7,
            paused: false,
            policy_fingerprint: "private-report-policy".into(),
            last_slot: 2,
            latest_run_id: None,
            baseline: None,
            lease_token: Some("private-report-lease".into()),
            lease_expires_at: FiniteF64::new(now + 60.0).unwrap(),
            deleted: false,
        }
    }

    async fn slot_bytes(store: &Valkey, slots: &[String]) -> Vec<Vec<u8>> {
        let mut values = Vec::with_capacity(slots.len());
        for key in slots {
            match store.get(key).await {
                Read::Found(raw) => values.push(raw),
                other => panic!("fixture source read: {other:?}"),
            }
        }
        values
    }

    let scratch = Scratch::create();
    let (_valkey_process, socket) = private_valkey(&scratch.0);
    let store = Valkey::new(
        &format!("unix://{}", socket.display()),
        Duration::from_secs(2),
    )
    .unwrap();
    store.ping().await.unwrap();
    let parent = TenantId::new("report-operator-team").unwrap();
    let child = TenantId::new("report-operator-team:child").unwrap();
    let parent_id = SavedSearchId::new("child").unwrap();
    let child_id = SavedSearchId::new("nested").unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64();
    let ttl = NonZeroU64::new(3600).unwrap();
    let parent_definition = record(&parent, parent_id.as_str(), now);
    let child_definition = record(&child, child_id.as_str(), now);
    let parent_definition_key =
        keys::saved("definition", &parent, Some(parent_id.as_str())).unwrap();
    let child_definition_key = keys::saved("definition", &child, Some(child_id.as_str())).unwrap();
    let parent_definition_raw = serde_json::to_vec(&parent_definition).unwrap();
    let child_definition_raw = serde_json::to_vec(&child_definition).unwrap();
    store
        .put(&parent_definition_key, &parent_definition_raw, ttl)
        .await
        .unwrap();
    store
        .put(&child_definition_key, &child_definition_raw, ttl)
        .await
        .unwrap();

    let parent_report_key = keys::saved(
        "report",
        &parent,
        Some(&format!("{}:parent-run", parent_id.as_str())),
    )
    .unwrap();
    let child_report_key = keys::saved(
        "report",
        &child,
        Some(&format!("{}:child-run", child_id.as_str())),
    )
    .unwrap();
    let parent_report_raw = serde_json::to_vec(&serde_json::json!({
        "run_id": "parent-run",
        "search_id": parent_id.as_str(),
        "revision": 3,
        "scheduled_at": now - 30.0,
        "started_at": now - 20.0,
        "finished_at": now - 10.0,
        "missed_slots": 0,
        "slot": 4,
        "status": "baseline_initialized",
        "observation": {"query": "private report query", "url": "https://private.invalid/report"},
        "events": [{"private_payload": "private report event payload"}],
        "expires_at": now + 1200.0
    }))
    .unwrap();
    let child_report_raw = serde_json::to_vec(&serde_json::json!({
        "run_id": "child-run",
        "search_id": child_id.as_str(),
        "revision": 3,
        "scheduled_at": now - 30.0,
        "started_at": now - 20.0,
        "finished_at": now - 10.0,
        "missed_slots": 0,
        "slot": 4,
        "status": "baseline_initialized",
        "observation": {"query": "private child report query"},
        "events": [{"private_payload": "private child report event payload"}],
        "expires_at": now + 1200.0
    }))
    .unwrap();
    store
        .put(&parent_report_key, &parent_report_raw, ttl)
        .await
        .unwrap();
    store
        .put(&child_report_key, &child_report_raw, ttl)
        .await
        .unwrap();
    let slots = vec![
        parent_definition_key.clone(),
        child_definition_key.clone(),
        parent_report_key.clone(),
        child_report_key.clone(),
    ];
    let before = slot_bytes(&store, &slots).await;

    // Both cursors start at zero unless independently exhausted. A missing
    // index makes the found report distinguishable as a known orphan.
    let mut report_cursor: Option<u64> = None;
    let mut report_scan_exhausted = false;
    let mut index_offset: Option<u64> = None;
    let mut index_exhausted = false;
    let mut first = None;
    for _ in 0..128 {
        let mut owned_args = vec!["--count".to_owned(), "1".to_owned()];
        let cursor_text = report_cursor.map(|cursor| cursor.to_string());
        if report_scan_exhausted {
            owned_args.push("--report-scan-exhausted".into());
        } else if let Some(cursor) = cursor_text {
            owned_args.extend(["--report-cursor".into(), cursor]);
        }
        let offset_text = index_offset.map(|offset| offset.to_string());
        if index_exhausted {
            owned_args.push("--index-exhausted".into());
        } else if let Some(offset) = offset_text {
            owned_args.extend(["--index-offset".into(), offset]);
        }
        let args = owned_args.iter().map(String::as_str).collect::<Vec<_>>();
        let output = invoke(&socket, parent.as_str(), parent_id.as_str(), &args);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let page: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        report_cursor = page["next_report_cursor"].as_u64();
        index_offset = page["next_index_offset"].as_u64();
        report_scan_exhausted = report_cursor.is_none();
        index_exhausted = index_offset.is_none();
        if first.is_none() && !page["reports"].as_array().unwrap().is_empty() {
            first = Some(page.clone());
        }
        if report_scan_exhausted && index_exhausted {
            break;
        }
    }
    assert!(
        report_scan_exhausted && index_exhausted,
        "independent report/index cursor scan did not finish"
    );
    let first = first.expect("bounded report scan finds the parent report");
    assert_eq!(first["index_state"], "missing");
    assert_eq!(first["reports"].as_array().unwrap().len(), 1);
    assert_eq!(first["reports"][0]["status"], "found");
    assert_eq!(first["reports"][0]["index_member"], false);
    assert_eq!(
        first["reports"][0]["content_sha256"]
            .as_str()
            .unwrap()
            .len(),
        64
    );

    // Exhaust report scan while index pagination remains active, then do the
    // inverse. These invocations verify the cursor flags reach the shared API.
    let report_exhausted = invoke(
        &socket,
        parent.as_str(),
        parent_id.as_str(),
        &[
            "--report-scan-exhausted",
            "--index-offset",
            "0",
            "--count",
            "1",
        ],
    );
    assert!(report_exhausted.status.success());
    let report_exhausted: serde_json::Value =
        serde_json::from_slice(&report_exhausted.stdout).unwrap();
    assert!(report_exhausted["next_report_cursor"].is_null());
    assert!(report_exhausted["reports"].as_array().unwrap().is_empty());
    let mut scan_cursor: Option<u64> = None;
    let mut index_exhausted = None;
    for _ in 0..128 {
        let mut owned_args = vec!["--index-exhausted".to_owned(), "--count".into(), "1".into()];
        if let Some(cursor) = scan_cursor {
            owned_args.extend(["--report-cursor".into(), cursor.to_string()]);
        }
        let args = owned_args.iter().map(String::as_str).collect::<Vec<_>>();
        let output = invoke(&socket, parent.as_str(), parent_id.as_str(), &args);
        assert!(output.status.success());
        let page: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(page["next_index_offset"].is_null());
        scan_cursor = page["next_report_cursor"].as_u64();
        if index_exhausted.is_none() && !page["reports"].as_array().unwrap().is_empty() {
            index_exhausted = Some(page.clone());
        }
        if scan_cursor.is_none() {
            break;
        }
    }
    let index_exhausted = index_exhausted.expect("report scan works with index exhausted");
    assert!(index_exhausted["next_index_offset"].is_null());
    assert_eq!(index_exhausted["reports"].as_array().unwrap().len(), 1);
    let exhausted_output = serde_json::to_string(&index_exhausted).unwrap();

    let both_exhausted = invoke(
        &socket,
        parent.as_str(),
        parent_id.as_str(),
        &["--report-scan-exhausted", "--index-exhausted"],
    );
    assert!(!both_exhausted.status.success());
    assert!(both_exhausted.stdout.is_empty());
    let foreign_definition = invoke(&socket, child.as_str(), parent_id.as_str(), &[]);
    assert!(!foreign_definition.status.success());
    assert!(foreign_definition.stdout.is_empty());

    let output = serde_json::to_string(&first).unwrap();
    for private in [
        "report-operator-team",
        "child",
        "nested",
        "parent-run",
        "child-run",
        "private report query",
        "private child report query",
        "private report-definition query child",
        "private report-definition query nested",
        "private-report-policy",
        "private-report-lease",
        "private report event payload",
        "private child report event payload",
        "private.invalid",
        parent_report_key.as_str(),
        child_report_key.as_str(),
        socket.to_str().unwrap(),
    ] {
        assert!(
            !output.contains(private),
            "saved-report output leaked {private}"
        );
        assert!(
            !exhausted_output.contains(private),
            "exhausted-cursor output leaked {private}"
        );
    }
    for result in [&foreign_definition, &both_exhausted] {
        let diagnostic = String::from_utf8_lossy(&result.stderr);
        for private in ["report-operator-team", "child", socket.to_str().unwrap()] {
            assert!(!diagnostic.contains(private), "diagnostic leaked {private}");
        }
    }
    assert_eq!(
        before,
        slot_bytes(&store, &slots).await,
        "operator report census mutated saved records"
    );
    store.close().await;
}
