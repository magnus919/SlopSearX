//! Packaged research worker against a private Valkey and loopback Wikipedia fixture.
#![cfg(unix)]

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

fn wikipedia_fixture() -> (SocketAddr, thread::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let worker = thread::spawn(move || {
        let bodies = [
            r#"["fixture query",["O04 article"],[],[]]"#,
            r#"{"query":{"pages":{"1":{"title":"O04 article","extract":"private fixture result"}}}}"#,
        ];
        let mut requests = Vec::new();
        for body in bodies {
            let end = Instant::now() + DEADLINE;
            let mut stream = loop {
                assert!(Instant::now() < end, "Wikipedia fixture request timeout");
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
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
            }
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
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

fn worker_command(config: &Path, socket: &Path) -> Command {
    let mut command = Command::new(WORKER);
    command
        .arg("research")
        .env_clear()
        .env("VALKEY_URL", format!("unix://{}", socket.display()))
        .env("SLOPSEARX_CONFIG", config)
        .env("MCP_NATIVE_TENANTS", "worker-owner")
        .env("MCP_NATIVE_ENGINES", "wikipedia")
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
    let scratch = Scratch::create();
    let (_valkey_process, socket) = private_valkey(&scratch.0);
    let (upstream, fixture) = wikipedia_fixture();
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
    foreign_jobs
        .create(&seed("foreign-owner", "job-foreign-owned"))
        .await
        .unwrap();
    let config = scratch.0.join("config.yml");
    fs::write(
        &config,
        format!(
            "engines:\n  wikipedia:\n    enabled: true\n    base_url: http://{upstream}/w/api.php\n"
        ),
    )
    .unwrap();
    let mut denied = Process(
        worker_command(&config, &socket)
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
    assert_eq!(load(&jobs, "job-worker-owned").await.state, "queued");

    let mut worker = Process(
        worker_command(&config, &socket)
            .env("MCP_GRANT_RESEARCH", "true")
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
    let completed = loop {
        let owned = load(&jobs, "job-worker-owned").await;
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
    assert!(!completed.queries[0].attempts.is_empty());
    assert_eq!(
        load(&foreign_jobs, "job-foreign-owned").await.state,
        "queued"
    );
    let requests = fixture.join().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(requests[0].contains("action=opensearch"));
    assert!(requests[1].contains("action=query"));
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
