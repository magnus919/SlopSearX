use super::{IO_TIMEOUT, PROCESS_TIMEOUT, Process, Scratch, http_get, stop_server};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, BufRead, BufReader, Write},
    net::{Shutdown, SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const BRAVE: &str = "api.search.brave.com:443";
const DUCKDUCKGO: &str = "ac.duckduckgo.com:443";
const KEY: &str = "synthetic-o04-test-key";

struct Upstream {
    address: SocketAddr,
    ca: PathBuf,
    requests: Arc<Mutex<Vec<String>>>,
    done: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    _tls: Process,
}

impl Upstream {
    fn start(directory: &Path) -> Self {
        fs::create_dir(directory).unwrap();
        fs::write(
            directory.join("tls-extensions"),
            "subjectAltName=DNS:api.search.brave.com,DNS:ac.duckduckgo.com\n             basicConstraints=critical,CA:FALSE\nextendedKeyUsage=serverAuth\n",
        )
        .unwrap();
        openssl(
            directory,
            &[
                "req",
                "-x509",
                "-newkey",
                "rsa:2048",
                "-nodes",
                "-days",
                "1",
                "-subj",
                "/CN=O04 loopback fixture CA",
                "-keyout",
                "ca.key",
                "-out",
                "ca.pem",
            ],
        );
        openssl(
            directory,
            &[
                "req",
                "-new",
                "-newkey",
                "rsa:2048",
                "-nodes",
                "-subj",
                "/CN=api.search.brave.com",
                "-keyout",
                "leaf.key",
                "-out",
                "leaf.req",
            ],
        );
        openssl(
            directory,
            &[
                "x509",
                "-req",
                "-in",
                "leaf.req",
                "-CA",
                "ca.pem",
                "-CAkey",
                "ca.key",
                "-set_serial",
                "1",
                "-days",
                "1",
                "-extfile",
                "tls-extensions",
                "-out",
                "leaf.pem",
            ],
        );
        for (path, body) in [
            (
                "res/v1/web/suggest?q=primary&count=5",
                r#"{"results":[{"q":"primary suggestion"}]}"#,
            ),
            ("res/v1/web/suggest?q=fallback&count=5", r#"{"results":[]}"#),
            (
                "ac/?q=fallback&type=list",
                r#"["fallback",["fallback suggestion"]]"#,
            ),
            (
                "res/v1/web/suggest?q=portal-empty&count=5",
                r#"{"results":[{"q":"portal <candidate>"}]}"#,
            ),
        ] {
            let file = directory.join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            let mut response = fs::File::create(file).unwrap();
            write_json(&mut response, body).unwrap();
        }

        let tls_log = directory.join("tls.log");
        let mut tls = Process(
            Command::new("openssl")
                .args([
                    "s_server",
                    "-accept",
                    "127.0.0.1:0",
                    "-cert",
                    "leaf.pem",
                    "-key",
                    "leaf.key",
                    "-HTTP",
                ])
                .current_dir(directory)
                .stdin(Stdio::null())
                .stdout(fs::File::create(&tls_log).unwrap())
                .spawn()
                .expect("start private OpenSSL fixture"),
        );
        let deadline = Instant::now() + PROCESS_TIMEOUT;
        let tls_address: SocketAddr = loop {
            let output = fs::read_to_string(&tls_log).unwrap();
            if let Some(value) = output.lines().find_map(|line| line.strip_prefix("ACCEPT ")) {
                break value.parse().expect("OpenSSL fixture listen address");
            }
            assert!(
                tls.0.try_wait().unwrap().is_none(),
                "TLS fixture exited early"
            );
            assert!(
                Instant::now() < deadline,
                "TLS fixture startup deadline exceeded"
            );
            thread::sleep(Duration::from_millis(10));
        };
        assert!(tls_address.ip().is_loopback());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let done = Arc::new(AtomicBool::new(false));
        let worker = thread::spawn({
            let requests = requests.clone();
            let done = done.clone();
            move || {
                while !done.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((stream, _)) => serve(stream, tls_address, &requests).unwrap(),
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(error) => panic!("suggestion fixture accept: {error}"),
                    }
                }
            }
        });
        Self {
            address,
            ca: directory.join("ca.pem"),
            requests,
            done,
            worker: Some(worker),
            _tls: tls,
        }
    }

    fn provider_calls(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}

impl Drop for Upstream {
    fn drop(&mut self) {
        self.done.store(true, Ordering::Release);
        let joined = self.worker.take().unwrap().join();
        if !thread::panicking() {
            joined.unwrap();
        }
    }
}

fn openssl(directory: &Path, args: &[&str]) {
    let output = super::bounded_output(
        Command::new("openssl")
            .args(args)
            .current_dir(directory)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
    );
    assert!(
        output.status.success(),
        "OpenSSL fixture command failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn write_json(writer: &mut impl Write, body: &str) -> io::Result<()> {
    write!(
        writer,
        "HTTP/1.0 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn serve(
    mut client: TcpStream,
    tls_address: SocketAddr,
    requests: &Mutex<Vec<String>>,
) -> io::Result<()> {
    client.set_nonblocking(false)?;
    client.set_read_timeout(Some(IO_TIMEOUT))?;
    client.set_write_timeout(Some(IO_TIMEOUT))?;
    let mut reader = BufReader::new(client.try_clone()?);
    let mut request = String::new();
    reader.read_line(&mut request)?;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 || line == "\r\n" {
            break;
        }
    }
    if request.starts_with("GET /packages?") {
        if request.contains("text=portal-empty&") {
            return write_json(&mut client, r#"{"objects":[]}"#);
        }
        return write_json(
            &mut client,
            r#"{"objects":[{"package":{"name":"suggestions-fixture","version":"1.0.0","description":"Private npm result","links":{"npm":"https://www.npmjs.com/package/suggestions-fixture"}}}]}"#,
        );
    }

    let mut parts = request.split_ascii_whitespace();
    assert_eq!(
        parts.next(),
        Some("CONNECT"),
        "unexpected fixture request: {request}"
    );
    let host = parts.next().unwrap();
    assert!(
        matches!(host, BRAVE | DUCKDUCKGO),
        "unexpected CONNECT authority"
    );
    requests.lock().unwrap().push(host.to_owned());
    // Both exact authorities are routed to the owned loopback listener. This fixture
    // has no DNS, forwarding or external upstream path.
    let mut tls = TcpStream::connect_timeout(&tls_address, IO_TIMEOUT)?;
    tls.set_read_timeout(Some(IO_TIMEOUT))?;
    tls.set_write_timeout(Some(IO_TIMEOUT))?;
    client.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")?;
    thread::scope(|scope| {
        let mut send = tls.try_clone()?;
        let outbound = scope.spawn(move || {
            let result = io::copy(&mut reader, &mut send);
            let _ = send.shutdown(Shutdown::Write);
            result
        });
        let response = io::copy(&mut tls, &mut client);
        let _ = client.shutdown(Shutdown::Both);
        outbound.join().unwrap()?;
        response?;
        Ok(())
    })
}

fn start_server(
    executable: &Path,
    directory: &Path,
    socket: &Path,
    upstream: &Upstream,
    enabled: bool,
    key: Option<&str>,
) -> (Process, SocketAddr) {
    let config = directory.join("suggestions.yml");
    fs::write(&config, format!(
        "enable_suggestions: {enabled}\nengines:\n  npm:\n    enabled: true\n    base_url: http://{}/packages\n",
        upstream.address
    )).unwrap();
    let mut command = Command::new(executable);
    command
        .args(["--listen", "127.0.0.1:0", "--engine", "npm"])
        .env_clear()
        .env("SLOPSEARX_CONFIG", &config)
        .env("VALKEY_URL", format!("unix://{}", socket.display()))
        .env("HTTPS_PROXY", format!("http://{}", upstream.address))
        .env("NO_PROXY", "127.0.0.1")
        .env("SSL_CERT_FILE", &upstream.ca)
        .stdout(Stdio::piped());
    if let Some(key) = key {
        command.env("ENGINE_BRAVE_API_KEY", key);
    }
    let mut server = Process(command.spawn().expect("start packaged suggestions server"));
    let stdout = server.0.stdout.take().unwrap();
    let (tx, startup) = mpsc::channel();
    let reader = thread::spawn(move || {
        let mut line = String::new();
        let result = BufReader::new(stdout).read_line(&mut line).map(|_| line);
        let _ = tx.send(result);
    });
    let line = startup.recv_timeout(PROCESS_TIMEOUT).unwrap().unwrap();
    reader.join().unwrap();
    let record: Value = serde_json::from_str(&line).expect("startup record");
    assert_eq!(record["mode"], "native-search");
    let address = record["address"].as_str().unwrap().parse().unwrap();
    (server, address)
}

fn search(address: SocketAddr, query: &str, want: Value) {
    let (status, body) = http_get(
        address,
        &format!("/search?q={query}&engines=npm&format=json"),
    );
    assert_eq!(status, 200, "{body}");
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["results"][0]["title"], "suggestions-fixture@1.0.0");
    assert_eq!(body["suggestions"], want);
}

pub(super) fn qualify(scratch: &Scratch, executable: &Path, socket: &Path) {
    let upstream = Upstream::start(&scratch.0.join("suggest"));
    for (enabled, key) in [
        (false, Some(KEY)),
        (true, None),
        (true, Some(KEY)),
        (false, Some(KEY)),
    ] {
        let earlier_calls = upstream.provider_calls();
        let (mut server, address) =
            start_server(executable, &scratch.0, socket, &upstream, enabled, key);
        if enabled && key.is_some() {
            search(address, "primary", json!(["primary suggestion"]));
            assert_eq!(upstream.provider_calls(), [BRAVE]);
            search(address, "fallback", json!(["fallback suggestion"]));
            assert_eq!(upstream.provider_calls(), [BRAVE, BRAVE, DUCKDUCKGO]);
            // The page differs so this request can reuse the suggestion cache
            // without relying on the canonical cache entry for page one.
            search(address, "primary&pageno=2", json!(["primary suggestion"]));
            assert_eq!(upstream.provider_calls(), [BRAVE, BRAVE, DUCKDUCKGO]);
            let (status, body) =
                http_get(address, "/search?q=portal-empty&engines=npm&format=json");
            assert_eq!(status, 200, "{body}");
            let body: Value = serde_json::from_str(&body).unwrap();
            assert_eq!(body["results"], json!([]));
            assert_eq!(body["suggestions"], json!(["portal <candidate>"]));
            let (status, html) = http_get(address, "/search?q=portal-empty&engines=npm");
            assert_eq!(status, 200, "{html}");
            assert!(html.contains(r#"aria-label="Suggestions""#));
            assert!(html.contains("q=portal+%3Ccandidate%3E"));
            assert!(html.contains(">portal &lt;candidate&gt;</a>"));
            assert!(!html.contains("portal <candidate>"));
            assert_eq!(upstream.provider_calls(), [BRAVE, BRAVE, DUCKDUCKGO, BRAVE]);
        } else {
            search(address, "primary", json!([]));
            search(address, "fallback", json!([]));
        }
        stop_server(&mut server, address);
        if !enabled || key.is_none() {
            assert_eq!(upstream.provider_calls(), earlier_calls);
        }
    }
}
