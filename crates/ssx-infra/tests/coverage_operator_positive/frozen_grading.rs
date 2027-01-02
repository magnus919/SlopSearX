//! Grade the same synthetic frozen stage whose signed controller consumes the reference receipt.
use super::{native_evaluation::pin, *};
use std::{os::unix::fs::MetadataExt, process::Stdio};

#[path = "frozen_grading_progress.rs"]
mod progress;

const EVIDENCE_BINARY: &str = env!("CARGO_BIN_EXE_ssx-coverage-evidence");

fn put(path: &Path, doc: &Value) -> Value {
    write_private(path, &canonical(doc));
    pin(path)
}

fn invoke(verb: &str, manifest: &Value, output: &Path) -> Value {
    accepted_process(
        Command::new(EVIDENCE_BINARY)
            .env_clear()
            .arg(verb)
            .args(["--manifest", manifest["path"].as_str().unwrap()])
            .args(["--manifest-sha256", manifest["sha256"].as_str().unwrap()])
            .arg("--bundle")
            .arg(output),
        verb,
    )
}

fn items<'a>(value: &'a Value, name: &str) -> &'a [Value] {
    value[name].as_array().unwrap()
}

fn reference_output(packet: &Value) -> Value {
    let input = &packet["model_input"];
    if packet["role"] == "card" {
        return json!({"records":items(input,"cards").iter().map(|card| {
            json!({"card_sha256":card["card_sha256"],"lead":0,"visible":0,"facets":[],
                "uncertain":[],"rationale":"Synthetic fixture card","anchors":[{
                    "field":"url","quote":card["url"].as_str().unwrap().chars().take(256).collect::<String>()
                }],"facet_anchors":{}})
        }).collect::<Vec<_>>()});
    }
    json!({"assessor_id":packet["assessor_id"],"task_id":packet["task_id"],"chunk_id":input["chunk_id"],
        "source_assessments":items(input,"sources").iter().map(|source| {
            let facets = items(input,"facets").iter().map(|facet| json!({
                "facet_id":facet["id"],"disposition":"evidence_available","scope_match":"match",
                "entailment":"does_not_entail","applicability":"applicable","not_assessable_reason":"",
                "evidence_ids":source["evidence_ids"],"reason":"Synthetic fixture evidence","limitations":[],
            })).collect::<Vec<_>>();
            json!({"source_id":source["source_id"],"facets":facets})
        }).collect::<Vec<_>>()})
}

fn answer_output(packet: &Value) -> Value {
    let facets = items(packet,"answer").iter().map(|facet| {
        let evidence = items(packet,"pool_source_inventory").iter().map(|source| {
            json!({"source_id":source["source_id"],"disposition":"available_not_delivered",
                "not_assessable_reason":"","reason":"Synthetic fixture evidence","evidence_ids":[]})
        }).collect::<Vec<_>>();
        json!({"facet_id":facet["facet_id"],"status":"unsupported","not_assessable_reason":"",
            "conclusion":facet["conclusion"],"claims":facet["claims"],"unsupported_claim_indices":[],
            "unsupported_material_claims":[],"missed_qualifications":[],"evidence_found_but_unused":[],
            "evidence_dispositions":evidence,"scope_match":"match","entailment":"does_not_entail",
            "applicability":"applicable","reason":"Synthetic fixture grade"})
    }).collect::<Vec<_>>();
    json!({"schema":"research-usefulness-assessment/1","packet_id":packet["packet_id"],
        "assessor_id":packet["assessor_id"],"packet_kind":"answer","tasks":[{
            "task_id":packet["task_id"],"arms":[{"arm_id":packet["blind_arm_id"],
            "facet_assessments":facets,"limitations":[]}]}]})
}

fn tool_policy() -> Value {
    json!({"schema":"coverage-native-tool-policy/1","disabled_features":[
        "apps","browser_use","browser_use_external","browser_use_full_cdp_access","code_mode",
        "code_mode_host","computer_use","goals","hooks","image_generation","in_app_browser","memories",
        "multi_agent","plugins","remote_plugin","shell_snapshot","shell_tool","skill_mcp_dependency_install",
        "skill_search","tool_call_mcp_elicitation","tool_suggest","unified_exec","workspace_dependencies"
    ],"disabled_mcp_server_ids":[],"dynamic_tools":[],
        "config_tool_controls":{"web_search":"disabled","tools.view_image":false}})
}

struct GradeBatch {
    phase: &'static str,
    area: PathBuf,
    calls: Vec<Value>,
    output: PathBuf,
    grant: Value,
}

pub(super) struct ReferenceGrade {
    batch: GradeBatch,
    receipt: Value,
}

fn closed(properties: Value) -> Value {
    let required = properties.as_object().unwrap().keys().collect::<Vec<_>>();
    json!({"type":"object","properties":properties,"required":required,"additionalProperties":false})
}

fn write_projection_controls(root: &Path) {
    let map = json!({"type":"object","propertyNames":{"enum":["z","a"]},
        "additionalProperties":{"items":{"const":"x"},"type":"array","uniqueItems":true}});
    let mut reachable = closed(json!({"map":map,"reference":{"$ref":"#/$defs/in~1use"}}));
    reachable["$defs"] = json!({"in/use":{"enum":["c","d"]},
        "unused":{"type":"object","patternProperties":{"^.*$":{"type":"string"}}}});
    put(
        &root.join("bounded-and-pruned.json"),
        &json!({"output_schema":reachable}),
    );

    let string = || closed(json!({"a":{"type":"string"}}));
    let mut optional = string();
    optional["required"] = json!([]);
    let mut open = string();
    open["additionalProperties"] = json!(true);
    let mut nested = string();
    for _ in 0..10 {
        nested = closed(json!({"nested":nested}));
    }
    let mut oversized_map = map;
    oversized_map["propertyNames"] = json!({"enum":["a","b","c","d","e","f","g"]});
    let negatives = root.join("refused");
    private_tree(&negatives);
    for (name, schema) in [
        ("optional", optional),
        ("open", open),
        (
            "external",
            closed(json!({"a":{"$ref":"https://example.invalid/schema"}})),
        ),
        (
            "missing-ref",
            closed(json!({"a":{"$ref":"#/$defs/missing"}})),
        ),
        (
            "oversized-enum",
            closed(json!({"a":{"enum":(0..1001).collect::<Vec<_>>()}})),
        ),
        ("oversized-map", closed(json!({"a":oversized_map}))),
        ("nested", nested),
        (
            "invalid-keyword-type",
            closed(json!({"a":{"type":"string","maxLength":"100"}})),
        ),
    ] {
        put(
            &negatives.join(format!("{name}.json")),
            &json!({"output_schema":schema}),
        );
    }
}

fn start_grade(
    issuer: &custodian::FixtureCustodian,
    area: &Path,
    phase: &'static str,
    subject: &Path,
    reference: Value,
    mut progress: Option<&mut progress::ProgressJournal>,
) -> GradeBatch {
    mark_progress(&mut progress, "answer_grader_handoff_start");
    let prepared = area.join("packets");
    let manifest_doc = if phase == "references" {
        prepared.join("preassessment-manifest.json")
    } else {
        prepared.join("answer-assessment-manifest.json")
    };
    let binding = area
        .parent()
        .unwrap()
        .join("references/packets/private-binding.json");
    let packets = items(&json_at(&manifest_doc), "packets")
        .iter()
        .map(|row| {
            pin(&prepared
                .join("packets")
                .join(format!("{}.json", row["packet_id"].as_str().unwrap())))
        })
        .collect::<Vec<_>>();
    // Retain actual synthetic packets for the independent projection oracle.
    let projection_root = proof_root().join("projection-input");
    private_tree(&projection_root);
    if phase == "references" {
        write_projection_controls(&projection_root);
    }
    for packet in &packets {
        let raw = fs::read(packet["path"].as_str().unwrap()).unwrap();
        let document: Value = serde_json::from_slice(&raw).unwrap();
        if phase == "references" && document["model_input"]["model_call_required"] != true {
            continue;
        }
        let label = if phase == "answers" {
            "answer"
        } else {
            document["role"].as_str().unwrap()
        };
        let output = projection_root.join(format!("{label}.json"));
        if !output.exists() {
            write_private(&output, &raw);
        }
    }
    let checkpoint = area.join("checkpoint");
    invoke(
        "prepare-grader-handoff",
        &put(
            &area.join("prepare.json"),
            &json!({
                "schema":"slopsearx-o08-prepared-grader-input/1","prepare_manifest":pin(&manifest_doc),
                "private_binding":pin(&binding),"packets":packets,
            }),
        ),
        &checkpoint,
    );
    let queue = checkpoint.join("grader-queue.json");
    let call_root = area.join("peer-inputs");
    private_tree(&call_root);
    let calls = items(&json_at(&queue), "calls")
        .iter()
        .map(|row| {
            let id = row["packet_id"].as_str().unwrap();
            let packet = json_at(&checkpoint.join("packets").join(format!("{id}.json")));
            let response = if phase == "references" {
                reference_output(&packet)
            } else {
                answer_output(&packet)
            };
            json!({"packet_id":id,"response":put(&call_root.join(format!("{id}.json")), &response)})
        })
        .collect::<Vec<_>>();
    assert!(calls.len() > 1);
    let wire = issuer.wire.join("wire.jsonl");
    let initial_wire = fs::read(&wire).unwrap();
    let controller = issuer.controller.as_ref().unwrap();
    let payload = json!({
        "schema":"slopsearx-o08-frozen-grader-grant/1","phase":phase,
        "subject_sha256":pin(subject)["sha256"],"queue":pin(&queue),
        "grader_executable_sha256":sha256(&fs::read(EVIDENCE_BINARY).unwrap()),
        "tool_policy":tool_policy(),"catalog_response_sha256":sha256(b"synthetic grader fixture catalog"),
        "calls":calls,"reference":reference,
    });
    let grant = controller.authorize_grader(area, "grant.json", payload.clone());
    mark_progress(&mut progress, "answer_grader_handoff_complete");
    if phase == "answers" {
        mark_progress(&mut progress, "answer_negative_controls_start");
        let mut different_reference = payload.clone();
        different_reference["reference"]["receipt"]["sha256"] = json!("0".repeat(64));
        let wrong = controller.authorize_grader(area, "wrong-reference.json", different_reference);
        let destination = area.join("wrong-reference-attempt");
        let rejected = controller
            .grader_command(&destination, &wrong, None)
            .output()
            .unwrap();
        assert!(
            !rejected.status.success() && !destination.exists(),
            "{rejected:?}"
        );
        assert!(String::from_utf8_lossy(&rejected.stderr).contains("sealed reference grade"));
        for field in ["answer_sha256", "answer_input_sha256", "projection"] {
            reject_rebound_answer(controller, area, field, &binding, &payload);
        }
        mark_progress(&mut progress, "answer_negative_controls_complete");
    }
    let first = area.join("first-attempt");
    let second = area.join("second-attempt");
    let spawn = |path: &Path| {
        controller
            .grader_command(path, &grant, None)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    mark_progress(&mut progress, "answer_grader_children_start");
    let one = spawn(&first);
    let two = spawn(&second);
    let first_intent = format!("intents/{}.json", calls[0]["packet_id"].as_str().unwrap());
    let timeout = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let output = loop {
        if let Some(output) = [&first, &second]
            .into_iter()
            .find(|path| path.join(&first_intent).is_file())
        {
            break output;
        }
        assert!(
            std::time::Instant::now() < timeout,
            "grader never published its first intent"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    mark_progress(&mut progress, "answer_first_intent_observed");
    let result_path = output.join("batch-results.json");
    write_private(&result_path, b"{}");
    mark_progress(&mut progress, "answer_grader_child_wait_start");
    let one = one.wait_with_output().unwrap();
    let two = two.wait_with_output().unwrap();
    mark_progress(&mut progress, "answer_grader_children_wait_complete");
    assert!(
        !one.status.success() && !two.status.success(),
        "{one:?}; {two:?}"
    );
    let errors: Vec<_> = [&one, &two]
        .into_iter()
        .map(|run| String::from_utf8_lossy(&run.stderr))
        .collect();
    assert!(
        errors
            .iter()
            .any(|error| error.contains("already consumed")),
        "{errors:?}"
    );
    assert!(
        errors
            .iter()
            .any(|error| error.contains("conflicting retained evidence publication")),
        "{errors:?}"
    );
    assert_eq!(fs::read(wire).unwrap(), initial_wire);
    GradeBatch {
        phase,
        area: area.to_path_buf(),
        calls,
        output: output.to_path_buf(),
        grant,
    }
}

fn mark_progress(progress: &mut Option<&mut progress::ProgressJournal>, phase: &'static str) {
    if let Some(journal) = progress.as_deref_mut() {
        journal.mark(phase);
    }
}

fn check_grade_recovery(
    issuer: &custodian::FixtureCustodian,
    batch: GradeBatch,
    published: Option<Value>,
    progress: &mut progress::ProgressJournal,
) -> Value {
    let GradeBatch {
        phase,
        area,
        calls,
        output,
        grant,
    } = batch;
    let output = output.as_path();
    let checkpoint = area.join("checkpoint");
    let controller = issuer.controller.as_ref().unwrap();
    let wire = issuer.wire.join("wire.jsonl");
    let initial_wire = fs::read(&wire).unwrap();
    let result_path = output.join("batch-results.json");
    let verified = checkpoint.join("verified-results");
    let terminal_path = verified.join("verified-results-index.json");
    let completed_path = output.join("completed.json");
    let resume = || controller.resume_grader_command(output, &grant);
    let sealed_path = issuer.root_for("lease_root").join(format!(
        "o08-frozen-grader-{}-{phase}.json.sealed",
        issuer.stage()
    ));
    if let Some(receipt) = &published {
        // Recreate interrupted publication after the measured controller consumed
        // the reference grade, using the same immutable child evidence.
        assert_eq!(&json_at(&result_path), receipt);
        assert_eq!(
            fs::read(&result_path).unwrap(),
            fs::read(&sealed_path).unwrap()
        );
        assert_eq!(pin(&terminal_path)["sha256"], receipt["terminal_sha256"]);
        assert_eq!(pin(&completed_path)["sha256"], receipt["completed_sha256"]);
        fs::remove_dir_all(&verified).unwrap();
        fs::remove_file(&completed_path).unwrap();
        fs::remove_file(&result_path).unwrap();
        fs::remove_file(&sealed_path).unwrap();
        write_private(&result_path, b"{}");
    }
    assert!(!completed_path.exists() && !terminal_path.exists());
    assert!(!resume().output().unwrap().status.success());
    fs::remove_file(&result_path).unwrap();
    let first_call = calls[0]["packet_id"].as_str().unwrap();
    let first_child = output.join(first_call);
    let last_call = calls.last().unwrap()["packet_id"].as_str().unwrap();
    let last_child = output.join(last_call);

    // Both phases exercise recovery below. The refusal predicates use the same
    // implementation in each phase, so exercise them once on the first call.
    if phase == "references" {
        let marker = first_child.join("result.json");
        let transcript = first_child.join("transcript.json");
        let exit = first_child.join("successful-exit.json");
        let saved_marker = marker.with_extension("withheld");
        let saved_exit = exit.with_extension("withheld");
        fs::rename(&marker, &saved_marker).unwrap();
        fs::rename(&exit, &saved_exit).unwrap();
        let assert_refused = |reason: &str| {
            let result = resume().output().unwrap();
            assert!(!result.status.success(), "{result:?}");
            assert!(
                String::from_utf8_lossy(&result.stderr).contains(reason),
                "{result:?}"
            );
            assert!(!completed_path.exists() && !terminal_path.exists() && !result_path.exists());
            assert!(!sealed_path.exists());
        };

        assert_refused("synthetic child successful-exit record:");
        assert!(!marker.exists());
        let foreign_exit = fs::read(last_child.join("successful-exit.json")).unwrap();
        write_private(&exit, &foreign_exit);
        assert_refused("synthetic child successful-exit record: evidence digest mismatch");
        assert!(!marker.exists());
        fs::remove_file(&exit).unwrap();
        fs::rename(saved_exit, &exit).unwrap();

        let saved_transcript = transcript.with_extension("withheld");
        fs::rename(&transcript, &saved_transcript).unwrap();
        let mut altered = fs::read(&saved_transcript).unwrap();
        altered.push(b'\n');
        write_private(&transcript, &altered);
        assert_refused("synthetic child successful-exit record: evidence digest mismatch");
        assert!(!marker.exists());
        fs::remove_file(&transcript).unwrap();
        fs::rename(saved_transcript, &transcript).unwrap();

        write_private(&marker, b"{}");
        assert_refused("conflicting retained frozen grader receipt");
        assert_eq!(fs::read(&marker).unwrap(), b"{}");
        fs::remove_file(&marker).unwrap();
        fs::rename(saved_marker, &marker).unwrap();
    }
    progress.mark("child_result_refusal_controls_complete");

    let marker = last_child.join("result.json");
    let transcript = last_child.join("transcript.json");
    let saved_marker = marker.with_extension("withheld");
    fs::rename(&marker, &saved_marker).unwrap();
    // A result retained by an older producer remains usable without an exit record.
    fs::remove_file(first_child.join("successful-exit.json")).unwrap();
    let first_marker = first_child.join("result.json");
    let first_marker_inode = fs::metadata(&first_marker).unwrap().ino();
    let transcript_inode = fs::metadata(&transcript).unwrap().ino();
    let spawn_resume = || {
        resume()
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    progress.mark("concurrent_child_result_repair_start");
    let first_resume = spawn_resume();
    let second_resume = spawn_resume();
    let first_resume = first_resume.wait_with_output().unwrap();
    let second_resume = second_resume.wait_with_output().unwrap();
    assert!(
        first_resume.status.success() && second_resume.status.success(),
        "{first_resume:?}; {second_resume:?}"
    );
    assert_eq!(first_resume.stdout, second_resume.stdout);
    assert_eq!(fs::read(&marker).unwrap(), fs::read(saved_marker).unwrap());
    assert_eq!(
        fs::metadata(&first_marker).unwrap().ino(),
        first_marker_inode
    );
    assert_eq!(fs::metadata(&transcript).unwrap().ino(), transcript_inode);
    assert_eq!(fs::read(&wire).unwrap(), initial_wire);

    progress.mark("concurrent_child_result_repair_complete");

    // Simulate a restart after the descriptor and a prefix of the archive survived.
    // The final response copy and every later publication are missing.
    let verified = terminal_path.parent().unwrap();
    let retained_path = verified.join(format!(
        "{}.transcript.json",
        calls[0]["packet_id"].as_str().unwrap()
    ));
    let retained_inode = fs::metadata(&retained_path).unwrap().ino();
    let missing_path = verified.join(format!("{last_call}.response.json"));
    let missing_bytes = fs::read(&missing_path).unwrap();
    let terminal_bytes = fs::read(&terminal_path).unwrap();
    fs::remove_file(&missing_path).unwrap();
    fs::remove_file(verified.join("closed-outputs.json")).unwrap();
    fs::remove_file(verified.join("grade-closure-receipt.json")).unwrap();
    if phase == "references" {
        fs::remove_file(verified.join("closed-source-outputs.json")).unwrap();
    }
    fs::remove_file(&terminal_path).unwrap();
    fs::remove_file(&result_path).unwrap();
    fs::remove_file(&sealed_path).unwrap();

    progress.mark("partial_checkpoint_repair_start");
    let resumed = resume().output().unwrap();
    assert!(resumed.status.success(), "{resumed:?}");
    assert_eq!(resumed.stdout, first_resume.stdout);
    assert_eq!(fs::metadata(&retained_path).unwrap().ino(), retained_inode);
    assert_eq!(fs::read(&missing_path).unwrap(), missing_bytes);
    assert_eq!(fs::read(&terminal_path).unwrap(), terminal_bytes);
    assert_eq!(fs::read(&wire).unwrap(), initial_wire);

    progress.mark("partial_checkpoint_repair_complete");

    fs::remove_file(&result_path).unwrap();
    fs::remove_file(&sealed_path).unwrap();
    write_private(&result_path, b"{}");
    let completed_pin = pin(&completed_path);
    let terminal_pin = pin(&terminal_path);
    let recovery = || {
        controller.recover_grader_command(
            output,
            &grant,
            completed_pin["sha256"].as_str().unwrap(),
            terminal_pin["sha256"].as_str().unwrap(),
        )
    };
    assert!(!recovery().output().unwrap().status.success());
    assert!(
        !sealed_path.exists(),
        "conflicting result published a durable receipt"
    );
    fs::remove_file(&result_path).unwrap();
    write_private(&sealed_path, b"{}");
    assert!(!recovery().output().unwrap().status.success());
    assert!(
        !result_path.exists(),
        "conflicting durable receipt published a bundle result"
    );
    fs::remove_file(&sealed_path).unwrap();

    let original_completed = fs::read(&completed_path).unwrap();
    for (field, value) in [
        ("model", json!("alternate-model")),
        ("output_schema", json!({})),
    ] {
        let mut altered = json_at(&completed_path);
        assert_ne!(altered["calls"][0]["expected"][field], value);
        altered["calls"][0]["expected"][field] = value;
        let altered_bytes = canonical(&altered);
        fs::write(&completed_path, &altered_bytes).unwrap();
        let rejected = controller
            .recover_grader_command(
                output,
                &grant,
                &sha256(&altered_bytes),
                terminal_pin["sha256"].as_str().unwrap(),
            )
            .output()
            .unwrap();
        assert!(!rejected.status.success());
        assert!(
            String::from_utf8_lossy(&rejected.stderr)
                .contains("calls differ from signed response authority")
        );
        assert!(!result_path.exists() && !sealed_path.exists());
    }
    fs::write(&completed_path, original_completed).unwrap();

    let abandoned = output.join(".pending-batch-results.json-interrupted-fixture");
    write_private(&abandoned, b"{");
    let start_recovery = || {
        recovery()
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    progress.mark("concurrent_receipt_repair_start");
    let left = start_recovery();
    let right = start_recovery();
    let left = left.wait_with_output().unwrap();
    let right = right.wait_with_output().unwrap();
    assert!(
        left.status.success() && right.status.success(),
        "{left:?}; {right:?}"
    );
    let result_bytes = fs::read(&result_path).unwrap();
    for result in [left, right] {
        assert_eq!(
            serde_json::from_slice::<Value>(&result.stdout).unwrap(),
            json_at(&result_path)
        );
    }
    assert_eq!(fs::read(&sealed_path).unwrap(), result_bytes);
    assert_eq!(fs::read(abandoned).unwrap(), b"{");
    progress.mark("concurrent_receipt_repair_complete");
    let receipt = json_at(&result_path);
    if let Some(published) = published {
        assert_eq!(receipt, published);
        assert_eq!(result_bytes, canonical(&published));
        assert_eq!(pin(&terminal_path)["sha256"], receipt["terminal_sha256"]);
        assert_eq!(pin(&completed_path)["sha256"], receipt["completed_sha256"]);
    }
    assert_eq!(receipt["accounting"]["synthetic_dispatched"], calls.len());
    assert_eq!(receipt["accounting"]["synthetic_settled"], calls.len());
    assert_eq!(receipt["accounting"]["external_provider_calls"], 0);
    let archive_pin = pin(&output.join("batch-results.json"));
    let receipt_pin = archive_pin["sha256"].as_str().unwrap();
    fs::remove_dir_all(area.join("peer-inputs")).unwrap();
    for call in &calls {
        fs::remove_dir_all(output.join(call["packet_id"].as_str().unwrap())).unwrap();
    }
    let verify = || controller.grader_command(output, &grant, Some(receipt_pin));
    assert_eq!(
        accepted_process(&mut verify(), "retained grader verification"),
        receipt
    );
    let response_path = checkpoint.join("verified-results").join(format!(
        "{}.response.json",
        calls[0]["packet_id"].as_str().unwrap()
    ));
    let response = fs::read(&response_path).unwrap();
    fs::write(&response_path, b"{}").unwrap();
    assert!(!verify().output().unwrap().status.success());
    fs::write(response_path, response).unwrap();
    let withheld = result_path.with_extension("withheld");
    fs::rename(&result_path, &withheld).unwrap();
    assert!(!verify().output().unwrap().status.success());
    assert!(
        !controller
            .grader_command(&area.join("third-attempt"), &grant, None)
            .output()
            .unwrap()
            .status
            .success()
    );
    let recover = |path: &Path| {
        controller.recover_grader_command(
            path,
            &grant,
            receipt["completed_sha256"].as_str().unwrap(),
            receipt["terminal_sha256"].as_str().unwrap(),
        )
    };
    let displaced = area.join("displaced-bundle");
    fs::rename(output, &displaced).unwrap();
    assert!(!recover(&displaced).output().unwrap().status.success());
    assert!(!displaced.join("batch-results.json").exists());
    fs::rename(&displaced, output).unwrap();

    let terminal = checkpoint.join("verified-results/verified-results-index.json");
    let withheld_terminal = terminal.with_extension("withheld");
    fs::rename(&terminal, &withheld_terminal).unwrap();
    assert!(!recover(output).output().unwrap().status.success());
    assert!(!result_path.exists());
    fs::rename(&withheld_terminal, &terminal).unwrap();

    let good_terminal = fs::read(&terminal).unwrap();
    fs::write(&terminal, b"{}").unwrap();
    assert!(!recover(output).output().unwrap().status.success());
    assert!(!result_path.exists());
    fs::write(&terminal, good_terminal).unwrap();
    write_private(&result_path, b"{}");
    assert!(!recover(output).output().unwrap().status.success());
    assert_eq!(fs::read(&result_path).unwrap(), b"{}");
    fs::remove_file(&result_path).unwrap();

    assert_eq!(
        accepted_process(&mut recover(output), "recover frozen grader"),
        receipt
    );
    assert_eq!(fs::read(&result_path).unwrap(), fs::read(withheld).unwrap());
    assert_eq!(
        accepted_process(&mut recover(output), "repeat grader recovery"),
        receipt
    );
    assert_eq!(
        accepted_process(&mut verify(), "verify recovered grader"),
        receipt
    );
    for call in &calls {
        assert!(!output.join(call["packet_id"].as_str().unwrap()).exists());
    }

    assert_eq!(fs::read(wire).unwrap(), initial_wire);
    receipt
}

fn reject_rebound_answer(
    controller: &frozen_settlement::Controller,
    area: &Path,
    field: &str,
    binding: &Path,
    payload: &Value,
) {
    let original = area.join("packets");
    let target = area.join(format!("altered-{field}"));
    private_tree(&target);
    let mut manifest = json_at(&original.join("answer-assessment-manifest.json"));
    let packets = manifest["packets"].as_array_mut().unwrap();
    // The first two packets are the two assessors of the first arm. Swap the
    // output digest with the other arm, or substitute only the frozen input hash.
    let replacements = if field == "answer_sha256" {
        [packets[2][field].clone(), packets[0][field].clone()]
    } else {
        [json!("1".repeat(64)), json!("2".repeat(64))]
    };
    assert_ne!(packets[0][field], replacements[0]);
    let pins = packets
        .iter_mut()
        .enumerate()
        .map(|(index, row)| {
            let file = format!("{}.json", row["packet_id"].as_str().unwrap());
            let path = original.join("packets").join(&file);
            if index > 3 {
                return pin(&path);
            }
            let mut packet = json_at(&path);
            if field == "projection" {
                packet["answer"][0]["conclusion"] = json!("Altered retained conclusion.");
            } else {
                let value = replacements[index / 2].clone();
                row[field] = value.clone();
                packet[field] = value;
            }
            let raw = canonical(&packet);
            row["byte_count"] = json!(raw.len());
            row["sha256"] = json!(write_private(&target.join(&file), &raw));
            pin(&target.join(file))
        })
        .collect::<Vec<_>>();
    let checkpoint = target.join("checkpoint");
    invoke(
        "prepare-grader-handoff",
        &put(
            &target.join("prepare.json"),
            &json!({
                "schema":"slopsearx-o08-prepared-grader-input/1",
                "prepare_manifest":put(&target.join("manifest.json"),&manifest),
                "private_binding":pin(binding),"packets":pins,
            }),
        ),
        &checkpoint,
    );
    let mut changed = payload.clone();
    changed["queue"] = pin(&checkpoint.join("grader-queue.json"));
    let grant = controller.authorize_grader(&target, "grant.json", changed);
    let output = target.join("refused-attempt");
    let result = controller
        .grader_command(&output, &grant, None)
        .output()
        .unwrap();
    assert!(!result.status.success() && !output.exists(), "{result:?}");
    let reason = if field == "projection" {
        "retained frozen answer projection"
    } else {
        "exact task, arm, input"
    };
    assert!(
        String::from_utf8_lossy(&result.stderr).contains(reason),
        "{result:?}"
    );
}

fn proof_root() -> PathBuf {
    PathBuf::from(std::env::var_os("SSX_O07_EVIDENCE").unwrap()).join("O08-frozen-grading")
}

pub(super) fn reference(issuer: &custodian::FixtureCustodian) -> (Vec<u8>, ReferenceGrade) {
    let root = issuer.root.join("frozen-grading");
    let area = root.join("references");
    private_tree(&area);
    let phase = json_at(&issuer.output.join("phase-acquisition.json"));
    let pipeline = accepted_process(
        Command::new(BINARY)
            .env_clear()
            .arg("prepare-frozen-pipeline-inputs")
            .arg(issuer.stage_root().join("collection"))
            .arg(sha256(&fs::read(&issuer.manifest).unwrap()))
            .arg(phase["admission_sha256"].as_str().unwrap())
            .arg(phase["frozen_pool_evidence_sha256"].as_str().unwrap()),
        "retained frozen pipeline",
    );
    let capture = issuer.root_for("capture_receipts").join(issuer.stage());
    let inventory = capture.join("inventory.json");
    let value = json_at(&inventory);
    let artifacts = items(&value, "sources")
        .iter()
        .filter_map(|row| {
            let name = row["context_artifact"].as_str()?;
            Some((name, fs::read_to_string(capture.join(name)).unwrap()))
        })
        .collect::<BTreeMap<_, _>>();
    let setup = put(
        &area.join("context-input.json"),
        &json!({
            "stage_uuid":issuer.stage(),"inventory_json":fs::read_to_string(&inventory).unwrap(),
            "inventory_sha256":pin(&inventory)["sha256"],"context_artifacts":artifacts,
        }),
    );
    let contexts = accepted_process(
        Command::new(BINARY).env_clear().args([
            "project-capture-contexts",
            setup["path"].as_str().unwrap(),
            setup["sha256"].as_str().unwrap(),
        ]),
        "project frozen capture contexts",
    );
    let cases = json_at(&issuer.artifacts["cohorts"]);
    let cases = items(&cases, "stages")
        .iter()
        .find(|row| row["stage"] == issuer.config["stage_kind"])
        .unwrap();
    let manifest = put(
        &area.join("reference-input.json"),
        &json!({
            "schema":"slopsearx-o08-reference-packet-input/1","packet_stage_uuid":issuer.config["packet_stage_uuid"],
            "pipeline":put(&root.join("pipeline.json"),&pipeline),"capture_inventory":pin(&inventory),
            "research_cases":put(&area.join("cases.json"),&cases["research_cases"]),
            "task_contexts":put(&area.join("contexts.json"),&contexts["tasks"]),
        }),
    );
    invoke(
        "prepare-reference-packets",
        &manifest,
        &area.join("packets"),
    );
    let request = issuer
        .stage_root()
        .join("authority-requests/reference-closure.request.json");
    let wire = issuer.wire.join("wire.jsonl");
    let initial_wire = fs::read(&wire).unwrap();
    let batch = start_grade(issuer, &area, "references", &request, Value::Null, None);
    let verified = batch.area.join("checkpoint/verified-results");
    assert!(!verified.join("verified-results-index.json").exists());
    assert!(!batch.output.join("completed.json").exists());
    fs::remove_file(batch.output.join("batch-results.json")).unwrap();
    let receipt = accepted_process(
        &mut issuer
            .controller
            .as_ref()
            .unwrap()
            .resume_grader_command(&batch.output, &batch.grant),
        "recover reference grade for the live controller",
    );
    assert_eq!(fs::read(wire).unwrap(), initial_wire);
    let bytes = fs::read(verified.join("grade-closure-receipt.json")).unwrap();
    assert_eq!(receipt["grade_closure_sha256"], sha256(&bytes));
    (bytes, ReferenceGrade { batch, receipt })
}

pub(super) fn check_reference_recovery(
    issuer: &custodian::FixtureCustodian,
    grade: ReferenceGrade,
) {
    private_tree(&proof_root());
    let mut progress =
        progress::ProgressJournal::create(&proof_root().join("reference-recovery-progress.jsonl"));
    let receipt = check_grade_recovery(issuer, grade.batch, Some(grade.receipt), &mut progress);
    put(&proof_root().join("reference-batch.json"), &receipt);
}

pub(super) fn answers(issuer: &custodian::FixtureCustodian) {
    let mut progress = progress::ProgressJournal::create(&proof_root().join("progress.jsonl"));
    progress.mark("answer_material_start");
    let root = issuer.root.join("frozen-grading");
    let references = root.join("references/checkpoint");
    let results = references.join("verified-results");
    let reference = json!({"checkpoint":pin(&results.join("verified-results-index.json")),
        "receipt":pin(&results.join("grade-closure-receipt.json")),
        "outputs":pin(&results.join("closed-outputs.json")),
        "source_outputs":pin(&results.join("closed-source-outputs.json"))});
    let area = root.join("answers");
    private_tree(&area);
    let phase = json_at(&issuer.output.join("phase-reference-closure.json"));
    assert_eq!(
        phase["reference_grade_receipt_sha256"],
        reference["receipt"]["sha256"]
    );
    let answer_root = issuer.root_for("answer_results");
    let terminal = answer_root.join(format!("{}.answer-terminal-inventory.json", issuer.stage()));
    let operations = json_at(&terminal);
    let material = json_at(&issuer.output.join("answer-task-material.json"));
    let mut answers = Vec::new();
    for task in items(&material, "tasks") {
        for arm in items(task, "answers") {
            let row = items(&operations, "operations")
                .iter()
                .find(|row| row["task_id"] == task["task_id"] && row["arm"] == arm["arm"])
                .unwrap();
            let id = row["operation_id"].as_str().unwrap();
            let request = area.join(format!("{id}.input.json"));
            write_private(
                &request,
                &STANDARD
                    .decode(arm["body_base64"].as_str().unwrap())
                    .unwrap(),
            );
            answers.push(
                json!({"task_id":task["task_id"],"arm":arm["arm"],"input":pin(&request),
                "output":pin(&answer_root.join(format!("{}.{id}.answer.json",issuer.stage())))}),
            );
        }
    }
    assert!(answers.iter().any(|row| {
        items(
            &json_at(Path::new(row["output"]["path"].as_str().unwrap())),
            "facets",
        )
        .iter()
        .any(|facet| !items(facet, "claims").is_empty())
    }));
    let setup = put(
        &area.join("answer-input.json"),
        &json!({
            "schema":"slopsearx-o08-answer-packet-input/1","output_mode":"retained_restored",
            "reference_manifest":pin(&references.join("preparation-manifest.json")),
            "private_binding":pin(&references.join("private-binding.json")),
            "prepared_index":pin(&references.join("prepared-index.json")),
            "closure_index":reference["checkpoint"],"closure_receipt":reference["receipt"],
            "closed_source_outputs":reference["source_outputs"],"pipeline":pin(&root.join("pipeline.json")),
            "answers":answers,
        }),
    );
    progress.mark("answer_material_assembled");
    progress.mark("prepare_answer_packets_start");
    invoke("prepare-answer-packets", &setup, &area.join("packets"));
    progress.mark("prepare_answer_packets_complete");
    let batch = start_grade(
        issuer,
        &area,
        "answers",
        &terminal,
        reference,
        Some(&mut progress),
    );
    progress.mark("answer_recovery_start");
    let receipt = check_grade_recovery(issuer, batch, None, &mut progress);
    progress.mark("answer_recovery_complete");
    assert_eq!(receipt["accounting"]["synthetic_settled"], 32);
    put(&proof_root().join("answer-batch.json"), &receipt);
}
