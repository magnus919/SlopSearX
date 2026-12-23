//! Hosted-only proof of the shipped operator inside a disposable Linux network.

use super::*;
use std::{
    io::{BufRead, BufReader},
    net::{Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    process::Child,
    time::{Duration, Instant},
};

mod acquisition_evidence;
mod custodian;
mod evaluation;
mod evidence;
mod frozen_grading;
mod frozen_settlement;
mod grader_host;
mod live_profiles;
mod native_evaluation;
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
        .unwrap_or_else(|error| {
            panic!("cannot create fixture evidence {}: {error}", path.display())
        });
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
    use frozen_settlement::Case;
    for case in [Case::Complete, Case::HealthFailure, Case::HealthNoAck] {
        exercise_frozen_stage(case);
    }
}

#[test]
#[ignore = "requires the hosted disposable Linux network with verified no egress"]
fn shipped_frozen_stage_closes_blinded_grades_with_synthetic_peers() {
    assert_private_network();
    frozen_settlement::check_failure_diagnostics();
    exercise_frozen_stage(frozen_settlement::Case::Grader);
}

fn exercise_frozen_stage(case: frozen_settlement::Case) {
    use frozen_settlement::Case;
    let scratch = Scratch::new();
    fs::set_permissions(&scratch.0, fs::Permissions::from_mode(0o700)).unwrap();
    let (config_path, _, artifacts) = registered_frozen_v4_config(&scratch, "development");
    let (_, _, offline_fixture) = offline_inconclusive_fixture(&scratch, &config_path, &artifacts);
    let manifest = offline_fixture.join("acquisition-manifest.json");
    let plan = offline_fixture.join("acquisition-plan.json");
    let mut config = json_at(&config_path);
    config["native_frozen_collection"] =
        json!({"executable":BINARY,"executable_sha256":sha256(&fs::read(BINARY).unwrap())});
    let (mut issuer, stdout, scenarios) = run_fixture(
        &scratch,
        &config_path,
        config,
        artifacts,
        manifest,
        plan,
        Some(case),
    );
    let controller = issuer
        .controller
        .as_ref()
        .expect("measured controller was required");
    if case == Case::Complete {
        verify::complete(
            &issuer,
            &controller.bundle.join("operator-terminal.json"),
            &scenarios,
        );
    }
    controller.check(&issuer, &stdout, &scenarios);
    if case == Case::Complete {
        native_evaluation::check(&issuer);
    }
    if case == Case::Grader {
        let grade = issuer
            .reference_grade
            .take()
            .expect("sealed reference grade");
        frozen_grading::check_reference_recovery(&issuer, grade);
        frozen_grading::answers(&issuer);
    }
}

#[test]
#[ignore = "requires the hosted disposable Linux network with verified no egress"]
fn shipped_operator_composes_both_live_profiles_through_answer_execution() {
    assert_private_network();
    for profile in [1, 2] {
        let scratch = Scratch::new();
        fs::set_permissions(&scratch.0, fs::Permissions::from_mode(0o700)).unwrap();
        let fixture =
            live_profiles::from_fixture(&scratch, profile, &repository_root(), profile == 1);
        let manifest = scratch.0.join("manifest.json");
        let plan = scratch.0.join("plan.json");
        write_private(&manifest, &fixture.manifest);
        write_private(&plan, &fixture.plan);
        let (issuer, stdout, scenarios) = run_fixture(
            &scratch,
            &fixture.config_path,
            fixture.config,
            fixture.paths,
            manifest,
            plan,
            None,
        );
        verify::composed(
            &issuer,
            &stdout,
            &scenarios,
            &format!("composed-live-profile-{profile}"),
        );
    }
}

#[test]
#[ignore = "requires the hosted disposable Linux network with verified no egress"]
fn shipped_operator_imports_saved_development_and_executes_fresh_selector_and_answers() {
    assert_private_network();
    let origin_scratch = Scratch::new();
    fs::set_permissions(&origin_scratch.0, fs::Permissions::from_mode(0o700)).unwrap();
    let (origin_path, _, origin_artifacts) =
        registered_frozen_v4_config(&origin_scratch, "development");
    let (_, _, fixture) =
        offline_inconclusive_fixture(&origin_scratch, &origin_path, &origin_artifacts);
    let mut origin_config = json_at(&origin_path);
    origin_config["native_frozen_collection"] =
        json!({"executable":BINARY,"executable_sha256":sha256(&fs::read(BINARY).unwrap())});
    let (origin, _, _) = run_fixture(
        &origin_scratch,
        &origin_path,
        origin_config,
        origin_artifacts,
        fixture.join("acquisition-manifest.json"),
        fixture.join("acquisition-plan.json"),
        None,
    );

    let scratch = Scratch::new();
    fs::set_permissions(&scratch.0, fs::Permissions::from_mode(0o700)).unwrap();
    let (config_path, _, artifacts) = registered_frozen_v4_config(&scratch, "development");
    let mut config = json_at(&config_path);
    let collection = origin.stage_root().join("collection");
    let capture = origin.root_for("capture_receipts").join(origin.stage());
    let collection_files = inventory(&collection, "collection");
    let captures = inventory(&capture, "capture");
    let mut package = canonical(&json!(
        collection_files.iter().chain(&captures).collect::<Vec<_>>()
    ));
    package.push(b'\n');
    let package_pin = sha256(&package);
    let mut collection_rows = collection_files;
    for row in &mut collection_rows {
        row.as_object_mut().unwrap().remove("tree");
    }
    let historical = json_at(&collection.join("frozen-pool-evidence.json"));
    let qualification = json_at(&capture.join("protected-capture-qualification.json"));
    let runner_source = scratch.0.join("historical-runner.rs");
    let runner_pin = write_private(
        &runner_source,
        &fs::read(
            repository_root()
                .join("crates/ssx-infra/src/bin/ssx-coverage-replay/acquisition_live_stage.rs"),
        )
        .unwrap(),
    );
    let mut protocol = json_at(&artifacts["protocol"]);
    protocol["schema"] = json!("coverage-first-study-protocol/3");
    protocol["pool_input_mode_by_stage"]["development"] = json!("saved-corpus/1");
    protocol["inputs"]["source_artifact_reuse"] = json!("development-only");
    protocol["saved_development_origin"] = json!({
        "stage_uuid":origin.stage(),"source_revision":historical["source_revision"],
        "package_sha256":package_pin,
        "capture_producer_source_sha256":qualification["bindings"]["capture_module_sha256"],
        "historical_grades_reused":false,"original_quality_credit":false,
    });
    let protocol_raw = canonical(&protocol);
    fs::write(&artifacts["protocol"], &protocol_raw).unwrap();
    let mut initial = json_at(&artifacts["initial_registration"]);
    initial["pins"]["protocol"] = json!(sha256(&protocol_raw));
    let initial = canonical(&initial);
    fs::write(&artifacts["initial_registration"], &initial).unwrap();
    config["initial_registration_sha256"] = json!(sha256(&initial));
    config["saved_origin"] = json!({
        "registration":{
            "stage_kind":"development","stage_uuid":origin.stage(),"source_revision":historical["source_revision"],
            "source_closure_sha256":historical["source_closure_sha256"],"protocol_sha256":historical["protocol_sha256"],
            "cohorts_sha256":historical["cohorts_sha256"],"candidate_identity_sha256":historical["candidate_identity_sha256"],
            "candidate_endpoint_sha256":historical["candidate_endpoint_sha256"],"acquisition_plan_sha256":historical["acquisition_plan_sha256"],
            "evidence_sha256":sha256(&fs::read(collection.join("frozen-pool-evidence.json")).unwrap()),
            "collector_receipt_sha256":historical["collector_receipt_sha256"],"availability_sha256":historical["availability_sha256"],
        },
        "collection_directory":collection,"capture_stage_directory":capture,
        "operation_runner_source_sha256":runner_pin,"operation_runner_source_sidecar":runner_source,
        "expected_package_sha256":package_pin,"expected_collection_receipt_inventory_sha256":sha256(&canonical(&json!(collection_rows))),
        "expected_capture_manifest_sha256":sha256(&fs::read(capture.join("source-manifest.json")).unwrap()),
        "expected_capture_inventory_sha256":sha256(&fs::read(capture.join("inventory.json")).unwrap()),
    });
    fs::write(&config_path, canonical(&config)).unwrap();
    let (_, _, fixture) = offline_inconclusive_fixture(&scratch, &config_path, &artifacts);
    let (issuer, stdout, scenarios) = run_fixture(
        &scratch,
        &config_path,
        config,
        artifacts,
        fixture.join("acquisition-manifest.json"),
        fixture.join("acquisition-plan.json"),
        None,
    );
    verify::composed(&issuer, &stdout, &scenarios, "composed-saved-development");
    assert_eq!(inventory(&collection, "collection"), {
        let mut rows = collection_rows;
        for row in &mut rows {
            row["tree"] = json!("collection");
        }
        rows
    });
    assert_eq!(inventory(&capture, "capture"), captures);
}

fn inventory(root: &Path, tree: &str) -> Vec<Value> {
    fn collect(root: &Path, dir: &Path, files: &mut BTreeMap<String, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                collect(root, &path, files);
            } else {
                files.insert(
                    path.strip_prefix(root).unwrap().to_str().unwrap().into(),
                    fs::read(path).unwrap(),
                );
            }
        }
    }
    let mut files = BTreeMap::new();
    collect(root, root, &mut files);
    files
        .into_iter()
        .map(|(name, bytes)| {
            json!({
                "bytes":bytes.len(),"name":name,"sha256":sha256(&bytes),"tree":tree,
            })
        })
        .collect()
}

fn run_fixture(
    scratch: &Scratch,
    config_path: &Path,
    mut config: Value,
    artifacts: BTreeMap<String, PathBuf>,
    manifest: PathBuf,
    plan: PathBuf,
    frozen_case: Option<frozen_settlement::Case>,
) -> (custodian::FixtureCustodian, PathBuf, Vec<Value>) {
    let checkout = repository_root().canonicalize().unwrap();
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
    let registration = json_at(&artifacts["initial_registration"]);
    let scenarios = if config["saved_origin"].is_object() {
        Vec::new()
    } else {
        operations
            .iter()
            .enumerate()
            .flat_map(|(i, operation)| {
                let mut scenarios = synthetic_acquisition_scenarios(operation, i + 1);
                if i >= 8
                    && registration["navigation_skip_reasons"][i - 8] == "production-arity-lt-2"
                {
                    let [scenario] = scenarios.as_mut_slice() else {
                        panic!("navigation arity fixture requires one GitHub response");
                    };
                    let bytes = STANDARD
                        .decode(scenario["outcome"]["body_base64"].as_str().unwrap())
                        .unwrap();
                    let mut body: Value = serde_json::from_slice(&bytes).unwrap();
                    body["items"].as_array_mut().unwrap().truncate(1);
                    body["total_count"] = json!(1);
                    let bytes = canonical(&body);
                    scenario["outcome"]["body_base64"] = json!(STANDARD.encode(&bytes));
                    scenario["outcome"]["body_sha256"] = json!(sha256(&bytes));
                }
                scenarios
            })
            .collect::<Vec<_>>()
    };

    let wire = scratch.0.join("wire");
    private_tree(&wire);
    certificates(&wire);
    if let Some(case) = frozen_case {
        write_private(
            &wire.join("frozen-health-control.json"),
            &canonical(&json!(case.name())),
        );
    }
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

    let executable_pin = sha256(&fs::read(BINARY).unwrap());
    if config["saved_origin"].is_object() {
        config["private_paths"]
            .as_object_mut()
            .unwrap()
            .remove("candidate_operator_token");
    } else {
        config["private_paths"]["capture_ca_bundle"] = json!(wire.join("ca.pem"));
    }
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
        if let Some(path) = config["private_paths"][field].as_str() {
            write_private(Path::new(path), key.as_bytes());
        }
    }
    let config_raw = canonical(&config);
    fs::write(config_path, &config_raw).unwrap();
    set_private_file_mode(config_path);
    let config_pin = sha256(&config_raw);
    let root = scratch.0.join("custodian");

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
    let controller = frozen_case.map(|case| {
        frozen_settlement::Controller::issue(
            case,
            &scratch.0,
            &config,
            config_path,
            &checkout,
            &root,
            &wire,
        )
    });
    let output = controller.as_ref().map_or_else(
        || scratch.0.join("operator"),
        |run| run.bundle.join("operator-output"),
    );
    let mut command = if let Some(run) = &controller {
        run.command()
    } else {
        let mut command = Command::new(BINARY);
        command
            .env_clear()
            .env("PATH", "/no-python-no-user-tools")
            .env("SSL_CERT_FILE", wire.join("ca.pem"))
            .args(["run-registered-stage", "--config"])
            .arg(config_path)
            .args(["--config-sha256", &config_pin, "--checkout"])
            .arg(&checkout)
            .arg("--authority-directory")
            .arg(&root)
            .args(["--authority-sha256", &control_pin, "--output-directory"])
            .arg(&output);
        command
    };
    let mut operator = Process(
        command
            .stdout(fs::File::create(&stdout).unwrap())
            .stderr(fs::File::create(&stderr).unwrap())
            .spawn()
            .unwrap(),
    );
    let o08_evidence = (frozen_case == Some(frozen_settlement::Case::Complete)).then(|| {
        PathBuf::from(std::env::var_os("SSX_O07_EVIDENCE").unwrap()).join("O08-selector-evidence")
    });
    let mut issuer = custodian::FixtureCustodian {
        o08_evidence,
        config,
        config_path: config_path.to_path_buf(),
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
        controller,
        reference_grade: None,
    };
    issuer.respond_to_all(&mut operator.0, &stderr);
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        if let Some(status) = operator.0.try_wait().unwrap() {
            if !status.success() {
                if let Some(controller) = &issuer.controller {
                    panic!(
                        "{}",
                        frozen_settlement::failure_message(
                            &controller.bundle,
                            "synthetic answer execution failed",
                        )
                    );
                }
                panic!("{}", fs::read_to_string(&stderr).unwrap());
            }
            break;
        }
        assert!(
            Instant::now() < deadline,
            "synthetic answer execution deadline"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    (issuer, stdout, scenarios)
}
