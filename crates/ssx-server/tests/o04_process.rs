//! Packaged HTTP process with owned Valkey and loopback upstream fixtures.
#![cfg(unix)]

#[path = "../../ssx-infra/tests/support/packaged_loopback.rs"]
mod packaged_loopback;

#[path = "o04/portal.rs"]
mod portal;

#[path = "o04_process/o05_grants.rs"]
mod o05_grants;

#[path = "o04_process/o05_tail.rs"]
mod o05_tail;

#[path = "o04/jev.rs"]
mod jev;

#[path = "o04/jobs_scholarly.rs"]
mod jobs_scholarly;

#[path = "o04/public_adapters.rs"]
mod public_adapters;

use serde_json::Value;
use ssx_infra::valkey::search_runtime::{CONFIGURED_SEARCH_ENGINES, DEFAULT_SEARCH_ENGINES};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

#[path = "o04/suggestions.rs"]
mod suggestions;

#[path = "o04/tls.rs"]
mod tls;

const SERVER: &str = env!("CARGO_BIN_EXE_ssx-server");
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const PROCESS_TIMEOUT: Duration = Duration::from_secs(15);

struct Scratch(PathBuf);
impl Scratch {
    fn create() -> Self {
        let root = std::env::var_os("SLOPSEARX_TEST_TEMP_ROOT")
            .map(PathBuf::from)
            .expect("owned private fixture root required");
        assert!(root.is_absolute() && root.is_dir());
        let path = root.join(format!("o04-{}", std::process::id()));
        fs::create_dir(&path).expect("create new private O04 fixture directory");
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
    assert!(socket.as_os_str().as_encoded_bytes().len() < 104);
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
    let deadline = Instant::now() + PROCESS_TIMEOUT;
    while UnixStream::connect(&socket).is_err() {
        assert!(
            process.0.try_wait().unwrap().is_none(),
            "Valkey exited early"
        );
        assert!(
            Instant::now() < deadline,
            "Valkey startup deadline exceeded"
        );
        thread::sleep(Duration::from_millis(10));
    }
    (process, socket)
}

fn mediawiki_fixture() -> (SocketAddr, thread::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let worker = thread::spawn(move || {
        let responses = [
            r#"["fixture article",["Fixture article"],[],[]]"#,
            r#"{"query":{"pages":{"1":{"title":"Fixture article","extract":"O04 private upstream content <fixture-data> & text"}}}}"#,
        ];
        let mut requests = Vec::new();
        let deadline = Instant::now() + PROCESS_TIMEOUT;
        for body in responses {
            let mut stream = loop {
                assert!(
                    Instant::now() < deadline,
                    "MediaWiki request deadline exceeded"
                );
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("MediaWiki fixture accept: {error}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream.set_read_timeout(Some(IO_TIMEOUT)).unwrap();
            stream.set_write_timeout(Some(IO_TIMEOUT)).unwrap();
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
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
        requests
    });
    (address, worker)
}

fn single_upstream_fixture(
    content_type: &'static str,
    body: &'static str,
) -> (SocketAddr, thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let worker = thread::spawn(move || {
        let deadline = Instant::now() + PROCESS_TIMEOUT + 4 * IO_TIMEOUT;
        let mut stream = loop {
            assert!(
                Instant::now() < deadline,
                "single upstream fixture request deadline exceeded"
            );
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("single upstream fixture accept: {error}"),
            }
        };
        stream.set_nonblocking(false).unwrap();
        stream.set_read_timeout(Some(IO_TIMEOUT)).unwrap();
        stream.set_write_timeout(Some(IO_TIMEOUT)).unwrap();
        let mut reader = BufReader::new(&stream);
        let mut request = String::new();
        reader.read_line(&mut request).unwrap();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                break;
            }
        }
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        request
    });
    (address, worker)
}

fn duckduckgo_fixture() -> (SocketAddr, thread::JoinHandle<Vec<(String, String)>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let worker = thread::spawn(move || {
        let mut requests = Vec::new();
        let deadline = Instant::now() + PROCESS_TIMEOUT;
        loop {
            let mut stream = loop {
                assert!(
                    Instant::now() < deadline,
                    "DuckDuckGo request deadline exceeded"
                );
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("DuckDuckGo fixture accept: {error}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream.set_read_timeout(Some(IO_TIMEOUT)).unwrap();
            stream.set_write_timeout(Some(IO_TIMEOUT)).unwrap();
            let mut reader = BufReader::new(&stream);
            let mut request_line = String::new();
            reader.read_line(&mut request_line).unwrap();
            let mut content_length = 0usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
                if let Some(value) = line
                    .strip_prefix("content-length:")
                    .or_else(|| line.strip_prefix("Content-Length:"))
                {
                    content_length = value.trim().parse().unwrap();
                }
            }
            let mut request_body = vec![0; content_length];
            reader.read_exact(&mut request_body).unwrap();
            requests.push((request_line, String::from_utf8(request_body).unwrap()));
            let is_bootstrap = requests.last().unwrap().0.contains(" /bootstrap ");
            let is_search = requests.last().unwrap().0.contains(" /search ");
            let body = if is_search {
                "<html><body><div class='result'><a class='result__a' href='https://fixture.invalid/ddg'>DuckDuckGo fixture</a><a class='result__snippet'>private loopback result</a></div><div class='result'><a class='result__a' href='https://fixture.invalid/extra'>Extra fixture</a></div></body></html>"
            } else {
                "<html><body>fixture bootstrap</body></html>"
            };
            let response = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            if is_search {
                response.unwrap();
                break;
            }
            let _ = response;
            assert!(is_bootstrap, "unexpected DuckDuckGo fixture request");
        }
        requests
    });
    (address, worker)
}

fn google_fixture() -> (SocketAddr, thread::JoinHandle<String>) {
    single_upstream_fixture(
        "text/html; charset=utf-8",
        concat!(
            "<html><body>",
            "<div class='g'><a href='https://fixture.invalid/google'><h3>Google fixture result</h3></a>",
            "<span class='st'>Private Google snippet</span></div>",
            "<div class='g'><a href='https://fixture.invalid/extra'><h3>Extra Google result</h3></a>",
            "<span class='st'>This result must be clipped</span></div>",
            "</body></html>"
        ),
    )
}

fn http_get(address: SocketAddr, path: &str) -> (u16, String) {
    let (status, _, body) = http_get_with_content_type(address, path);
    (status, body)
}

fn http_get_with_content_type(address: SocketAddr, path: &str) -> (u16, String, String) {
    let mut stream = TcpStream::connect_timeout(&address, IO_TIMEOUT).unwrap();
    stream.set_read_timeout(Some(IO_TIMEOUT)).unwrap();
    stream.set_write_timeout(Some(IO_TIMEOUT)).unwrap();
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    let (headers, body) = reply.split_once("\r\n\r\n").expect("HTTP response");
    let status = headers.split_whitespace().nth(1).unwrap().parse().unwrap();
    let content_type = headers
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        .expect("HTTP Content-Type")
        .1
        .trim();
    (status, content_type.to_owned(), body.to_owned())
}

fn start_fixture_process(mut command: Command, address_key: &str) -> (Process, SocketAddr) {
    let mut child = Process(
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .expect("start private O04 fixture process"),
    );
    let stdout = child.0.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    let reader = thread::spawn(move || {
        let mut line = String::new();
        let result = BufReader::new(stdout).read_line(&mut line).map(|_| line);
        let _ = tx.send(result);
    });
    let startup: Value = serde_json::from_str(&rx.recv_timeout(PROCESS_TIMEOUT).unwrap().unwrap())
        .expect("parse O04 fixture startup receipt");
    reader.join().unwrap();
    let address: SocketAddr = startup[address_key].as_str().unwrap().parse().unwrap();
    assert!(address.ip().is_loopback());
    (child, address)
}

fn bounded_output(command: &mut Command) -> std::process::Output {
    let mut child = command.spawn().expect("start bounded refusal process");
    let deadline = Instant::now() + PROCESS_TIMEOUT;
    loop {
        if child.try_wait().unwrap().is_some() {
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("startup refusal process exceeded its deadline");
        }
        thread::sleep(Duration::from_millis(10));
    }
    child
        .wait_with_output()
        .expect("collect bounded process output")
}

#[test]
fn packaged_native_search_uses_valkey_wikipedia_and_joins_on_sigterm() {
    if packaged_loopback::run_isolated(
        "packaged_native_search_uses_valkey_wikipedia_and_joins_on_sigterm",
    )
    .unwrap()
    {
        return;
    }
    assert_eq!(
        CONFIGURED_SEARCH_ENGINES,
        [
            "wikipedia",
            "npm",
            "crates",
            "pypi",
            "rubygems",
            "dockerhub",
            "nvd",
            "github",
            "duckduckgo",
            "google",
            "openalex",
            "clinicaltrials",
            "europepmc",
            "pubmed",
            "pubchem",
            "uniprot",
            "edgar",
            "fred",
            "openfda",
            "oyez",
            "openlibrary",
            "musicbrainz",
            "tmdb",
            "nominatim",
            "internetarchive",
            "brave",
            "reddit",
            "stackexchange",
            "hackernews",
            "huggingface",
            "ashby",
            "greenhouse",
            "lever",
            "arxiv",
            "semanticscholar",
        ]
    );
    assert_eq!(
        DEFAULT_SEARCH_ENGINES,
        [
            "wikipedia",
            "npm",
            "crates",
            "pypi",
            "rubygems",
            "dockerhub",
            "nvd",
            "github",
        ]
    );
    let scratch = Scratch::create();
    let (_store, socket) = private_valkey(&scratch.0);
    let (upstream, fixture) = mediawiki_fixture();
    let (rubygems_upstream, rubygems_fixture) = single_upstream_fixture(
        "application/json",
        r#"[{"name":"fixture-gem","version":"1.2.3","info":"Ruby fixture","downloads":42},{"name":"extra-gem","version":"9.9.9","info":"Should be truncated"}]"#,
    );
    let (dockerhub_upstream, dockerhub_fixture) = single_upstream_fixture(
        "application/json",
        r#"{"results":[{"name":"nginx","namespace":"library","description":"Docker fixture","pull_count":123,"star_count":7},{"name":"extra","namespace":"library","description":"Should be truncated"}]}"#,
    );
    let (duckduckgo_upstream, duckduckgo_fixture) = duckduckgo_fixture();
    let (google_upstream, google_fixture) = google_fixture();
    let (openalex_upstream, openalex_fixture) = single_upstream_fixture(
        "application/json",
        r#"{"results":[{"id":"https://openalex.org/W1","title":"OpenAlex fixture","publication_date":"2024-02-29"}]}"#,
    );
    let isolated_bin = scratch.0.join("isolated/bin");
    fs::create_dir_all(&isolated_bin).unwrap();
    let isolated_server = isolated_bin.join(format!("ssx-server{}", std::env::consts::EXE_SUFFIX));
    fs::copy(SERVER, &isolated_server).expect("copy packaged server into isolated bin");
    use std::os::unix::fs::PermissionsExt;
    assert_ne!(
        fs::metadata(&isolated_server).unwrap().permissions().mode() & 0o111,
        0
    );
    let html_helper = Path::new(SERVER)
        .parent()
        .unwrap()
        .join(format!("ssx-html-parser{}", std::env::consts::EXE_SUFFIX));
    fs::copy(
        html_helper,
        isolated_bin.join(format!("ssx-html-parser{}", std::env::consts::EXE_SUFFIX)),
    )
    .expect("copy selected HTML helper");
    assert!(
        !isolated_bin
            .join(format!("ssx-atom-parser{}", std::env::consts::EXE_SUFFIX))
            .exists()
    );
    let config = scratch.0.join("config.yml");
    fs::write(
        &config,
        format!(
            concat!(
                "engines:\n  wikipedia:\n    enabled: true\n    base_url: http://{fixture}/w/api.php\n",
                "  rubygems:\n    enabled: true\n    base_url: http://{rubygems}/api/v1/search.json\n    timeout_ms: 2500\n    max_results: 1\n",
                "  dockerhub:\n    enabled: true\n    base_url: http://{dockerhub}/v2/search/repositories\n    timeout_ms: 2500\n    max_results: 1\n",
                "  npm:\n    enabled: false\n  crates:\n    enabled: false\n",
                "  pypi:\n    enabled: false\n  nvd:\n    enabled: false\n  github:\n    enabled: false\n",
                "  duckduckgo:\n    enabled: true\n    base_url: http://{duckduckgo}/search\n    timeout_ms: 2500\n    max_results: 1\n",
                "  google:\n    enabled: true\n    base_url: http://{google}/search\n    timeout_ms: 2500\n    max_results: 1\n",
                "  openalex:\n    enabled: true\n    base_url: http://{openalex}\n    timeout_ms: 2500\n    max_results: 1\n"
            ),
            fixture = upstream,
            rubygems = rubygems_upstream,
            dockerhub = dockerhub_upstream,
            duckduckgo = duckduckgo_upstream,
            google = google_upstream,
            openalex = openalex_upstream
        ),
    )
    .unwrap();

    let disabled_config = scratch.0.join("disabled.yml");
    fs::write(
        &disabled_config,
        format!(
            "engines:\n  openalex:\n    enabled: false\n    base_url: http://{openalex}\n",
            openalex = openalex_upstream
        ),
    )
    .unwrap();
    let denied = bounded_output(
        Command::new(&isolated_server)
            .args(["--listen", "127.0.0.1:0", "--engine", "openalex"])
            .env_clear()
            .env("SLOPSEARX_CONFIG", &disabled_config)
            .stdout(Stdio::null())
            .stderr(Stdio::piped()),
    );
    assert!(!denied.status.success());
    assert!(
        String::from_utf8_lossy(&denied.stderr)
            .contains("native search cannot select an adapter disabled by configuration")
    );

    let no_call_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    no_call_listener.set_nonblocking(true).unwrap();
    let no_call_upstream = no_call_listener.local_addr().unwrap();
    let malformed = scratch.0.join("malformed.yml");
    fs::write(
        &malformed,
        format!(
            "engines:\n  openalex:\n    enabled: true\n    base_url: http://{openalex}\n    timeout_ms: invalid\n",
            openalex = no_call_upstream
        ),
    )
    .unwrap();
    let denied = bounded_output(
        Command::new(&isolated_server)
            .args(["--listen", "127.0.0.1:0", "--engine", "openalex"])
            .env_clear()
            .env("VALKEY_URL", format!("unix://{}", socket.display()))
            .env("SLOPSEARX_CONFIG", &malformed)
            .stdout(Stdio::null())
            .stderr(Stdio::piped()),
    );
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("invalid integer setting"));
    assert!(matches!(
        no_call_listener.accept(),
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock
    ));

    let mut default_server = Process(
        Command::new(&isolated_server)
            .args(["--listen", "127.0.0.1:0"])
            .env_clear()
            .env("VALKEY_URL", format!("unix://{}", socket.display()))
            .env("SLOPSEARX_CONFIG", &config)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .expect("start existing default engine selection"),
    );
    let stdout = default_server.0.stdout.take().unwrap();
    let (tx, startup) = mpsc::channel();
    let reader = thread::spawn(move || {
        let mut line = String::new();
        let result = BufReader::new(stdout).read_line(&mut line).map(|_| line);
        let _ = tx.send(result);
    });
    let line = startup
        .recv_timeout(PROCESS_TIMEOUT)
        .expect("default server startup")
        .unwrap();
    reader.join().unwrap();
    let startup: Value = serde_json::from_str(&line).expect("default server startup record");
    let default_address: SocketAddr = startup["address"].as_str().unwrap().parse().unwrap();
    assert_eq!(http_get(default_address, "/healthz"), (200, "OK".into()));
    let (status, body) = http_get(default_address, "/config");
    assert_eq!(status, 200);
    let default_config: Value = serde_json::from_str(&body).unwrap();
    let active: std::collections::BTreeSet<_> = default_config["engines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|engine| engine["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        active,
        std::collections::BTreeSet::from(["dockerhub", "rubygems", "wikipedia"]),
        "default selection remains the existing configured subset and omits OpenAlex"
    );
    portal::assert_landing(default_address, "dark", "Use darker mode", active.len());
    assert!(
        Command::new("/bin/kill")
            .args(["-TERM", &default_server.0.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    let deadline = Instant::now() + PROCESS_TIMEOUT;
    loop {
        if let Some(exit) = default_server.0.try_wait().unwrap() {
            assert!(exit.success(), "default native shutdown: {exit}");
            break;
        }
        assert!(Instant::now() < deadline, "default server failed to drain");
        thread::sleep(Duration::from_millis(10));
    }

    let mut server = Process(
        Command::new(&isolated_server)
            .args([
                "--listen",
                "127.0.0.1:0",
                "--engine",
                "wikipedia",
                "--engine",
                "rubygems",
                "--engine",
                "dockerhub",
                "--engine",
                "duckduckgo",
                "--engine",
                "google",
                "--engine",
                "openalex",
            ])
            .env_clear()
            .env("VALKEY_URL", format!("unix://{}", socket.display()))
            .env("SLOPSEARX_CONFIG", &config)
            .env("SLOPSEARX_PORTAL_DEFAULT_THEME", " DaRkEr ")
            .env(
                "ENGINE_DUCKDUCKGO_FALLBACK_BASE_URL",
                format!("http://{duckduckgo_upstream}/fallback"),
            )
            .env(
                "ENGINE_DUCKDUCKGO_BOOTSTRAP_URL",
                format!("http://{duckduckgo_upstream}/bootstrap"),
            )
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .expect("start actual packaged server"),
    );
    let stdout = server.0.stdout.take().unwrap();
    let (tx, startup) = mpsc::channel();
    let reader = thread::spawn(move || {
        let mut line = String::new();
        let result = BufReader::new(stdout).read_line(&mut line).map(|_| line);
        let _ = tx.send(result);
    });
    let line = startup
        .recv_timeout(PROCESS_TIMEOUT)
        .expect("native server startup")
        .unwrap();
    reader.join().unwrap();
    let startup: Value = serde_json::from_str(&line).expect("native server startup record");
    assert_eq!(startup["mode"], "native-search");
    let address: SocketAddr = startup["address"].as_str().unwrap().parse().unwrap();
    assert!(address.ip().is_loopback() && address.port() != 0);

    assert_eq!(http_get(address, "/healthz"), (200, "OK".into()));
    let (status, body) = http_get(address, "/health");
    assert_eq!(status, 200);
    let health: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(health["valkey_connected"], true);
    assert!(health["engines"]["wikipedia"].is_object());
    let (status, body) = http_get(address, "/config");
    assert_eq!(status, 200);
    let discovery: Value = serde_json::from_str(&body).unwrap();
    let active = discovery["engines"].as_array().unwrap();
    let active: std::collections::BTreeSet<_> = active
        .iter()
        .map(|engine| engine["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        active,
        std::collections::BTreeSet::from([
            "dockerhub",
            "duckduckgo",
            "google",
            "openalex",
            "rubygems",
            "wikipedia",
        ])
    );
    portal::assert_landing(address, "darker", "Use dark mode", active.len());
    portal::assert_errors(address);
    assert_eq!(http_get(address, "/search?format=json").0, 400);
    let (status, _) = http_get(
        address,
        "/search?q=fixture%20article&engines=wikipedia,hibp&format=json",
    );
    assert_eq!(
        status, 403,
        "mixed sensitive scope should fail before dispatch"
    );

    portal::assert_search_views(address);
    let requests = fixture.join().unwrap();
    assert_eq!(
        requests.len(),
        2,
        "JSON and YAML views should use the same cached capture as HTML"
    );
    assert!(
        requests[0].starts_with("GET /w/api.php?") && requests[0].contains("action=opensearch")
    );
    assert!(requests[1].starts_with("GET /w/api.php?") && requests[1].contains("action=query"));

    let (status, body) = http_get(address, "/search?q=fixture&engines=rubygems&format=json");
    assert_eq!(status, 200, "{body}");
    let response: Value = serde_json::from_str(&body).unwrap();
    let results = response["results"].as_array().unwrap();
    assert_eq!(results.len(), 1, "configured max_results must be projected");
    assert_eq!(results[0]["title"], "fixture-gem 1.2.3");
    let request = rubygems_fixture.join().unwrap();
    assert!(request.starts_with("GET /api/v1/search.json?"));
    assert!(request.contains("query=fixture"));

    let (status, body) = http_get(
        address,
        "/search?q=library%2Fnginx&engines=dockerhub&format=json",
    );
    assert_eq!(status, 200, "{body}");
    let response: Value = serde_json::from_str(&body).unwrap();
    let results = response["results"].as_array().unwrap();
    assert_eq!(results.len(), 1, "configured max_results must be projected");
    assert_eq!(results[0]["title"], "nginx");
    let request = dockerhub_fixture.join().unwrap();
    assert!(request.starts_with("GET /v2/search/repositories?"));
    assert!(request.contains("name=nginx"));
    assert!(request.contains("page_size=3"));

    let (status, body) = http_get(
        address,
        "/search?q=private%20query&engines=duckduckgo&format=json",
    );
    assert_eq!(status, 200, "{body}");
    let response: Value = serde_json::from_str(&body).unwrap();
    let results = response["results"].as_array().unwrap();
    assert_eq!(results.len(), 1, "configured max_results must be projected");
    assert_eq!(results[0]["title"], "DuckDuckGo fixture");
    assert_eq!(results[0]["content"], "private loopback result");
    let requests = duckduckgo_fixture.join().unwrap();
    assert!(requests.last().unwrap().0.starts_with("POST /search "));
    assert!(requests.last().unwrap().1.contains("q=private+query"));
    assert!(
        requests
            .iter()
            .all(|request| request.0.contains(" /bootstrap ") || request.0.contains(" /search "))
    );

    let (status, body) = http_get(
        address,
        "/search?q=private%20google%20query&engines=google&format=json",
    );
    assert_eq!(status, 200, "{body}");
    let response: Value = serde_json::from_str(&body).unwrap();
    let results = response["results"].as_array().unwrap();
    assert_eq!(results.len(), 1, "Google max_results must be projected");
    assert_eq!(results[0]["title"], "Google fixture result");
    assert_eq!(results[0]["content"], "Private Google snippet");
    let request = google_fixture.join().unwrap();
    assert!(request.starts_with("GET /search?"));
    assert!(request.contains("q=private+google+query"));
    assert!(request.contains("hl=en"));
    assert!(request.contains("num=1"));

    let (status, body) = http_get(
        address,
        "/search?q=fixture&engines=openalex&date_from=2024-02-29&format=json",
    );
    assert_eq!(status, 200, "{body}");
    let response: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(response["results"][0]["title"], "OpenAlex fixture");
    assert_eq!(response["results"][0]["url"], "https://openalex.org/W1");
    assert_eq!(response["results"][0]["publishedDate"], "2024-02-29");
    let request = openalex_fixture.join().unwrap();
    assert!(
        request.starts_with("GET /works?search=fixture"),
        "{request}"
    );
    assert!(
        request.contains("from_publication_date%3A2024-02-29"),
        "{request}"
    );

    stop_server(&mut server, address);
    suggestions::qualify(&scratch, &isolated_server, &socket);
    public_adapters::qualify(&scratch, &isolated_server);
    jobs_scholarly::qualify(&scratch, &isolated_server);
}

fn stop_server(server: &mut Process, address: SocketAddr) {
    assert!(
        Command::new("/bin/kill")
            .args(["-TERM", &server.0.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    let deadline = Instant::now() + PROCESS_TIMEOUT;
    loop {
        if let Some(exit) = server.0.try_wait().unwrap() {
            assert!(exit.success(), "native shutdown: {exit}");
            break;
        }
        assert!(Instant::now() < deadline, "native listener failed to drain");
        thread::sleep(Duration::from_millis(10));
    }
    assert!(TcpStream::connect_timeout(&address, IO_TIMEOUT).is_err());
}
