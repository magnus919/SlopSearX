//! Hosted-only proof of the shipped operator inside a disposable Linux network.

use super::*;
use std::{
    io::{BufRead, BufReader},
    net::{Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    process::Child,
    time::{Duration, Instant},
};

mod custodian;
mod live_profiles;
mod verify;

const BINARY: &str = env!("CARGO_BIN_EXE_ssx-coverage-replay");
const HOSTS: &[&str] = &[
    "api.github.com",
    "export.arxiv.org",
    "api.openalex.org",
    "en.wikipedia.org",
    "candidate.example",
    "api.typesafe.ai",
];

struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn assert_private_network() {
    let parent = PathBuf::from(std::env::var_os("SSX_O07_HOST_NETNS").unwrap());
    assert_ne!(fs::read_link("/proc/self/ns/net").unwrap(), parent);
    let uid = nix::unistd::geteuid().as_raw();
    assert_ne!(uid, 0);
    assert_eq!(
        uid.to_string(),
        std::env::var("SSX_O07_RUNNER_UID").unwrap()
    );
    let status = fs::read_to_string("/proc/self/status").unwrap();
    for field in ["CapEff:", "CapPrm:", "CapAmb:", "CapBnd:"] {
        let value = status
            .lines()
            .find_map(|line| line.strip_prefix(field))
            .unwrap();
        assert_eq!(u64::from_str_radix(value.trim(), 16).unwrap(), 0, "{field}");
    }
    let interfaces = fs::read_to_string("/proc/net/dev").unwrap();
    assert_eq!(
        interfaces
            .lines()
            .skip(2)
            .map(|line| line.split_once(':').unwrap().0.trim())
            .collect::<Vec<_>>(),
        ["lo"]
    );
    for address in ["203.0.113.1:9", "[2001:db8::1]:9"] {
        let error =
            TcpStream::connect_timeout(&address.parse().unwrap(), Duration::from_millis(500))
                .expect_err("non-loopback must fail before the fixture starts");
        assert!(
            [
                nix::errno::Errno::ENETUNREACH,
                nix::errno::Errno::EPERM,
                nix::errno::Errno::EACCES
            ]
            .iter()
            .any(|errno| error.raw_os_error() == Some(*errno as i32)),
            "{error}"
        );
    }
    for host in HOSTS {
        let addresses = (*host, 443).to_socket_addrs().unwrap().collect::<Vec<_>>();
        assert!(!addresses.is_empty());
        assert!(
            addresses
                .iter()
                .all(|addr| *addr == SocketAddr::from((Ipv4Addr::LOCALHOST, 443)))
        );
    }
}

fn private_tree(dir: &Path) {
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(dir)
        .unwrap();
}

fn write_private(path: &Path, raw: &[u8]) -> String {
    use std::io::Write;
    let mut file = fs::OpenOptions::new()
        .mode(0o600)
        .write(true)
        .create_new(true)
        .open(path)
        .unwrap();
    file.write_all(raw).unwrap();
    file.sync_all().unwrap();
    sha256(raw)
}

fn canonical(value: &Value) -> Vec<u8> {
    ssx_json::canonical_json_text(&value.to_string(), ssx_json::JsonProfile::Utf8Compact).unwrap()
}

fn json_at(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn certificates(directory: &Path) {
    let names = HOSTS
        .iter()
        .map(|host| format!("DNS:{host}"))
        .collect::<Vec<_>>()
        .join(",");
    write_private(&directory.join("extensions"), format!(
        "subjectAltName={names}\nbasicConstraints=critical,CA:FALSE\nextendedKeyUsage=serverAuth\n"
    ).as_bytes());
    for args in [
        vec![
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-days",
            "1",
            "-subj",
            "/CN=O07 synthetic fixture CA",
            "-keyout",
            "ca.key",
            "-out",
            "ca.pem",
        ],
        vec![
            "req",
            "-new",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-subj",
            "/CN=candidate.example",
            "-keyout",
            "leaf.key",
            "-out",
            "leaf.req",
        ],
        vec![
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
            "extensions",
            "-out",
            "leaf.pem",
        ],
    ] {
        let result = Command::new("/usr/bin/openssl")
            .env_clear()
            .current_dir(directory)
            .args(args)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    set_private_file_mode(&directory.join("ca.pem"));
}

fn stage_clock() -> Vec<u8> {
    use time::{OffsetDateTime, format_description::well_known::Rfc3339};
    let now = OffsetDateTime::now_utc() - time::Duration::seconds(2);
    let mono = nix::time::clock_gettime(nix::time::ClockId::CLOCK_MONOTONIC).unwrap();
    let started = mono.tv_sec() as f64 + mono.tv_nsec() as f64 / 1_000_000_000.0 - 2.0;
    let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap();
    canonical(&json!({
        "schema":"coverage-frozen-collection-stage-clock/1",
        "clock_origin_sha256":sha256(boot.trim().as_bytes()),
        "stage_started_monotonic":started,"stage_deadline_monotonic":started+28_800.0,
        "stage_started_utc":now.format(&Rfc3339).unwrap(),
        "stage_deadline_utc":(now+time::Duration::seconds(28_800)).format(&Rfc3339).unwrap(),
    }))
}

#[test]
#[ignore = "requires the hosted disposable Linux network with verified no egress"]
fn shipped_operator_executes_complete_registered_stage_with_synthetic_peers() {
    assert_private_network();
    let scratch = Scratch::new();
    fs::set_permissions(&scratch.0, fs::Permissions::from_mode(0o700)).unwrap();
    let (config_path, _, artifacts) = registered_frozen_v4_config(&scratch, "development");
    let checkout = repository_root().canonicalize().unwrap();
    let (_, _, offline_fixture) = offline_inconclusive_fixture(&scratch, &config_path, &artifacts);
    let manifest = offline_fixture.join("acquisition-manifest.json");
    let plan = offline_fixture.join("acquisition-plan.json");
    let schedule = accepted_process(
        Command::new(BINARY)
            .arg("prepare-acquisition")
            .arg(&manifest)
            .arg(sha256(&fs::read(&manifest).unwrap()))
            .arg(&plan),
        "compile fixture acquisition",
    );
    let operations = schedule["operations"].as_array().unwrap();
    assert_eq!(operations.len(), 13);
    let scenarios = operations
        .iter()
        .enumerate()
        .flat_map(|(i, operation)| synthetic_acquisition_scenarios(operation, i + 1))
        .collect::<Vec<_>>();

    let wire = scratch.0.join("wire");
    private_tree(&wire);
    certificates(&wire);
    write_private(
        &wire.join("acquisition-wire.json"),
        &canonical(&json!(scenarios)),
    );
    write_private(
        &wire.join("candidate-identity.json"),
        &fs::read(&artifacts["candidate_identity"]).unwrap(),
    );
    let node = PathBuf::from(std::env::var_os("SSX_O07_NODE").unwrap());
    assert!(node.is_absolute() && node.is_file());
    let mut server = Process(
        Command::new(node)
            .env_clear()
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/coverage_operator_positive/wire.mjs"
            ))
            .arg(&wire)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut startup = String::new();
    BufReader::new(server.0.stdout.take().unwrap())
        .read_line(&mut startup)
        .unwrap();
    let startup: Value = serde_json::from_str(&startup).expect("synthetic wire startup");
    let port = u16::try_from(startup["answer_port"].as_u64().unwrap()).unwrap();
    assert_ne!(port, 0);

    let mut config = json_at(&config_path);
    let executable_pin = sha256(&fs::read(BINARY).unwrap());
    config["native_frozen_collection"] =
        json!({"executable":BINARY,"executable_sha256":executable_pin});
    config["private_paths"]["capture_ca_bundle"] = json!(wire.join("ca.pem"));
    config["answer_endpoint"] = json!(format!("http://127.0.0.1:{port}/v1"));
    config["allow_trusted_private_http"] = json!(true);
    for dir in config["directories"].as_object().unwrap().values() {
        private_tree(Path::new(dir.as_str().unwrap()));
    }
    for (field, key) in [
        ("candidate_operator_token", "o07-synthetic-capture"),
        ("selector_api_key", "o07-synthetic-selector"),
        ("answer_api_key", "o07-synthetic-answer"),
    ] {
        write_private(
            Path::new(config["private_paths"][field].as_str().unwrap()),
            key.as_bytes(),
        );
    }
    let config_raw = canonical(&config);
    fs::write(&config_path, &config_raw).unwrap();
    let config_pin = sha256(&config_raw);
    let root = scratch.0.join("custodian");
    let output = scratch.0.join("operator");
    private_tree(&root);
    let clock = stage_clock();
    let clock_pin = write_private(&root.join("clock.json"), &clock);
    let mut control = canonical(&json!({
        "schema":"coverage-native-operator-control/1","stage_uuid":config["stage_uuid"],
        "source_revision":config["source_revision"],"config_sha256":config_pin,
        "executable_sha256":executable_pin,"clock_sha256":clock_pin,
    }));
    control.push(b'\n');
    let control_pin = write_private(&root.join("operator.json"), &control);
    let stderr = scratch.0.join("operator.stderr");
    let stdout = scratch.0.join("operator.stdout");
    let mut operator = Process(
        Command::new(BINARY)
            .env_clear()
            .env("PATH", "/no-python-no-user-tools")
            .env("SSL_CERT_FILE", wire.join("ca.pem"))
            .args(["run-registered-stage", "--config"])
            .arg(&config_path)
            .args(["--config-sha256", &config_pin, "--checkout"])
            .arg(&checkout)
            .arg("--authority-directory")
            .arg(&root)
            .args(["--authority-sha256", &control_pin, "--output-directory"])
            .arg(&output)
            .stdout(fs::File::create(&stdout).unwrap())
            .stderr(fs::File::create(&stderr).unwrap())
            .spawn()
            .unwrap(),
    );
    let mut issuer = custodian::FixtureCustodian {
        config,
        artifacts,
        root,
        output,
        wire,
        clock,
        manifest,
        plan,
        executable_pin,
        config_pin,
        active: None,
    };
    issuer.respond_to_all(&mut operator.0, &stderr);
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        if let Some(status) = operator.0.try_wait().unwrap() {
            assert!(status.success(), "{}", fs::read_to_string(&stderr).unwrap());
            break;
        }
        assert!(
            Instant::now() < deadline,
            "synthetic answer execution deadline"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    verify::complete(&issuer, &stdout, &scenarios);
}
