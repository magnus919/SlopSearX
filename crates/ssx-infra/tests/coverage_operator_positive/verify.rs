//! Reconcile the peer wire trace with the operator's preserved receipts.

use super::{
    custodian::{FixtureCustodian, SCOPES},
    *,
};

fn verify_archive(root: &Path, record_root: &Path, row: &Value, recorded_pin: &Value) {
    let id = row["id"].as_str().unwrap();
    let slot = root.join(id);
    let receipt_raw = fs::read(slot.join("receipt.json")).unwrap();
    let response = fs::read(slot.join("response.bin")).unwrap();
    assert_eq!(recorded_pin.as_str().unwrap(), sha256(&receipt_raw), "{id}");
    let receipt: Value = serde_json::from_slice(&receipt_raw).unwrap();
    assert_eq!(receipt["operation_id"], id);
    assert_eq!(
        receipt["request_body_sha256"], row["request_sha256"],
        "{id}"
    );
    assert_eq!(
        receipt["response_body_sha256"], row["response_sha256"],
        "{id}"
    );
    assert_eq!(receipt["response_body_sha256"], sha256(&response), "{id}");
    assert_eq!(receipt["response_body_bytes"], response.len(), "{id}");
    assert_eq!(receipt["complete"], true, "{id}");
    let output = record_root.join(row["phase"].as_str().unwrap()).join(id);
    private_tree(&output);
    write_private(&output.join("receipt.json"), &receipt_raw);
    write_private(&output.join("response.bin"), &response);
}

fn evidence_file(out: &Path, name: &str, input: &Path) {
    write_private(&out.join(name), &fs::read(input).unwrap());
}

pub(super) fn complete(issuer: &FixtureCustodian, stdout: &Path, scenarios: &[Value]) {
    let root = &issuer.output;
    let evidence = PathBuf::from(std::env::var_os("SSX_O07_EVIDENCE").unwrap());
    assert!(evidence.is_absolute() && evidence.is_dir());
    let receipts = evidence.join("receipts");
    private_tree(&receipts);
    for name in ["selector-derivation.json", "selector-oracle-input.json"] {
        evidence_file(&evidence, name, &issuer.wire.join(name));
    }
    let stage = issuer.stage();
    let report_path = root.join("operator-execution.json");
    let report = json_at(&report_path);
    assert_eq!(fs::read(stdout).unwrap(), fs::read(&report_path).unwrap());
    assert_eq!(report["schema"], "coverage-native-operator-execution/1");
    assert_eq!(report["status"], "awaiting-independent-verification");
    assert_eq!(report["authority_created"], false);
    assert_eq!(report["quality_credit"], false);
    assert_eq!(report["terminal_gate"], "not-calculated");
    assert_eq!(report["stage_uuid"], stage);
    assert_eq!(report["source_revision"], issuer.config["source_revision"]);
    assert_eq!(report["executable_sha256"], issuer.executable_pin);
    let phases = report["phases"].as_array().unwrap();
    assert_eq!(phases.len(), 7);
    for (phase, name) in phases.iter().zip([
        "acquisition",
        "late-registration",
        "source-capture",
        "reference-closure",
        "selector",
        "paired-answer-material",
        "answer-execution",
    ]) {
        assert_eq!(phase["phase"], name);
        assert_eq!(phase["status"], "evidence-retained");
        assert_eq!(phase["file"], format!("phase-{name}.json"));
        assert_eq!(
            phase["sha256"],
            sha256(&fs::read(root.join(format!("phase-{name}.json"))).unwrap())
        );
    }
    for scope in SCOPES {
        let response_path = issuer.root.join(scope).join("response.json");
        let response = fs::read(&response_path).unwrap();
        let phase = json_at(&root.join(format!("phase-{scope}.json")));
        assert_eq!(phase["authority_response_sha256"], sha256(&response));
        let response: Value = serde_json::from_slice(&response).unwrap();
        let request = issuer
            .stage_root()
            .join("authority-requests")
            .join(format!("{scope}.request.json"));
        assert_eq!(
            response["request_sha256"],
            sha256(&fs::read(request).unwrap())
        );
    }

    let trace_path = issuer.wire.join("wire.jsonl");
    let trace = fs::read_to_string(&trace_path).unwrap();
    let trace_pin = sha256(trace.as_bytes());
    let trace = trace
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    let phase_rows = |phase: &str| {
        trace
            .iter()
            .filter(|row| row["phase"] == phase)
            .collect::<Vec<_>>()
    };
    let acquisition = phase_rows("acquisition");
    let capture = phase_rows("capture");
    let selector = phase_rows("selector");
    let answer = phase_rows("answer");
    let phase_order = trace
        .iter()
        .map(|row| match row["phase"].as_str().unwrap() {
            "acquisition" => 0,
            "capture" => 1,
            "selector" => 2,
            "answer" => 3,
            _ => panic!("unknown wire phase"),
        })
        .collect::<Vec<_>>();
    assert!(phase_order.windows(2).all(|window| window[0] <= window[1]));
    assert_eq!(acquisition.len(), scenarios.len());
    let acquire_evidence = json_at(&root.join("phase-acquisition.json"));
    assert_eq!(
        acquire_evidence["physical_search_requests"],
        acquisition.len()
    );
    let collection = issuer.stage_root().join("collection");
    let frozen_path = collection.join("frozen-pool-evidence.json");
    let frozen_raw = fs::read(&frozen_path).unwrap();
    let frozen: Value = serde_json::from_slice(&frozen_raw).unwrap();
    assert_eq!(frozen["schema"], "coverage-frozen-pool-evidence/1");
    assert_eq!(
        acquire_evidence["frozen_pool_evidence_sha256"],
        sha256(&frozen_raw)
    );
    let collector_path = collection.join("collector-receipt.json");
    let collector_raw = fs::read(&collector_path).unwrap();
    let collector: Value = serde_json::from_slice(&collector_raw).unwrap();
    assert_eq!(
        collector["schema"],
        "coverage-frozen-pool-collection-receipt/1"
    );
    assert_eq!(frozen["collector_receipt_sha256"], sha256(&collector_raw));
    assert_eq!(collector["stage_uuid"], stage);
    assert_eq!(
        collector["source_revision"],
        issuer.config["source_revision"]
    );
    assert_eq!(
        collector["admission_sha256"],
        acquire_evidence["admission_sha256"]
    );
    assert_eq!(collector["status"], "complete");
    assert_eq!(acquire_evidence["terminal_status"], collector["status"]);
    let expected = scenarios
        .iter()
        .map(|row| (row["scenario_id"].as_str().unwrap(), row))
        .collect::<BTreeMap<_, _>>();
    assert_eq!(expected.len(), acquisition.len());
    let mut seen = std::collections::BTreeSet::new();
    for row in &acquisition {
        let id = row["id"].as_str().unwrap();
        assert!(seen.insert(id));
        let scenario = expected[id];
        let observed = row["request_url"].as_str().unwrap();
        assert_eq!(row["request_sha256"], sha256(observed.as_bytes()));
        let observed = url::Url::parse(observed).unwrap();
        let expected = url::Url::parse(scenario["request"]["url"].as_str().unwrap()).unwrap();
        assert_eq!(observed.origin(), expected.origin());
        assert_eq!(observed.path(), expected.path());
        let query = |url: &url::Url| {
            let mut fields = url.query_pairs().into_owned().collect::<Vec<_>>();
            fields.sort_unstable();
            fields
        };
        assert_eq!(query(&observed), query(&expected));
        assert_eq!(row["response_sha256"], scenario["outcome"]["body_sha256"]);
    }
    // Each operation owns one concurrent fan-out. The stage preserves
    // operation order while engine responses within a fan-out can race.
    let initial = json_at(&issuer.artifacts["initial_registration"]);
    let sequence = initial["task_ids"].as_array().unwrap();
    let acquisition_order = acquisition
        .iter()
        .map(|row| {
            sequence
                .iter()
                .position(|id| {
                    row["id"]
                        .as_str()
                        .unwrap()
                        .starts_with(&format!("{}-", id.as_str().unwrap()))
                })
                .unwrap()
        })
        .collect::<Vec<_>>();
    assert!(
        acquisition_order
            .windows(2)
            .all(|window| window[0] <= window[1])
    );

    let ledger_path = collection.join("request-ledger-index.json");
    let ledger_raw = fs::read(&ledger_path).unwrap();
    assert_eq!(
        collector["request_ledger_index_sha256"],
        sha256(&ledger_raw)
    );
    let ledger: Value = serde_json::from_slice(&ledger_raw).unwrap();
    assert_eq!(ledger["stage_uuid"], stage);
    let entries = ledger["entries"].as_array().unwrap();
    assert_eq!(entries.len(), acquisition.len());
    let ledger_hashes = entries
        .iter()
        .map(|entry| entry["raw_response_sha256"].as_str().unwrap())
        .collect::<std::collections::BTreeSet<_>>();
    let traced_hashes = acquisition
        .iter()
        .map(|row| row["response_sha256"].as_str().unwrap())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(ledger_hashes.len(), acquisition.len());
    assert_eq!(ledger_hashes, traced_hashes);
    let acquisition_archive = receipts.join("acquisition");
    private_tree(&acquisition_archive);
    evidence_file(
        &acquisition_archive,
        "request-ledger-index.json",
        &ledger_path,
    );
    for (sequence, entry) in entries.iter().enumerate() {
        let n = sequence + 1;
        assert_eq!(entry["sequence"], n);
        assert_eq!(entry["raw_response_complete"], true);
        for (suffix, pin) in [
            ("start.json", "start_sha256"),
            ("final.json", "final_sha256"),
            ("response.bin", "raw_response_sha256"),
        ] {
            let name = format!("http-{n:04}-{suffix}");
            let source = fs::read(collection.join(&name)).unwrap();
            assert_eq!(entry[pin], sha256(&source));
            write_private(&acquisition_archive.join(name), &source);
        }
    }

    let capture_root = issuer.root_for("capture_receipts").join(stage);
    let capture_path = capture_root.join("inventory.json");
    let capture_inventory = json_at(&capture_path);
    let capture_evidence = json_at(&root.join("phase-source-capture.json"));
    assert_eq!(
        capture_evidence["capture"]["inventory_sha256"],
        sha256(&fs::read(&capture_path).unwrap())
    );
    assert_eq!(capture_inventory["health_status"], "healthy_runtime_match");
    assert_eq!(capture_inventory["status"], "complete");
    assert_eq!(capture_inventory["owned_http_calls"], capture.len());
    assert_eq!(capture[0]["id"], "health");
    verify_archive(
        &capture_root,
        &receipts,
        capture[0],
        &capture_inventory["health_receipt_sha256"],
    );
    let capture_scheduled = json_at(&issuer.wire.join("capture-wire.json"));
    let capture_scheduled = capture_scheduled.as_array().unwrap();
    assert_eq!(capture.len(), capture_scheduled.len() + 1);
    let rows = capture_inventory["sources"].as_array().unwrap();
    for (actual, scheduled) in capture[1..].iter().zip(capture_scheduled) {
        assert_eq!(actual["id"], scheduled["operation_id"]);
        assert_eq!(
            actual["request_sha256"],
            scheduled["request"]["body_sha256"]
        );
        let sequence = scheduled["sequence"].as_u64().unwrap() as usize;
        let row = &rows[sequence - 1];
        assert_eq!(row["status"], "captured");
        verify_archive(&capture_root, &receipts, actual, &row["receipt_sha256"]);
    }

    let selector_path = issuer
        .root_for("selector_results")
        .join(format!("{stage}.terminal-inventory.json"));
    let selector_terminal = json_at(&selector_path);
    let selector_evidence = json_at(&root.join("phase-selector.json"));
    assert_eq!(
        selector_evidence["selector_terminal_sha256"],
        sha256(&fs::read(&selector_path).unwrap())
    );
    assert_eq!(selector_evidence["selector_dispatches"], selector.len());
    assert_eq!(selector_terminal["status"], "all-registered-calls-complete");
    let selector_archives = issuer.root_for("selector_archive").join(stage);
    let selector_schedule = initial["operation_ids"].as_array().unwrap();
    let operations = selector_terminal["operations"].as_array().unwrap();
    assert_eq!(selector.len(), selector_schedule.len());
    assert_eq!(selector.len(), operations.len());
    for ((actual, planned), operation) in selector.iter().zip(selector_schedule).zip(operations) {
        assert_eq!(&actual["id"], planned);
        assert_eq!(&operation["operation_id"], planned);
        assert_eq!(operation["state"], "complete-success");
        let id = planned.as_str().unwrap();
        let receipt = json_at(
            &issuer
                .root_for("selector_results")
                .join(format!("{stage}.{id}.result.json")),
        );
        assert_eq!(receipt["request_body_sha256"], actual["request_sha256"]);
        verify_archive(
            &selector_archives,
            &receipts,
            actual,
            &receipt["archive_receipt_sha256"],
        );
    }
    assert_eq!(selector_terminal["input_tokens"], selector.len() * 12);
    assert_eq!(selector_terminal["output_tokens"], selector.len() * 3);

    let answer_path = issuer
        .root_for("answer_results")
        .join(format!("{stage}.answer-terminal-inventory.json"));
    let answer_terminal = json_at(&answer_path);
    let answer_evidence = json_at(&root.join("phase-answer-execution.json"));
    assert_eq!(
        answer_evidence["execution"]["result_sha256"],
        sha256(&fs::read(&answer_path).unwrap())
    );
    assert_eq!(
        answer_terminal["status"],
        "complete-structurally-valid-not-semantically-graded"
    );
    assert_eq!(answer_terminal["semantic_grade"], false);
    assert_eq!(answer_terminal["owned_http_calls"], 18);
    let answer_archives = issuer.root_for("answer_archive").join(stage);
    let answer_schedule = json_at(&issuer.wire.join("answer-wire.json"));
    let answer_schedule = answer_schedule.as_array().unwrap();
    let answer_receipts = answer_terminal["operations"].as_array().unwrap();
    assert_eq!(answer.len(), 18);
    assert_eq!(answer_schedule.len(), answer.len());
    assert_eq!(answer_receipts.len(), answer.len());
    for (index, ((actual, planned), receipt)) in answer
        .iter()
        .zip(answer_schedule)
        .zip(answer_receipts)
        .enumerate()
    {
        assert_eq!(actual["id"], planned["operation_id"]);
        assert_eq!(actual["id"], receipt["operation_id"]);
        assert_eq!(actual["request_sha256"], planned["request_body_sha256"]);
        let expected_status = if index < 2 {
            "readiness-complete"
        } else {
            "answer-structurally-valid"
        };
        assert_eq!(receipt["status"], expected_status);
        verify_archive(
            &answer_archives,
            &receipts,
            actual,
            &receipt["archive_receipt_sha256"],
        );
    }

    for (name, path) in [
        ("operator-execution.json", report_path),
        ("wire.jsonl", trace_path),
        ("frozen-pool-evidence.json", frozen_path),
        ("collector-receipt.json", collector_path),
        ("capture-terminal.json", capture_path),
        ("selector-terminal.json", selector_path),
        ("answer-terminal.json", answer_path),
    ] {
        evidence_file(&evidence, name, &path);
    }
    for phase in phases {
        let name = phase["file"].as_str().unwrap();
        evidence_file(&evidence, name, &root.join(name));
    }
    for name in SCOPES {
        let request = issuer
            .stage_root()
            .join("authority-requests")
            .join(format!("{name}.request.json"));
        evidence_file(
            &evidence,
            &format!("authority-{name}.request.json"),
            &request,
        );
        evidence_file(
            &evidence,
            &format!("authority-{name}.response.json"),
            &issuer.root.join(name).join("response.json"),
        );
    }
    let summary = json!({
        "schema":"coverage-native-operator-synthetic-linux-proof/1",
        "status":"passed","source_revision":report["source_revision"],"provenance":"loopback-fixtures",
        "operator_sha256":issuer.executable_pin,
        "test_sha256":sha256(&fs::read(std::env::current_exe().unwrap()).unwrap()),
        "operator_report_sha256":sha256(&fs::read(stdout).unwrap()),
        "wire_trace_sha256":trace_pin,
        "acquisition":acquisition.len(),"capture":capture.len(),"selector":selector.len(),"answer":answer.len(),
        "non_loopback_ipv4_denied":true,"non_loopback_ipv6_denied":true,
        "production_authority":false,"quality_credit":false,
    });
    write_private(&evidence.join("summary.json"), &canonical(&summary));
}

pub(super) fn composed(issuer: &FixtureCustodian, stdout: &Path, scenarios: &[Value], label: &str) {
    let evidence = PathBuf::from(std::env::var_os("SSX_O07_EVIDENCE").unwrap()).join(label);
    let receipts = evidence.join("receipts");
    private_tree(&receipts);
    for name in ["selector-derivation.json", "selector-oracle-input.json"] {
        evidence_file(&evidence, name, &issuer.wire.join(name));
    }
    let root = &issuer.output;
    let stage = issuer.stage();
    let saved = issuer.config["saved_origin"].is_object();
    let report_path = root.join("operator-execution.json");
    let report = json_at(&report_path);
    assert_eq!(fs::read(stdout).unwrap(), fs::read(&report_path).unwrap());
    assert_eq!(report["status"], "awaiting-independent-verification");
    assert_eq!(report["source_revision"], issuer.config["source_revision"]);
    assert_eq!(report["executable_sha256"], issuer.executable_pin);
    assert_eq!(report["authority_created"], false);
    assert_eq!(report["quality_credit"], false);
    assert_eq!(report["terminal_gate"], "not-calculated");
    let phases = report["phases"].as_array().unwrap();
    let names = [
        "acquisition",
        "late-registration",
        "source-capture",
        "reference-closure",
        "selector",
        "paired-answer-material",
        "answer-execution",
    ];
    assert_eq!(phases.len(), names.len());
    for (phase, name) in phases.iter().zip(names) {
        assert_eq!(phase["phase"], name);
        assert_eq!(phase["status"], "evidence-retained");
        let file = format!("phase-{name}.json");
        let path = root.join(&file);
        assert_eq!(phase["sha256"], sha256(&fs::read(&path).unwrap()));
        evidence_file(&evidence, &file, &path);
    }
    for scope in issuer.scopes() {
        let phase = if *scope == "saved-corpus-import" {
            "acquisition"
        } else {
            scope
        };
        let response = issuer.root.join(scope).join("response.json");
        let request = issuer
            .stage_root()
            .join("authority-requests")
            .join(format!("{scope}.request.json"));
        assert_eq!(
            json_at(&response)["request_sha256"],
            sha256(&fs::read(&request).unwrap())
        );
        assert_eq!(
            json_at(&root.join(format!("phase-{phase}.json")))["authority_response_sha256"],
            sha256(&fs::read(&response).unwrap())
        );
        evidence_file(
            &evidence,
            &format!("authority-{scope}.request.json"),
            &request,
        );
        evidence_file(
            &evidence,
            &format!("authority-{scope}.response.json"),
            &response,
        );
    }
    let trace_path = issuer.wire.join("wire.jsonl");
    let trace = fs::read_to_string(&trace_path).unwrap();
    let trace: Vec<Value> = trace
        .lines()
        .map(|row| serde_json::from_str(row).unwrap())
        .collect();
    let counts = ["acquisition", "capture", "selector", "answer"]
        .map(|phase| trace.iter().filter(|row| row["phase"] == phase).count());
    let trace_order = trace
        .iter()
        .map(|row| match row["phase"].as_str().unwrap() {
            "acquisition" => 0,
            "capture" => 1,
            "selector" => 2,
            "answer" => 3,
            _ => panic!("unknown phase"),
        })
        .collect::<Vec<_>>();
    assert!(trace_order.windows(2).all(|pair| pair[0] <= pair[1]));
    assert_eq!(counts[0], scenarios.len());
    let capture_root = issuer.root_for("capture_receipts").join(stage);
    let capture_path = capture_root.join("inventory.json");
    let capture = json_at(&capture_path);
    let phase = json_at(&root.join("phase-acquisition.json"));
    assert_eq!(phase["physical_search_requests"], counts[0]);
    let initial = json_at(&issuer.artifacts["initial_registration"]);
    let task_ids = initial["task_ids"].as_array().unwrap();
    let inputs = root.join("selector-stage-inputs.json");
    let projection = json_at(&inputs);
    let projected = projection["operations"].as_array().unwrap();
    assert_eq!(task_ids.len(), 13);
    assert_eq!(projected.len(), task_ids.len());
    for (row, id) in projected.iter().zip(task_ids) {
        assert_eq!(row["operation_id"], *id);
        assert_eq!(row["pool_status"], "complete");
    }
    if saved {
        assert_eq!(counts[1], 0);
        assert_eq!(capture["owned_http_calls"], 0);
        assert_eq!(phase["pool_input_mode"], "saved-corpus/1");
        assert!(
            !issuer
                .stage_root()
                .join("authority-requests/source-capture.request.json")
                .exists()
        );
        let import_path = root.join("saved-corpus-import/import-receipt.json");
        let import = json_at(&import_path);
        assert_eq!(import["current_search_calls"], 0);
        assert_eq!(import["current_capture_calls"], 0);
        assert_eq!(import["source_rows"], capture["source_count"]);
        assert_eq!(
            import["origin_pool_snapshot_index_sha256"],
            projection["snapshot_index_sha256"]
        );
        evidence_file(&evidence, "saved-import-receipt.json", &import_path);
        evidence_file(
            &evidence,
            "saved-import-reference.json",
            &root.join("saved-corpus-import/import-reference.json"),
        );
        for row in capture["sources"].as_array().unwrap() {
            if row["status"] == "captured" {
                let name = row["context_artifact"].as_str().unwrap();
                let path = capture_root.join(name);
                assert_eq!(
                    row["context_artifact_sha256"],
                    sha256(&fs::read(&path).unwrap())
                );
                evidence_file(&receipts, name, &path);
            }
        }
    } else {
        assert!(counts[0] > 0 && counts[1] > 1);
        assert_eq!(capture["owned_http_calls"], counts[1]);
        let terminal = root.join("live-acquisition-inputs/acquisition-execution.json");
        let terminal_raw = fs::read(&terminal).unwrap();
        let result: Value = serde_json::from_slice(&terminal_raw).unwrap();
        assert_eq!(projection["snapshot_index_sha256"], sha256(&terminal_raw));
        assert_eq!(result["physical_search_requests"], counts[0]);
        let entries = result["operations"].as_array().unwrap();
        assert_eq!(entries.len(), 13);
        let acquisition = issuer.stage_root().join("acquisition");
        let ledger = acquisition.join("request-ledger-index.json");
        assert_eq!(
            result["request_ledger_sha256"],
            sha256(&fs::read(&ledger).unwrap())
        );
        let archive = receipts.join("acquisition");
        private_tree(&archive);
        for (entry, operation) in entries.iter().zip(projected) {
            let name = entry["file"].as_str().unwrap();
            let path = acquisition.join(name);
            assert_eq!(entry["operation_id"], operation["operation_id"]);
            assert_eq!(entry["sha256"], sha256(&fs::read(&path).unwrap()));
            assert_eq!(entry["sha256"], operation["snapshot_sha256"]);
            evidence_file(&archive, name, &path);
        }
        let trace_pins = trace
            .iter()
            .filter(|row| row["phase"] == "acquisition")
            .map(|row| row["response_sha256"].as_str().unwrap())
            .collect::<std::collections::BTreeSet<_>>();
        let document = json_at(&ledger);
        let entries = document["entries"].as_array().unwrap();
        let ledger_pins = entries
            .iter()
            .filter_map(|row| row["raw_response_sha256"].as_str())
            .collect();
        assert_eq!(trace_pins, ledger_pins);
        assert_eq!(entries.len(), counts[0]);
        for entry in entries {
            for (file, pin) in [
                ("start_file", "start_sha256"),
                ("final_file", "final_sha256"),
                ("raw_response_file", "raw_response_sha256"),
            ] {
                let name = entry[file].as_str().unwrap();
                let path = acquisition.join(name);
                assert_eq!(entry[pin], sha256(&fs::read(&path).unwrap()));
                evidence_file(&archive, name, &path);
            }
        }
        evidence_file(&archive, "request-ledger-index.json", &ledger);
        evidence_file(&evidence, "acquisition-execution.json", &terminal);
        for row in trace.iter().filter(|row| row["phase"] == "capture") {
            let id = row["id"].as_str().unwrap();
            let pin = if id == "health" {
                &capture["health_receipt_sha256"]
            } else {
                let position = id
                    .strip_prefix("source-")
                    .unwrap()
                    .parse::<usize>()
                    .unwrap();
                &capture["sources"][position - 1]["receipt_sha256"]
            };
            verify_archive(&capture_root, &receipts, row, pin);
        }
    }
    let selector_results = issuer.root_for("selector_results");
    let selector_path = selector_results.join(format!("{stage}.terminal-inventory.json"));
    let selectors = json_at(&selector_path);
    assert_eq!(selectors["status"], "all-registered-calls-complete");
    let selector_rows = selectors["operations"].as_array().unwrap();
    let expected = initial["operation_ids"].as_array().unwrap();
    assert_eq!(counts[2], selector_rows.len());
    assert_eq!(counts[2], expected.len());
    for ((actual, row), expected) in trace
        .iter()
        .filter(|row| row["phase"] == "selector")
        .zip(selector_rows)
        .zip(expected)
    {
        assert_eq!(actual["id"], *expected);
        assert_eq!(row["operation_id"], *expected);
        assert_eq!(row["state"], "complete-success");
        let id = expected.as_str().unwrap();
        let result = json_at(&selector_results.join(format!("{stage}.{id}.result.json")));
        verify_archive(
            &issuer.root_for("selector_archive").join(stage),
            &receipts,
            actual,
            &result["archive_receipt_sha256"],
        );
    }
    let answer_path = issuer
        .root_for("answer_results")
        .join(format!("{stage}.answer-terminal-inventory.json"));
    let answers = json_at(&answer_path);
    assert_eq!(
        answers["status"],
        "complete-structurally-valid-not-semantically-graded"
    );
    assert_eq!(answers["semantic_grade"], false);
    let operations = answers["operations"].as_array().unwrap();
    assert_eq!(counts[3], 18);
    assert_eq!(counts[3], operations.len());
    for (actual, row) in trace
        .iter()
        .filter(|row| row["phase"] == "answer")
        .zip(operations)
    {
        assert_eq!(actual["id"], row["operation_id"]);
        verify_archive(
            &issuer.root_for("answer_archive").join(stage),
            &receipts,
            actual,
            &row["archive_receipt_sha256"],
        );
    }
    let reference = json_at(&root.join("answer-source-reference.json"));
    assert_eq!(
        reference["capture_inventory_sha256"],
        sha256(&fs::read(&capture_path).unwrap())
    );
    assert_eq!(
        reference["selector_terminal_inventory_sha256"],
        sha256(&fs::read(&selector_path).unwrap())
    );
    for (name, path) in [
        ("operator-execution.json", report_path),
        ("wire.jsonl", trace_path),
        ("capture-terminal.json", capture_path),
        ("selector-terminal.json", selector_path),
        ("answer-terminal.json", answer_path),
        ("selector-inputs.json", inputs),
    ] {
        evidence_file(&evidence, name, &path);
    }
    write_private(
        &evidence.join("summary.json"),
        &canonical(&json!({
            "status":"passed", "source_revision":report["source_revision"],
            "operator_sha256":issuer.executable_pin, "test_sha256": sha256(&fs::read(std::env::current_exe().unwrap()).unwrap()),
            "pool_input_mode":phase["pool_input_mode"], "operation_count":task_ids.len(),
            "acquisition":counts[0],"capture":counts[1],"selector":counts[2],"answer":counts[3],
            "non_loopback_ipv4_denied":true,"non_loopback_ipv6_denied":true,"production_authority":false,"quality_credit":false,
        })),
    );
}
