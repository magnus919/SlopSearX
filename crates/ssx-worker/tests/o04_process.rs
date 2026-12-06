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
    net::{SocketAddr, TcpListener, TcpStream},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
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
        let path = root.join(format!("o04-worker-{}", std::process::id()));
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
