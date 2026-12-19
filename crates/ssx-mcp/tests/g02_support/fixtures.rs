use crate::packaged_loopback;
use serde_json::json;
use ssx_infra::valkey::Valkey;
use std::{
    collections::BTreeMap,
    fs,
    net::SocketAddr,
    os::unix::{fs::DirBuilderExt, process::ExitStatusExt},
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream, UnixStream},
    process::{Child, Command},
    sync::mpsc,
    task::{JoinHandle, JoinSet},
    time::{sleep, timeout},
};
use tokio_util::sync::CancellationToken;

pub const CASE_DEADLINE: Duration = Duration::from_secs(48);
pub const OWNER: &str = "g02-owner";
const SHUTDOWN: Duration = Duration::from_secs(6);
const CONFIG_PATH: &str = "/library";

pub async fn until<T, F: AsyncFnMut() -> Option<T>>(phase: &str, mut check: F) -> T {
    timeout(CASE_DEADLINE, async {
        loop {
            if let Some(value) = check().await {
                return value;
            }
            sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{phase} deadline exceeded"))
}

pub struct Fixture {
    server: Child,
    scratch: PathBuf,
    pub socket: PathBuf,
    pub valkey_url: String,
    pub valkey: Arc<Valkey>,
}

fn executable(variable: &str) -> PathBuf {
    let path =
        PathBuf::from(std::env::var_os(variable).expect("exact prebuilt executable required"));
    assert!(
        path.is_absolute()
            && path.canonicalize().as_deref().ok() == Some(path.as_path())
            && path.is_file(),
        "prebuilt executable must be a canonical absolute file"
    );
    path
}

impl Fixture {
    pub async fn start(case: &str) -> Self {
        packaged_loopback::verify_current_isolation()
            .expect("G02 requires verified loopback isolation");
        let root = PathBuf::from(
            std::env::var_os("SLOPSEARX_TEST_TEMP_ROOT").expect("explicit private fixture root"),
        );
        assert!(root.is_absolute() && root.canonicalize().as_deref().ok() == Some(root.as_path()));
        let dir = root.join(format!("g02-{case}-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let scratch = dir;
        let socket = scratch.join("v");
        assert!(
            socket.as_os_str().as_encoded_bytes().len() < 104,
            "private Valkey socket path too long"
        );

        let mut server = Command::new(executable("SLOPSEARX_TEST_VALKEY_SERVER"));
        let mut server = server
            .env_clear()
            .args([
                "--port",
                "0",
                "--appendonly",
                "no",
                "--save",
                "",
                "--daemonize",
                "no",
                "--unixsocketperm",
                "700",
                "--dir",
            ])
            .arg(&scratch)
            .arg("--unixsocket")
            .arg(&socket)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .expect("start pinned private Valkey");
        until("private Valkey startup", async || {
            assert!(
                server.try_wait().unwrap().is_none(),
                "private Valkey exited early"
            );
            UnixStream::connect(&socket).await.ok().map(|_| ())
        })
        .await;
        let valkey_url = format!("unix://{}", socket.display());
        let valkey = Arc::new(Valkey::new(&valkey_url, Duration::from_secs(2)).unwrap());
        valkey.ping().await.unwrap();
        Self {
            server,
            scratch,
            socket,
            valkey_url,
            valkey,
        }
    }

    pub async fn finish(mut self) {
        self.valkey.close().await;
        assert!(
            self.server.try_wait().unwrap().is_none(),
            "private Valkey exited early"
        );
        self.server.start_kill().unwrap();
        let status = timeout(SHUTDOWN, self.server.wait())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(status.signal(), Some(9));
        fs::remove_dir_all(&self.scratch).unwrap();
    }

    pub fn environment(&self, provider: SocketAddr) -> BTreeMap<String, String> {
        let config = self.scratch.join("fixture.yaml");
        fs::write(&config, serde_json::to_vec(&json!({
            "enable_suggestions": false,
            "engines": {"openlibrary": {"enabled": true, "base_url": format!("http://{provider}{CONFIG_PATH}")}},
        })).unwrap()).unwrap();
        BTreeMap::from([
            ("SLOPSEARX_CONFIG".into(), config.to_str().unwrap().into()),
            ("MCP_NATIVE_TENANTS".into(), OWNER.into()),
            ("MCP_NATIVE_ENGINES".into(), "openlibrary".into()),
        ])
    }

    pub async fn redis<T: redis::FromRedisValue>(&self, cmd: &redis::Cmd) -> T {
        let client = redis::Client::open(self.valkey_url.as_str()).unwrap();
        timeout(Duration::from_secs(3), async {
            let mut connection = client.get_multiplexed_async_connection().await.unwrap();
            cmd.query_async(&mut connection).await.unwrap()
        })
        .await
        .expect("private Valkey observation deadline")
    }

    pub async fn worker(
        &self,
        environment: &BTreeMap<String, String>,
        provider: SocketAddr,
    ) -> Process {
        let command = self.command("SLOPSEARX_G02_WORKER", environment);
        let mut command = command;
        command
            .arg("research")
            .env("MCP_GRANT_RESEARCH", "1")
            .env("VALKEY_URL", &self.valkey_url);
        let (process, ready) = Process::start(command, provider).await;
        assert_eq!(
            ready,
            json!({"mode":"durable-research-worker","ready":true})
        );
        process
    }

    pub async fn mcp(
        &self,
        environment: &BTreeMap<String, String>,
        provider: SocketAddr,
        store_url: &str,
    ) -> (Process, SocketAddr) {
        let mut command = self.command("SLOPSEARX_G02_MCP", environment);
        command.env("VALKEY_URL", store_url);
        let (process, ready) = Process::start(command, provider).await;
        let address: SocketAddr = ready["address"].as_str().unwrap().parse().unwrap();
        assert!(address.ip().is_loopback() && address.port() != 0);
        (process, address)
    }

    fn command(&self, program: &str, environment: &BTreeMap<String, String>) -> Command {
        let mut command = Command::new(executable(program));
        command
            .env_clear()
            .envs(environment)
            .env("TMPDIR", &self.scratch)
            .current_dir(&self.scratch)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .kill_on_drop(true);
        command
    }
}

pub struct Process(Child);

impl Process {
    async fn start(mut command: Command, provider: SocketAddr) -> (Self, serde_json::Value) {
        packaged_loopback::verify_config(
            &[("openlibrary", provider, CONFIG_PATH)],
            command.as_std(),
        )
        .expect("owned provider URL required before subprocess launch");
        let mut process = Self(command.spawn().expect("start prebuilt packaged executable"));
        let mut ready = Vec::new();
        let output = process.0.stdout.take().unwrap();
        timeout(
            SHUTDOWN,
            BufReader::new(output.take(4096)).read_until(b'\n', &mut ready),
        )
        .await
        .expect("packaged process readiness deadline")
        .unwrap();
        let value = serde_json::from_slice(&ready).expect("valid packaged readiness");
        process.assert_running();
        (process, value)
    }

    pub fn assert_running(&mut self) {
        assert!(
            self.0.try_wait().unwrap().is_none(),
            "packaged process exited early"
        );
    }

    pub async fn crash(&mut self) {
        self.assert_running();
        self.0.start_kill().unwrap();
        let status = timeout(SHUTDOWN, self.0.wait()).await.unwrap().unwrap();
        assert_eq!(status.signal(), Some(9));
    }

    pub async fn shutdown(&mut self) {
        self.assert_running();
        assert!(
            Command::new("/bin/kill")
                .args(["-TERM", &self.0.id().unwrap().to_string()])
                .env_clear()
                .status()
                .await
                .unwrap()
                .success()
        );
        let status = timeout(SHUTDOWN, self.0.wait()).await.unwrap().unwrap();
        assert!(
            status.success(),
            "packaged process did not shut down cleanly"
        );
    }
}

pub struct Request {
    pub query: String,
    stream: TcpStream,
}

impl Request {
    async fn read(mut stream: TcpStream) -> Self {
        let request = timeout(SHUTDOWN, async {
            let mut header = [0u8; 8192];
            let mut used = 0;
            loop {
                assert!(used < header.len(), "oversized fixture request");
                let count = stream.read(&mut header[used..]).await.unwrap();
                assert!(count > 0, "fixture request closed before complete headers");
                used += count;
                if header[..used].windows(4).any(|line| line == b"\r\n\r\n") {
                    return String::from_utf8(header[..used].to_vec()).unwrap();
                }
            }
        })
        .await
        .expect("complete fixture request headers");
        let first_line = request.lines().next().unwrap();
        let target = first_line
            .strip_prefix("GET /library?")
            .unwrap()
            .split(' ')
            .next()
            .unwrap();
        assert!(
            !request
                .lines()
                .any(|line| line.to_ascii_lowercase().starts_with("authorization:"))
        );
        let query: Vec<String> = url::form_urlencoded::parse(target.as_bytes())
            .filter_map(|(key, value)| (key == "q").then(|| value.into_owned()))
            .collect();
        let [query] = query.try_into().unwrap();
        Self { query, stream }
    }

    pub async fn peer_closed(mut self) {
        let result = timeout(SHUTDOWN, self.stream.read_u8())
            .await
            .expect("killed worker did not close upstream socket");
        assert!(result.is_err_and(|error| matches!(
            error.kind(),
            std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::ConnectionReset
        )));
    }

    pub async fn success(mut self) {
        let body = r#"{"docs":[{"key":"/works/OL937W","title":"Private recovery record","author_name":["Synthetic Author"],"first_publish_year":2024}]}"#;
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        timeout(SHUTDOWN, self.stream.write_all(reply.as_bytes()))
            .await
            .unwrap()
            .unwrap();
    }
}

pub struct Upstream {
    pub address: SocketAddr,
    requests: mpsc::Receiver<Request>,
    stop: CancellationToken,
    task: Option<JoinHandle<usize>>,
}

impl Upstream {
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (send, requests) = mpsc::channel(8);
        let stop = CancellationToken::new();
        let cancel = stop.clone();
        let task = tokio::spawn(async move {
            let mut reads = JoinSet::new();
            let mut count = 0;
            loop {
                tokio::select! {
                    biased;
                    accepted = listener.accept() => {
                        let (socket, _) = accepted.unwrap();
                        count += 1;
                        assert!(count <= 8, "fixture received unbounded calls");
                        reads.spawn(Request::read(socket));
                    }
                    request = reads.join_next(), if !reads.is_empty() => {
                        send.try_send(request.unwrap().unwrap()).expect("fixture request queue overflow");
                    }
                    () = cancel.cancelled() => break,
                }
            }
            assert!(
                reads.is_empty(),
                "fixture has unobserved upstream connections"
            );
            count
        });
        Self {
            address,
            requests,
            stop,
            task: Some(task),
        }
    }

    pub async fn next(&mut self) -> Request {
        timeout(CASE_DEADLINE, self.requests.recv())
            .await
            .expect("loopback request deadline")
            .expect("upstream stopped")
    }

    pub async fn quiet(&mut self, duration: Duration) {
        assert!(
            timeout(duration, self.requests.recv()).await.is_err(),
            "unexpected loopback dispatch"
        );
    }

    pub async fn finish(mut self, expected: usize) {
        self.stop.cancel();
        assert_eq!(self.task.take().unwrap().await.unwrap(), expected);
        assert!(self.requests.try_recv().is_err());
    }
}

impl Drop for Upstream {
    fn drop(&mut self) {
        self.stop.cancel();
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}
