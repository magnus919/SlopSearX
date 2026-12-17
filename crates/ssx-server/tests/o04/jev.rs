use super::{
    PROCESS_TIMEOUT, Process, SERVER, Scratch, http_get, private_valkey, stop_server,
    tls::generate_fixture_certificates,
};
use serde_json::Value;
use std::{
    fs,
    io::{BufRead, BufReader},
    net::{Ipv4Addr, SocketAddr, ToSocketAddrs},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
};

const KEY: &str = "o04-private-jev";
const AUTHORITY: &str = "api.typesafe.ai";
const WIKIPEDIA: &str = "O04 Wikipedia article";
const OPENALEX: &str = "O04 OpenAlex publication";

fn assert_private_network() {
    assert_eq!(std::env::consts::OS, "linux");
    let host_netns = PathBuf::from(std::env::var_os("SLOPSEARX_TEST_JEV_HOST_NETNS").unwrap());
    assert_ne!(fs::read_link("/proc/self/ns/net").unwrap(), host_netns);
    let expected_uid: u32 = std::env::var("SLOPSEARX_TEST_JEV_UID")
        .unwrap()
        .parse()
        .unwrap();
    assert_ne!(expected_uid, 0);
    let status = fs::read_to_string("/proc/self/status").unwrap();
    let values = |field| {
        status
            .lines()
            .find_map(|line| line.strip_prefix(field))
            .unwrap()
            .split_whitespace()
    };
    let uids: Vec<u32> = values("Uid:").map(|value| value.parse().unwrap()).collect();
    assert_eq!(uids, [expected_uid; 4]);
    for field in ["CapEff:", "CapPrm:", "CapAmb:"] {
        assert_eq!(
            u64::from_str_radix(values(field).next().unwrap(), 16).unwrap(),
            0
        );
    }
    let devices = fs::read_to_string("/proc/net/dev").unwrap();
    let interfaces: Vec<_> = devices
        .lines()
        .filter_map(|line| line.split_once(':').map(|(name, _)| name.trim()))
        .collect();
    assert_eq!(
        interfaces,
        ["lo"],
        "Jev test requires loopback-only networking"
    );
    let routes = fs::read_to_string("/proc/net/route").unwrap();
    assert!(
        routes
            .lines()
            .skip(1)
            .all(|line| line.split_whitespace().next() == Some("lo"))
    );
    let addresses: Vec<_> = (AUTHORITY, 443).to_socket_addrs().unwrap().collect();
    let loopback = SocketAddr::from((Ipv4Addr::LOCALHOST, 443));
    assert!(!addresses.is_empty() && addresses.iter().all(|address| *address == loopback));
}

fn startup(mut command: Command, address_key: &str) -> (Process, SocketAddr) {
    let mut child = Process(
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .expect("start private O04 Jev process"),
    );
    let stdout = child.0.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    let reader = thread::spawn(move || {
        let mut line = String::new();
        let result = BufReader::new(stdout).read_line(&mut line).map(|_| line);
        let _ = tx.send(result);
    });
    let startup: Value = serde_json::from_str(&rx.recv_timeout(PROCESS_TIMEOUT).unwrap().unwrap())
        .expect("parse private process startup receipt");
    reader.join().unwrap();
    let address: SocketAddr = startup[address_key].as_str().unwrap().parse().unwrap();
    assert!(address.ip().is_loopback());
    (child, address)
}

fn start_server(
    executable: &Path,
    config: &Path,
    socket: &Path,
    ca: &Path,
    key: Option<&str>,
) -> (Process, SocketAddr) {
    let mut command = Command::new(executable);
    command
        .args([
            "--listen",
            "127.0.0.1:0",
            "--engine",
            "wikipedia",
            "--engine",
            "openalex",
        ])
        .env_clear()
        .env("SLOPSEARX_CONFIG", config)
        .env("VALKEY_URL", format!("unix://{}", socket.display()))
        .env("SSL_CERT_FILE", ca);
    if let Some(key) = key {
        command.env("TYPESAFE_API_KEY", key);
    }
    startup(command, "address")
}

fn search(address: SocketAddr, query: &str, explicit: bool) -> Value {
    let scope = if explicit {
        "&engines=wikipedia,openalex"
    } else {
        ""
    };
    let (status, body) = http_get(address, &format!("/search?q={query}{scope}&format=json"));
    assert_eq!(status, 200, "{body}");
    serde_json::from_str(&body).unwrap()
}

fn titles(response: &Value) -> Vec<&str> {
    response["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["title"].as_str().unwrap())
        .collect()
}

fn calls(path: &Path) -> Vec<String> {
    fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

#[test]
#[ignore = "requires the dedicated disposable Linux CI network"]
fn packaged_jev_routes_reranks_and_drains_with_private_tls() {
    assert_private_network();
    let node = PathBuf::from(std::env::var_os("SLOPSEARX_TEST_JEV_NODE").unwrap());
    assert!(node.is_absolute() && node.is_file());
    let scratch = Scratch::create();
    let root = &scratch.0;
    let (_valkey, socket) = private_valkey(root);
    generate_fixture_certificates(root, &[AUTHORITY]);
    let trace = root.join("jev-calls");
    fs::write(&trace, "").unwrap();
    let mut fixture = Command::new(node);
    fixture
        .env_clear()
        .current_dir(root)
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/o04/jev-fixture.mjs"
        ))
        .args(["leaf.key", "leaf.pem", "jev-calls"]);
    let (_fixture, adapters) = startup(fixture, "adapters");
    let config = root.join("jev.yml");
    fs::write(
        &config,
        format!(
            "routing:\n  enabled: false\nengines:\n  wikipedia:\n    enabled: true\n    base_url: http://{adapters}/w/api.php\n  openalex:\n    enabled: true\n    base_url: http://{adapters}\n"
        ),
    )
    .unwrap();
    let installed = root.join("ssx-server");
    fs::copy(SERVER, &installed).unwrap();
    let ca = root.join("ca.pem");

    let (mut disabled, address) = start_server(&installed, &config, &socket, &ca, None);
    let no_key = search(address, "jev-proof", false);
    assert_eq!(titles(&no_key), [WIKIPEDIA]);
    assert!(no_key["meta"]["jev_routing"].is_null());
    let expected_fallback = search(address, "jev-rerank-error", true);
    assert_eq!(titles(&expected_fallback), [WIKIPEDIA, OPENALEX]);
    assert!(calls(&trace).is_empty());
    stop_server(&mut disabled, address);

    let (mut enabled, address) = start_server(&installed, &config, &socket, &ca, Some(KEY));
    let enhanced = search(address, "jev-proof", false);
    assert_eq!(
        enhanced["meta"]["jev_routing"]["added_engines"],
        serde_json::json!(["openalex"])
    );
    assert_eq!(titles(&enhanced), [OPENALEX, WIKIPEDIA]);
    assert_eq!(calls(&trace), ["routing", "reranking"]);
    let cached = search(address, "jev-proof", false);
    assert_eq!(cached["meta"]["cached"], true);
    assert_eq!(titles(&cached), [OPENALEX, WIKIPEDIA]);
    let (status, portal) = http_get(address, "/search?q=jev-proof");
    assert_eq!(status, 200);
    assert!(portal.contains("Semantic relevance orders the bounded shortlist"));
    assert_eq!(calls(&trace), ["routing", "reranking"]);

    let (status, _) = http_get(
        address,
        "/search?q=jev-malformed&date_from=not-a-date&format=json",
    );
    assert_eq!(status, 400);
    assert_eq!(calls(&trace), ["routing", "reranking"]);

    let routing_error = search(address, "jev-routing-error", false);
    assert_eq!(titles(&routing_error), [WIKIPEDIA]);
    assert!(routing_error["meta"]["jev_routing"].is_null());
    assert_eq!(calls(&trace), ["routing", "reranking", "routing"]);

    for _ in 0..2 {
        let rerank_error = search(address, "jev-rerank-error", true);
        assert_eq!(titles(&rerank_error), titles(&expected_fallback));
        assert!(rerank_error["meta"]["jev_routing"].is_null());
        assert_eq!(rerank_error["meta"]["cached"], false);
    }
    let expected = ["routing", "reranking", "routing", "reranking", "reranking"];
    assert_eq!(calls(&trace), expected);
    stop_server(&mut enabled, address);

    let (mut blank_key, address) = start_server(&installed, &config, &socket, &ca, Some(" \t"));
    let keyless = search(address, "jev-proof", false);
    assert_eq!(titles(&keyless), [WIKIPEDIA]);
    assert!(keyless["meta"]["jev_routing"].is_null());
    assert_eq!(calls(&trace), expected);
    stop_server(&mut blank_key, address);

    println!("O04_INSTALLED_JEV_ROUTING_RERANKING_COMPLETE");
}
