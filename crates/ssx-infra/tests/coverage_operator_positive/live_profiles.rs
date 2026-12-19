//! Exercise both registered nonfrozen profiles with a separate synthetic issuer.
use super::*;

#[derive(Clone, Copy, PartialEq)]
enum Case {
    Complete,
    WrongTarget,
    Denied,
    AlreadySpent,
    StaleClock,
    RateLimited,
    Unacknowledged,
}

pub(super) struct Fixture {
    pub(super) config_path: PathBuf,
    pub(super) config: Value,
    pub(super) manifest: Vec<u8>,
    pub(super) plan: Vec<u8>,
    pub(super) paths: BTreeMap<String, PathBuf>,
}

pub(super) fn from_fixture(
    scratch: &Scratch,
    profile: usize,
    checkout: &Path,
    navigation_skip: bool,
) -> Fixture {
    let (config_path, _, mut paths) = registered_frozen_v4_config(scratch, "development");
    let mut config = json_at(&config_path);
    let mut protocol = json_at(&paths["protocol"]);
    let experiments = checkout.join("docs/experiments/evidence/coverage-first-study");
    let legacy = json_at(&experiments.join(if profile == 1 {
        "registered-2026-10-11-startup-amended/protocol.json"
    } else {
        "registered-2026-10-12-acquisition-v2/protocol.json"
    }));
    let revision = config["source_revision"].clone();
    protocol["pool_input_mode"] = json!("live-acquisition/1");
    protocol
        .as_object_mut()
        .unwrap()
        .remove("pool_input_mode_by_stage");
    protocol["acquisition"] = legacy["acquisition"].clone();
    let protocol_pin = replace_json(&paths["protocol"], &protocol);

    // Use the live historical source path for a live-acquisition registration.
    let rerank = checkout.join("slopsearx/rerank.py");
    let rerank_pin = sha256(&fs::read(&rerank).unwrap());
    config["paths"]["production_rerank_source"] = json!(rerank);
    paths.insert("production_rerank_source".to_owned(), rerank);
    let mut closure = json_at(&paths["qualified_source_closure"]);
    closure["material_pins"]["production_rerank_source"] = json!(rerank_pin);
    let closure_pin = replace_json(&paths["qualified_source_closure"], &closure);
    let mut registration = json_at(&paths["initial_registration"]);
    registration["pins"]["protocol"] = json!(protocol_pin);
    registration["pins"]["qualified_source_closure"] = json!(closure_pin);
    registration["pins"]["production_rerank_source"] = json!(rerank_pin);
    if navigation_skip {
        registration["navigation_skip_reasons"][2] = json!("production-arity-lt-2");
        registration["operation_ids"]
            .as_array_mut()
            .unwrap()
            .retain(|operation| operation != "navigation-03-w0");
    }
    let registration_pin = replace_json(&paths["initial_registration"], &registration);
    config["initial_registration_sha256"] = json!(registration_pin);

    let cohorts = json_at(&paths["cohorts"]);
    let cohort = cohorts["stages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|stage| stage["stage"] == config["stage_kind"])
        .unwrap();
    let tasks = cohort["research_cases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|task| (&task["task_id"], task["pool_plan"]["engines"].clone()))
        .chain(
            cohort["navigation_targets"]
                .as_array()
                .unwrap()
                .iter()
                .map(|target| (&target["target_id"], json!(["github"]))),
        )
        .map(|(task, engines)| {
            let calls = ["arxiv", "github", "openalex", "wikipedia"]
                .into_iter()
                .map(|engine| {
                    let count = if engines
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|value| value == engine)
                    {
                        if engine == "wikipedia" { 2 } else { 1 }
                    } else {
                        0
                    };
                    (engine, count)
                })
                .collect::<BTreeMap<_, _>>();
            json!({"task_id":task,"engine_calls":calls})
        })
        .collect::<Vec<_>>();
    let plan = canonical(&json!({"schema":"coverage-study-acquisition-plan/1",
        "stage_uuid":config["stage_uuid"],"tasks":tasks}));
    let plan_pin = sha256(&plan);
    assert_eq!(registration["pins"]["acquisition_plan"], plan_pin);
    let cohort_pin = sha256(&fs::read(&paths["cohorts"]).unwrap());
    let preacquisition = canonical(&json!({
        "schema":"coverage-preacquisition-input-manifest/1","stage_uuid":config["stage_uuid"],
        "protocol_sha256":protocol_pin,"cohorts_sha256":cohort_pin,"task_ids":registration["task_ids"],
        "band_companion_sha256":registration["band_companion_sha256"],
        "initial_registration_sha256":registration_pin,
    }));
    let mut manifest = json!({
        "schema":format!("coverage-live-acquisition-manifest/{profile}"),
        "stage":config["stage_kind"],"stage_uuid":config["stage_uuid"],
        "source_revision":revision,"source_closure_sha256":closure_pin,
        "protocol_sha256":protocol_pin,"cohorts_sha256":cohort_pin,
        "input_manifest_sha256":sha256(&preacquisition),"acquisition_plan_sha256":plan_pin,
        "research_cases":cohort["research_cases"],"navigation_targets":cohort["navigation_targets"],
    });
    if profile == 2 {
        manifest["execution_profile"] = json!("coverage-acquisition-profile/2");
    }
    let mut bytes = canonical(&manifest);
    bytes.push(b'\n');
    Fixture {
        config_path,
        config,
        manifest: bytes,
        plan,
        paths,
    }
}

fn replace_json(path: &Path, value: &Value) -> String {
    let raw = canonical(value);
    fs::write(path, &raw).unwrap();
    sha256(&raw)
}

fn wait_for(child: &mut Child, limit: Duration, stderr: &Path) -> std::process::ExitStatus {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        assert!(
            Instant::now() < deadline,
            "{}",
            fs::read_to_string(stderr).unwrap()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn publish_approval(
    authority: &Path,
    request: &[u8],
    bindings: &Value,
    manifest: &Value,
    case: Case,
) {
    // Build the authorized request from separate fixture inputs.
    let mut expected = json!({
        "stage_uuid":manifest["stage_uuid"],"source_revision":manifest["source_revision"],
        "source_closure_sha256":manifest["source_closure_sha256"],"protocol_sha256":manifest["protocol_sha256"],
        "cohorts_sha256":manifest["cohorts_sha256"],"input_manifest_sha256":manifest["input_manifest_sha256"],
        "acquisition_plan_sha256":manifest["acquisition_plan_sha256"],
        "stage_manifest_sha256":bindings["stage_manifest_sha256"],
    });
    if let Some(profile) = manifest.get("execution_profile") {
        expected["execution_profile"] = profile.clone();
    }
    assert_eq!(bindings, &expected);
    if matches!(case, Case::Denied) {
        expected["input_manifest_sha256"] = json!("a".repeat(64));
    }
    let scope = authority.join("acquisition");
    private_tree(&scope);
    let permit_pin = write_private(
        &scope.join("permit.json"),
        &canonical(&json!({
            "schema":"coverage-operator-authority-receipt/1","scope":"source-acquisition",
            "decision":"allow","bindings":expected,
        })),
    );
    let mut response = canonical(&json!({
        "schema":"coverage-native-operator-response/1","scope":"acquisition",
        "stage_uuid":manifest["stage_uuid"],"request_sha256":sha256(request),
        "artifacts":{"permit.json":permit_pin},
    }));
    response.push(b'\n');
    let pin = write_private(&scope.join("response.json"), &response);
    let pending = scope.join("response.pending");
    write_private(&pending, format!("{pin}\n").as_bytes());
    fs::rename(pending, scope.join("response.sha256")).unwrap();
}

fn mutate_scenarios(operations: &[Value], case: Case) -> Vec<Value> {
    let mut scenarios = Vec::new();
    for (index, operation) in operations.iter().enumerate() {
        let mut rows = synthetic_acquisition_scenarios(operation, index + 1);
        if matches!(case, Case::WrongTarget) && index == 8 {
            assert_eq!(rows.len(), 1);
            let patch = canonical(&json!({
                "total_count":2,"items":[
                    {"full_name":"fixture/wrong-target","html_url":"https://github.com/fixture/wrong-target",
                     "stargazers_count":100,"description":"Synthetic wrong navigation target"},
                    {"full_name":"fixture/second-wrong-target","html_url":"https://github.com/fixture/second-wrong-target",
                     "stargazers_count":90,"description":"Synthetic additional source"},
                ],
            }));
            rows[0]["outcome"]["body_base64"] = json!(base64::Engine::encode(&STANDARD, &patch));
            rows[0]["outcome"]["body_sha256"] = json!(sha256(&patch));
        }
        if matches!(case, Case::RateLimited | Case::Unacknowledged) && index == 0 {
            let github = rows
                .iter_mut()
                .find(|row| {
                    row["request"]["url"]
                        .as_str()
                        .unwrap()
                        .contains("api.github.com")
                })
                .unwrap();
            if case == Case::Unacknowledged {
                github["outcome"]["disconnect_after_receive"] = json!(true);
            } else {
                github["outcome"]["status_code"] = json!(429);
            }
        }
        scenarios.extend(rows);
    }
    scenarios
}

fn one_case(profile: usize, case: Case, label: &str) {
    run_case(profile, case, label, false);
}

fn run_case(profile: usize, case: Case, label: &str, signed_authority: bool) {
    assert_private_network();
    assert!(!signed_authority || profile == 1);
    let scratch = Scratch::new();
    fs::set_permissions(&scratch.0, fs::Permissions::from_mode(0o700)).unwrap();
    let checkout = repository_root().canonicalize().unwrap();
    let Fixture {
        config_path,
        config,
        manifest,
        plan,
        ..
    } = from_fixture(&scratch, profile, &checkout, false);
    let config_pin = replace_json(&config_path, &config);
    let manifest_path = scratch.0.join("manifest.json");
    let manifest_pin = write_private(&manifest_path, &manifest);
    let plan_path = scratch.0.join("plan.json");
    let plan_pin = write_private(&plan_path, &plan);
    let manifest: Value = serde_json::from_slice(&manifest).unwrap();
    let schedule = accepted_process(
        Command::new(BINARY)
            .args(["prepare-acquisition"])
            .arg(manifest_path)
            .arg(&manifest_pin)
            .arg(plan_path),
        "compile independently constructed nonfrozen fixture",
    );
    assert_eq!(
        schedule["request_timeout_seconds"],
        if profile == 1 { 10 } else { 30 }
    );
    assert_eq!(
        schedule["logical_query_timeout_seconds"],
        if profile == 1 { 10 } else { 30 }
    );
    assert_eq!(schedule["continue_after_ordinary_failure"], profile == 2);
    let operations = schedule["operations"].as_array().unwrap();
    assert_eq!(operations.len(), 13);
    let scenarios = mutate_scenarios(operations, case);

    let wire = scratch.0.join("wire");
    private_tree(&wire);
    certificates(&wire);
    write_private(
        &wire.join("acquisition-wire.json"),
        &canonical(&json!(scenarios)),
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
    assert!(
        serde_json::from_str::<Value>(&startup).unwrap()["answer_port"]
            .as_u64()
            .unwrap()
            > 0
    );
    for path in config["directories"].as_object().unwrap().values() {
        private_tree(Path::new(path.as_str().unwrap()));
    }
    let id = config["stage_uuid"].as_str().unwrap();
    let lease_root = Path::new(config["directories"]["lease_root"].as_str().unwrap());
    let lease_name = format!(
        "{}.lease.json",
        sha256(&canonical(&json!(["acquisition", id, null])))
    );
    if matches!(case, Case::AlreadySpent) {
        write_private(
            &lease_root.join(&lease_name),
            &canonical(&json!({
                "schema":"coverage-local-one-shot-lease/1","scope":"acquisition","stage_uuid":id,
                "status":"consumed","operation_id":null,"request_sha256":null,"permit_sha256":"b".repeat(64),
            })),
        );
    }
    let stage_root = Path::new(config["directories"]["stage_inventory"].as_str().unwrap()).join(id);
    let accounted = signed_authority.then(|| {
        acquisition_evidence::Fixture::issue(acquisition_evidence::Inputs {
            scratch: &scratch.0,
            config_path: &config_path,
            config: &config,
            checkout: &checkout,
            manifest: &manifest,
            manifest_pin: &manifest_pin,
            plan_pin: &plan_pin,
            operations,
            scenarios: &scenarios,
            ca: wire.join("ca.pem"),
        })
    });
    let executable_pin = sha256(&fs::read(BINARY).unwrap());
    let stderr = scratch.0.join("stderr");
    let (mut operator, output) = if let Some(fixture) = &accounted {
        let child = fixture
            .command()
            .stdout(Stdio::null())
            .stderr(fs::File::create(&stderr).unwrap())
            .spawn()
            .unwrap();
        (Process(child), fixture.output())
    } else {
        let custodian = scratch.0.join("custodian");
        private_tree(&custodian);
        let clock = if matches!(case, Case::StaleClock) {
            let mut clock: Value = serde_json::from_slice(&stage_clock()).unwrap();
            clock["clock_origin_sha256"] = json!("0".repeat(64));
            canonical(&clock)
        } else {
            stage_clock()
        };
        let clock_pin = write_private(&custodian.join("clock.json"), &clock);
        let mut control = canonical(&json!({
            "schema":"coverage-native-operator-control/1","stage_uuid":id,
            "source_revision":config["source_revision"],"config_sha256":config_pin,
            "executable_sha256":executable_pin,"clock_sha256":clock_pin,
        }));
        control.push(b'\n');
        let control_pin = write_private(&custodian.join("operator.json"), &control);
        let output = scratch.0.join("output");
        let mut operator = Process(
            Command::new(BINARY)
                .env_clear()
                .env("PATH", "/no-python-no-user-tools")
                .env("SSL_CERT_FILE", wire.join("ca.pem"))
                .args(["run-registered-live-acquisition", "--config"])
                .arg(&config_path)
                .args(["--config-sha256", &config_pin, "--checkout"])
                .arg(&checkout)
                .arg("--authority-directory")
                .arg(&custodian)
                .args(["--authority-sha256", &control_pin, "--output-directory"])
                .arg(&output)
                .stdout(Stdio::null())
                .stderr(fs::File::create(&stderr).unwrap())
                .spawn()
                .unwrap(),
        );
        if !matches!(case, Case::StaleClock) {
            let request_path = stage_root.join("authority-requests/acquisition.request.json");
            let deadline = Instant::now() + Duration::from_secs(60);
            let request = loop {
                if let Ok(raw) = fs::read(&request_path) {
                    break raw;
                }
                assert!(
                    operator.0.try_wait().unwrap().is_none() && Instant::now() < deadline,
                    "no authority request: {}",
                    fs::read_to_string(&stderr).unwrap()
                );
                std::thread::sleep(Duration::from_millis(20));
            };
            let document: Value = serde_json::from_slice(&request).unwrap();
            assert_eq!(document["scope"], "acquisition");
            assert_eq!(document["stage_uuid"], id);
            assert_eq!(document["source_revision"], config["source_revision"]);
            assert_eq!(document["clock_sha256"], clock_pin);
            assert_eq!(document["config_sha256"], config_pin);
            assert_eq!(document["executable_sha256"], executable_pin);
            assert_eq!(
                document["bindings"]["pool_input_mode"],
                "live-acquisition/1"
            );
            let pins = &document["bindings"]["permit_bindings"];
            assert_eq!(pins["stage_manifest_sha256"], manifest_pin);
            assert_eq!(pins["acquisition_plan_sha256"], plan_pin);
            publish_approval(&custodian, &request, pins, &manifest, case);
        }
        (operator, output)
    };
    let status = wait_for(&mut operator.0, Duration::from_secs(255), &stderr);
    assert_eq!(
        status.success(),
        signed_authority || matches!(case, Case::Complete),
        "{}",
        fs::read_to_string(&stderr).unwrap()
    );
    let evidence = PathBuf::from(std::env::var_os("SSX_O07_EVIDENCE").unwrap())
        .join(format!("live-profile-{profile}-{label}"));
    private_tree(&evidence);
    let collection = stage_root.join("acquisition");
    let denial = match case {
        Case::Denied => Some("permit does not bind"),
        Case::AlreadySpent => Some("lease already consumed"),
        Case::StaleClock => Some("clock origin mismatch"),
        _ => None,
    };
    if let Some(expected) = denial {
        let message = fs::read_to_string(&stderr).unwrap();
        assert!(message.contains(expected), "{message}");
        assert!(!wire.join("wire.jsonl").exists());
        assert!(!collection.join("admission.json").exists());
        assert!(!output.join("pipeline-inputs.json").exists());
        assert_eq!(
            fs::read_dir(lease_root).unwrap().count(),
            usize::from(case == Case::AlreadySpent)
        );
        write_private(
            &evidence.join("denial.json"),
            &canonical(&json!({
                "case":label,"profile":profile,"reason":expected,"dispatches":0,
                "admission_created":false,"pipeline_created":false,
            })),
        );
        return;
    }
    let calls = fs::read_to_string(wire.join("wire.jsonl")).unwrap();
    let call_count = calls.lines().count();
    let terminal = json_at(&output.join("acquisition-execution.json"));
    assert_eq!(terminal["stage_manifest_sha256"], manifest_pin);
    assert_eq!(
        terminal["execution_profile"],
        format!("coverage-acquisition-profile/{profile}")
    );
    assert_eq!(terminal["physical_search_requests"], call_count);
    assert_eq!(terminal["transport_attempts"], call_count);
    assert_eq!(terminal["authority_created"], false);
    assert_eq!(terminal["terminal_gate"], "not-calculated");
    assert_eq!(
        terminal["admission_sha256"],
        sha256(&fs::read(collection.join("admission.json")).unwrap())
    );
    let ledger = fs::read(collection.join("request-ledger-index.json")).unwrap();
    assert_eq!(terminal["request_ledger_sha256"], sha256(&ledger));
    let ledger: Value = serde_json::from_slice(&ledger).unwrap();
    let rows = ledger["entries"].as_array().unwrap();
    assert_eq!(rows.len(), call_count);
    let terminal_operations = terminal["operations"].as_array().unwrap();
    assert_eq!(terminal_operations.len(), 13);
    let invoked = terminal_operations
        .iter()
        .filter(|row| row["invocation"]["start_offset_us"].is_number())
        .count();
    assert_eq!(
        invoked,
        match case {
            Case::WrongTarget if profile == 1 => 9,
            Case::RateLimited | Case::Unacknowledged => 1,
            _ => 13,
        }
    );
    for (row, operation) in terminal_operations.iter().zip(operations) {
        assert_eq!(row["operation_id"], operation["operation_id"]);
        let name = row["file"].as_str().unwrap();
        let raw = fs::read(collection.join(name)).unwrap();
        assert_eq!(row["sha256"], sha256(&raw));
        assert_eq!(row["bytes"], raw.len());
        write_private(&evidence.join(name), &raw);
    }
    assert_eq!(
        json_at(&lease_root.join(&lease_name))["scope"],
        "acquisition"
    );
    if matches!(case, Case::Complete) {
        assert_eq!(terminal["status"], "awaiting-independent-verification");
        assert!(
            terminal_operations
                .iter()
                .all(|row| row["status"] == "complete")
        );
        assert_eq!(call_count, scenarios.len());
        let pipeline = fs::read(output.join("pipeline-inputs.json")).unwrap();
        let capture = fs::read(output.join("source-capture-manifest.json")).unwrap();
        assert_eq!(terminal["pipeline_inputs_sha256"], sha256(&pipeline));
        assert_eq!(terminal["capture_manifest_sha256"], sha256(&capture));
        let value: Value = serde_json::from_slice(&pipeline).unwrap();
        assert_eq!(value["tasks"].as_array().unwrap().len(), 8);
        let task_raw = fs::read(output.join("task-input-manifest.json")).unwrap();
        assert_eq!(terminal["task_input_manifest_sha256"], sha256(&task_raw));
        let task_doc: Value = serde_json::from_slice(&task_raw).unwrap();
        assert_eq!(task_doc["research_tasks"].as_array().unwrap().len(), 8);
        assert_eq!(task_doc["navigation_tasks"].as_array().unwrap().len(), 5);
        for (task, operation) in task_doc["navigation_tasks"]
            .as_array()
            .unwrap()
            .iter()
            .zip(&operations[8..])
        {
            assert_eq!(task["task_id"], operation["operation_id"]);
            assert_eq!(task["target_candidate_id"], "n0");
        }
        write_private(&evidence.join("task-input-manifest.json"), &task_raw);
        for (task, operation) in value["tasks"].as_array().unwrap().iter().zip(operations) {
            assert_eq!(task["task_id"], operation["operation_id"]);
            assert_eq!(task["query"], operation["query"]);
        }
        write_private(&evidence.join("pipeline-inputs.json"), &pipeline);
        write_private(&evidence.join("source-capture-manifest.json"), &capture);
    } else {
        assert_eq!(terminal["status"], "inconclusive");
        assert!(terminal["pipeline_inputs_sha256"].is_null());
        assert!(!output.join("pipeline-inputs.json").exists());
        assert!(!output.join("source-capture-manifest.json").exists());
        assert!(!output.join("task-input-manifest.json").exists());
        assert_eq!(
            terminal_operations[if matches!(case, Case::RateLimited | Case::Unacknowledged) {
                0
            } else {
                8
            }]["status"],
            "inconclusive"
        );
    }
    for name in [
        "admission.json",
        "request-ledger-index.json",
        "acquisition-execution.json",
    ] {
        write_private(
            &evidence.join(name),
            &fs::read(collection.join(name)).unwrap(),
        );
    }
    write_private(&evidence.join("wire.jsonl"), calls.as_bytes());
    if let Some(fixture) = accounted {
        let expected = match case {
            Case::Complete => "accepted",
            Case::RateLimited => "failure",
            Case::Unacknowledged => "outcome_unknown",
            _ => panic!("unexpected signed acquisition fixture case"),
        };
        fixture.check(
            &evidence,
            &stage_root,
            &wire.join("wire.jsonl"),
            &lease_root.join(&lease_name),
            expected,
        );
    }
    write_private(
        &evidence.join("proof.json"),
        &canonical(&json!({
            "case":label,"profile":profile,"status":terminal["status"],"invoked":invoked,"requests":call_count,
            "non_loopback_ipv4_denied":true,"non_loopback_ipv6_denied":true,"production_authority":false,
            "operator_sha256":executable_pin,"source_revision":config["source_revision"],
        })),
    );
}

#[test]
#[ignore = "requires the hosted disposable Linux network with verified no egress"]
fn profile_one_acquires_complete_inputs_and_stops_on_an_ordinary_failure() {
    run_case(1, Case::Complete, "complete", true);
    one_case(1, Case::WrongTarget, "ordinary-failure");
}

#[test]
#[ignore = "requires the hosted disposable Linux network with verified no egress"]
fn profile_two_acquires_complete_inputs_and_continues_only_after_ordinary_failure() {
    one_case(2, Case::Complete, "complete");
    one_case(2, Case::WrongTarget, "ordinary-failure");
    one_case(2, Case::RateLimited, "terminal-failure");
}

#[test]
#[ignore = "requires the hosted disposable Linux network with verified no egress"]
fn nonfrozen_acquisition_refuses_wrong_permit_reused_lease_and_stale_clock_without_dispatch() {
    one_case(1, Case::Denied, "permit-refusal");
    one_case(2, Case::AlreadySpent, "lease-refusal");
    one_case(2, Case::StaleClock, "clock-refusal");
}

#[test]
#[ignore = "requires the hosted disposable Linux network with verified no egress"]
fn accounted_profile_one_distinguishes_known_failure_and_unresolved_dispatch() {
    run_case(1, Case::RateLimited, "o08-known-failure", true);
    run_case(1, Case::Unacknowledged, "o08-unresolved", true);
}
