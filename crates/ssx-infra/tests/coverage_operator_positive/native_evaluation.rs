//! Grade fixture outputs under separate keys and replay the real retained operator stage.
use super::*;
use aws_lc_rs::{
    rand::SystemRandom,
    signature::{Ed25519KeyPair, KeyPair},
};
use std::process::Output;

const METHOD: &str = "research-task-use-method-materials";
const GRADERS: [&str; 4] = ["A", "B", "R1", "R2"];

pub(super) fn key() -> Ed25519KeyPair {
    let bytes = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
    Ed25519KeyPair::from_pkcs8(bytes.as_ref()).unwrap()
}

pub(super) fn pin(path: &Path) -> Value {
    json!({"path":path,"sha256":sha256(&fs::read(path).unwrap())})
}

fn publish(directory: &Path, name: &str, value: &Value) -> Value {
    let path = directory.join(name);
    let digest = write_private(&path, &canonical(value));
    json!({"path":path,"sha256":digest})
}

pub(super) fn signed(
    directory: &Path,
    name: &str,
    signer: &Ed25519KeyPair,
    value: &Value,
) -> Value {
    let raw = canonical(value);
    publish(
        directory,
        name,
        &json!({
            "schema":"slopsearx-o08-signed-document/1",
            "payload":STANDARD.encode(&raw),
            "signature":STANDARD.encode(signer.sign(&raw).as_ref()),
        }),
    )
}

fn assessor_key(root: &Path, role: &str) -> Ed25519KeyPair {
    Ed25519KeyPair::from_pkcs8(&fs::read(root.join(format!("{role}.key"))).unwrap()).unwrap()
}

fn signed_submission(
    directory: &Path,
    native: &Value,
    role: &str,
    phase: &str,
    rows: &Value,
) -> Value {
    let stem = format!("{phase}-{role}");
    let payload = publish(
        directory,
        &format!("{stem}-outputs.json"),
        &json!({
            "schema":"slopsearx-o08-retained-grade-outputs/1","assessor":role,"phase":phase,"rows":rows,
        }),
    );
    json!({"assessor":role,"signed_submission":signed(
        directory, &format!("{stem}-submission.json"), &assessor_key(directory, role), &json!({
            "schema":"slopsearx-o08-retained-grade-submission/1","assessor":role,"phase":phase,
            "stage_uuid":native["stage_uuid"],"packet_stage_uuid":native["packet_stage_uuid"],
            "source_revision":native["source_revision"],"source_closure_sha256":native["source_closure_sha256"],
            "capture_inventory_sha256":native["capture_inventory_sha256"],"outputs":payload,
            "reference_closure_sha256":if phase == "answer" { &native["reference_grade_receipt_sha256"] } else { &Value::Null },
            "answer_terminal_sha256":if phase == "answer" { &native["answer_terminal_sha256"] } else { &Value::Null },
        })
    )})
}

fn closed(
    stage: &Value,
    phase: &str,
    submissions: &[Value],
    outputs: &Value,
    sources: &Value,
) -> Value {
    json!({
        "schema":"coverage-grade-closure-receipt/1","phase":phase,"stage_uuid":stage,
        "status":"complete","semantic_grade":false,"quality_credit":false,"submissions":submissions,
        "closed_outputs_sha256":sha256(&canonical(outputs)),
        "closed_source_outputs_sha256":sha256(&canonical(sources)),
    })
}

pub(super) fn reference(issuer: &custodian::FixtureCustodian) -> Vec<u8> {
    let root = issuer.root.join("native-grades");
    private_tree(&root);
    let mut keys = BTreeMap::new();
    for role in GRADERS {
        let generated = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        write_private(&root.join(format!("{role}.key")), generated.as_ref());
        let signer = assessor_key(&root, role);
        keys.insert(role, STANDARD.encode(signer.public_key().as_ref()));
    }
    publish(
        &root,
        "trusted-assessors.json",
        &json!({
            "schema":"slopsearx-o08-independent-grader-keys/1","keys":keys,
        }),
    );
    let capture = issuer.root_for("capture_receipts").join(issuer.stage());
    let inventory = json_at(&capture.join("inventory.json"));
    let capture_pin = pin(&capture.join("inventory.json"));
    let contexts = inventory["sources"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["status"] == "captured")
        .map(|row| {
            let artifact = json_at(&capture.join(row["context_artifact"].as_str().unwrap()));
            (row["source_id"].as_str().unwrap(), artifact)
        })
        .collect::<BTreeMap<_, _>>();
    let collection = issuer.stage_root().join("collection");
    let index = json_at(&collection.join("frozen-pool-index.json"));
    let native = json!({
        "stage_uuid":issuer.stage(),"packet_stage_uuid":issuer.config["packet_stage_uuid"],
        "source_revision":issuer.config["source_revision"],
        "source_closure_sha256":pin(&issuer.artifacts["qualified_source_closure"])["sha256"],
        "capture_inventory_sha256":capture_pin["sha256"],
    });
    let mut reference_rows = BTreeMap::<_, Vec<Value>>::new();
    let mut cards = json!({});
    let mut sources = json!({});
    for snapshot in index["operations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["kind"] == "research")
    {
        let task = snapshot["operation_id"].as_str().unwrap();
        let pool = json_at(&collection.join(snapshot["file"].as_str().unwrap()));
        let raw_cards = pool["native_order"].as_array().unwrap();
        let ordered_sources = inventory["sources"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["task_id"] == task)
            .collect::<Vec<_>>();
        assert_eq!(raw_cards.len(), ordered_sources.len());
        for role in GRADERS {
            let grades = match role {
                // These peers report the deterministic fixture's neutral relevance.
                // A known quality failure is expected and retained.
                "A" | "B" => raw_cards
                    .iter()
                    .map(|card| {
                        json!({
                            "card_id":card,"lead":0,"facets":[],
                        })
                    })
                    .collect::<Vec<_>>(),
                _ => ordered_sources
                    .iter()
                    .map(|row| {
                        let id = row["source_id"].as_str().unwrap();
                        let mut evidence = Vec::new();
                        if matches!(
                            row["status"].as_str(),
                            Some("captured" | "duplicate_url_not_attempted")
                        ) && let Some(context) = contexts.get(id)
                        {
                            let count = context["context"].as_str().unwrap().chars().count();
                            let digest = context["context_sha256"].as_str().unwrap();
                            for start in (0..count).step_by(600) {
                                let end = (start + 600).min(count);
                                evidence.push(sha256(
                                    format!("{id}\0{digest}\0{start}\0{end}").as_bytes(),
                                ));
                            }
                        }
                        json!({"source_id":id,
                            "status":if evidence.is_empty() {"unavailable"} else {"assessed"},
                            "evidence_ids":evidence,
                        })
                    })
                    .collect(),
            };
            reference_rows.entry(role).or_default().push(json!({
                "task_id":task,"snapshot_sha256":snapshot["sha256"],"grades":grades,
            }));
            if matches!(role, "A" | "B") {
                cards[task][role] = json!(grades);
            } else {
                sources[task][role] = json!(grades);
            }
        }
    }
    let output = json!({"cards":cards,"sources":sources});
    publish(&root, "reference-outputs.json", &output);
    let submissions = GRADERS
        .iter()
        .map(|role| {
            signed_submission(
                &root,
                &native,
                role,
                "preassessment",
                &json!(reference_rows[role]),
            )
        })
        .collect::<Vec<_>>();
    canonical(&closed(
        &native["packet_stage_uuid"],
        "preassessment",
        &submissions,
        &output,
        &sources,
    ))
}

fn check_answer_material(
    issuer: &custodian::FixtureCustodian,
    projection: &Value,
) -> BTreeMap<String, Value> {
    let retained_material = json_at(&issuer.output.join("answer-task-material.json"));
    let result_root = issuer.root_for("answer_results");
    let wire_path = issuer.wire.join("wire.jsonl");
    let before = fs::read(wire_path).unwrap();
    let terminal =
        json_at(&result_root.join(format!("{}.answer-terminal-inventory.json", issuer.stage())));
    let tasks = retained_material["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|task| {
            let id = task["task_id"].as_str().unwrap();
            let mut value = task.clone();
            value["catalog"] = serde_json::from_slice(
                &STANDARD
                    .decode(task["catalog_base64"].as_str().unwrap())
                    .unwrap(),
            )
            .unwrap();
            (id.to_owned(), value)
        })
        .collect::<BTreeMap<_, _>>();
    for (index, (derived, retained)) in projection["answers"]
        .as_array()
        .unwrap()
        .iter()
        .zip(&terminal["operations"].as_array().unwrap()[2..])
        .enumerate()
    {
        assert_eq!(derived["operation_id"], retained["operation_id"]);
        assert_eq!(derived["answer_sha256"], retained["answer_sha256"]);
        let id = retained["operation_id"].as_str().unwrap();
        let response =
            fs::read(result_root.join(format!("{}.{id}.answer.json", issuer.stage()))).unwrap();
        assert_eq!(sha256(&response), retained["answer_sha256"]);
        let task = &tasks[retained["task_id"].as_str().unwrap()];
        let arm = &task["answers"][index % 2];
        assert_eq!(derived["arm"], arm["arm"]);
        assert_eq!(derived["input_sha256"], arm["body_sha256"]);
        assert_eq!(
            derived["delivered_evidence_ids"],
            arm["delivered_evidence_ids"]
        );
    }
    assert_eq!(before, fs::read(issuer.wire.join("wire.jsonl")).unwrap());
    tasks
}

fn grade_answers(
    issuer: &custodian::FixtureCustodian,
    native: &Value,
    reference: &Value,
    directory: &Path,
    swap_arms: bool,
) -> (Value, Value) {
    let root = issuer.root.join("native-grades");
    if swap_arms {
        private_tree(directory);
        for role in ["R1", "R2"] {
            write_private(
                &directory.join(format!("{role}.key")),
                &fs::read(root.join(format!("{role}.key"))).unwrap(),
            );
        }
    }
    let material = check_answer_material(issuer, native);
    let mut answers = json!({});
    let mut submissions = Vec::new();
    for role in ["R1", "R2"] {
        let mut rows = native["answers"].as_array().unwrap().iter().map(|operation| {
            let task_id = operation["task_id"].as_str().unwrap();
            let arm = operation["arm"].as_str().unwrap();
            let task = &material[task_id];
            let facets = task["critical_checks"].as_array().unwrap().iter().map(|check| {
                let dispositions = operation["delivered_source_ids"].as_array().unwrap().iter()
                    .map(|source| json!({"source_id":source,"disposition":"not_used","evidence_ids":[]}))
                    .collect::<Vec<_>>();
                json!({"facet_id":check["id"],"status":"missing","scope_match":"match",
                    "applicability":"applicable","entailment":"no_support","claims":[],
                    "evidence_dispositions":dispositions,"unsupported_claim_indices":[],
                    "unsupported_material_claims":[],"missed_qualifications":[]})
            }).collect::<Vec<_>>();
            let grade = json!({
                "source_grades_sha256":sha256(&canonical(&reference["sources"][task_id][role])),
                "tasks":[{"task_id":task_id,"arms":[{
                    "arm_id":operation["operation_id"],"facet_assessments":facets,
                }]}],
            });
            answers[task_id][arm][role] = grade.clone();
            let mut signed_row = operation.clone();
            signed_row["grade"] = grade;
            signed_row
        }).collect::<Vec<_>>();
        if swap_arms && role == "R1" {
            rows.swap(0, 1);
        }
        submissions.push(signed_submission(
            directory,
            native,
            role,
            "answer",
            &json!(rows),
        ));
    }
    let output = json!({"answers":answers,"preassessment_receipt_sha256":native["reference_grade_receipt_sha256"]});
    let receipt = closed(
        &native["packet_stage_uuid"],
        "answer",
        &submissions,
        &output,
        &reference["sources"],
    );
    (output, receipt)
}

fn run_verifier(manifest: &Value, issuer: &Value, graders: &Value) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-evidence"));
    command.env_clear().arg("evaluate-stage");
    for (flag, hash, pin) in [
        ("--manifest", "--manifest-sha256", manifest),
        ("--issuer-key", "--issuer-key-sha256", issuer),
        ("--grader-keys", "--grader-keys-sha256", graders),
    ] {
        command
            .arg(flag)
            .arg(pin["path"].as_str().unwrap())
            .arg(hash)
            .arg(pin["sha256"].as_str().unwrap());
    }
    command.output().unwrap()
}

pub(super) fn check(issuer: &custodian::FixtureCustodian) {
    let checkout = repository_root().canonicalize().unwrap();
    let root = issuer.root.join("native-grades");
    let result_root = issuer.root_for("answer_results");
    let answer_terminal =
        result_root.join(format!("{}.answer-terminal-inventory.json", issuer.stage()));
    let retained_request = publish(
        &root,
        "retained-evaluation-input.json",
        &json!({
            "schema":"slopsearx-coverage-retained-evaluation-input/1","operator_output":issuer.output,
            "operator_report_sha256":pin(&issuer.output.join("operator-execution.json"))["sha256"],
            "pair_input_sha256":pin(&issuer.output.join("retained-pair-input.json"))["sha256"],
            "answer_terminal_sha256":pin(&answer_terminal)["sha256"],
        }),
    );
    let wire = issuer.wire.join("wire.jsonl");
    let before = fs::read(&wire).unwrap();
    let projection = accepted_process(
        Command::new(BINARY)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .arg("derive-registered-selector")
            .arg("--checkout")
            .arg(&checkout)
            .arg("--config")
            .arg(&issuer.config_path)
            .args(["--config-sha256", &issuer.config_pin, "--retained-input"])
            .arg(retained_request["path"].as_str().unwrap())
            .args([
                "--retained-input-sha256",
                retained_request["sha256"].as_str().unwrap(),
            ]),
        "replay retained native evaluation inputs",
    );
    assert_eq!(projection["provider_requests"], 0);
    assert_eq!(projection["answers"].as_array().unwrap().len(), 16);
    assert_eq!(
        projection["selector"]["operation_rows"]
            .as_array()
            .unwrap()
            .len(),
        39
    );
    assert_eq!(
        projection["selector"]["stability_orders"]
            .as_object()
            .unwrap()
            .len(),
        4
    );
    let reference = json_at(&root.join("reference-outputs.json"));
    let (answer_output, receipt) = grade_answers(issuer, &projection, &reference, &root, false);
    let answer = publish(&root, "answer-closure.json", &receipt);
    let reference_pin = pin(&issuer
        .root
        .join("reference-closure/grade-closure-receipt.json"));
    assert_eq!(
        reference_pin["sha256"],
        projection["reference_grade_receipt_sha256"]
    );
    let graders = pin(&root.join("trusted-assessors.json"));
    let reservation_key = key();
    let issuer_key = root.join("evaluation-issuer.bin");
    write_private(&issuer_key, reservation_key.public_key().as_ref());
    let issuer_key = pin(&issuer_key);
    let material_root = checkout
        .join("docs/experiments/evidence/coverage-first-study")
        .join(METHOD);
    let cohorts = json_at(&material_root.join("cohorts.json"));
    let registered = cohorts["stages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|stage| stage["stage"] == issuer.config["stage_kind"])
        .unwrap();
    let tasks = projection["tasks"].as_array().unwrap().iter()
        .zip(registered["research_cases"].as_array().unwrap()).map(|(replay, registered)| {
            assert_eq!(replay["task_id"], registered["task_id"]);
            let facets = replay["facets"].as_array().unwrap().iter().map(|row| &row["id"]).collect::<Vec<_>>();
            json!({"task_id":replay["task_id"],"intent":registered["intent"],
                "band":registered["pool_plan"]["band"],"card_ids":replay["card_ids"],"facet_ids":facets})
        }).collect::<Vec<_>>();
    let catalog = projection["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|task| (task["task_id"].as_str().unwrap(), &task["catalog"]))
        .collect::<BTreeMap<_, _>>();
    let navigation = registered["navigation_targets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| json!({"task_id":row["target_id"],"target_url":row["target_url"]}))
        .collect::<Vec<_>>();
    let observations = projection["navigation"].as_object().unwrap();
    let nav_ranks = observations
        .iter()
        .map(|(id, row)| (id, &row["w0_rank_one"]))
        .collect::<BTreeMap<_, _>>();
    let nav_observations = observations.iter().map(|(id, row)| {
        (id, json!({"acquired_urls":row["acquired_urls"],"candidate_top1_url":row["candidate_top1_url"]}))
    }).collect::<BTreeMap<_, _>>();
    let selector = &projection["selector"];
    let usage = selector["usage_rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            json!({"operation_id":row["operation_id"],"input_tokens":row["input_tokens"],
            "output_tokens":row["output_tokens"],"status":"reported"})
        })
        .collect::<Vec<_>>();
    let input = json!({
        "schema":"slopsearx-o08-evaluation-input/1","stage_kind":registered["stage"],
        "source_stage_uuid":issuer.stage(),"packet_stage_uuid":projection["packet_stage_uuid"],
        "reference_grade_receipt_sha256":reference_pin["sha256"],"answer_grade_receipt_sha256":answer["sha256"],
        "tasks":tasks,"navigation":navigation,"task_catalogs":catalog,"reference_outputs":reference,
        "answer_outputs":answer_output,"stability_orders":selector["stability_orders"],
        "navigation_observations":nav_observations,"resource_evidence":{"selector_usage":usage},
        "selector":{"stage_uuid":issuer.stage(),"reference_grade_receipt_sha256":reference_pin["sha256"],
            "terminal_inventory_sha256":projection["selector_terminal_sha256"],
            "research_orders":selector["research_orders"],"operation_rows":selector["operation_rows"],
            "navigation_rank_one":nav_ranks,"usage_status":"known"},
    });
    let source = json_at(
        &issuer
            .o08_evidence
            .as_ref()
            .unwrap()
            .join("accepted/source.json"),
    );
    let configuration = publish(
        &root,
        "evaluation-config.json",
        &json!({
            "schema":"slopsearx-o08-evaluation-config/1","stage_uuid":issuer.stage(),
            "packet_stage_uuid":projection["packet_stage_uuid"],"stage_kind":registered["stage"],
            "source_revision":projection["source_revision"],
            "material_lock_sha256":pin(&material_root.join("material-lock.json"))["sha256"],
            "protocol_sha256":projection["protocol_sha256"],"cohorts_sha256":projection["cohorts_sha256"],
            "companion_registered":false,
        }),
    );
    let reservation = |name: &str, input: &Value, answer: &Value| {
        let input_pin = publish(&root, &format!("{name}-input.json"), input);
        let gate_input = publish(
            &root,
            &format!("{name}-gate.json"),
            &json!({
                "stage_uuid":issuer.stage(),"scope":"mixed-workload-only","source_closure_sha256":source["tree_sha256"],
                "protocol_sha256":projection["protocol_sha256"],"cohorts_sha256":projection["cohorts_sha256"],
                "evaluation_inputs_sha256":input_pin["sha256"],"origin_sha256":retained_request["sha256"],
                "resource_evidence":input["resource_evidence"],
            }),
        );
        let build = PathBuf::from(std::env::var_os("SSX_O08_LOCKED_BUILD").unwrap());
        signed(
            &root,
            &format!("{name}-reservation.json"),
            &reservation_key,
            &json!({
                "schema":"slopsearx-o08-evaluation-reservation/1","provider_class":"retained-profile2-evaluation",
                "stage_kind":registered["stage"],"stage_uuid":issuer.stage(),
                "packet_stage_uuid":projection["packet_stage_uuid"],"source_revision":projection["source_revision"],
                "source_closure_sha256":source["tree_sha256"],"material_set":METHOD,"companion_registered":false,
                "checkout":checkout,"executable":BINARY,"locked_build":pin(&build),"configuration":configuration,
                "origin":{"kind":"native_retained_profile2","operator_config":pin(&issuer.config_path),
                    "retained_input":retained_request,"grade_keys_sha256":graders["sha256"],
                    "operator_source_closure_sha256":projection["source_closure_sha256"]},
                "evaluation_input":input_pin,"gate_input":gate_input,
                "reference_closure":reference_pin,"answer_closure":answer,"closeout":null,
            }),
        )
    };
    let approved = run_verifier(
        &reservation("accepted", &input, &answer),
        &issuer_key,
        &graders,
    );
    assert!(
        approved.status.success(),
        "{}",
        String::from_utf8_lossy(&approved.stderr)
    );
    let verified: Value = serde_json::from_slice(&approved.stdout).unwrap();
    assert_eq!(verified["issuer_authenticated"], true);
    assert_eq!(verified["production_authority"], false);
    assert_eq!(verified["retained_execution"]["provider_requests"], 0);
    assert_eq!(
        verified["retained_execution"]["native_resource_settlement"],
        "not-established"
    );
    assert_eq!(verified["gate_receipt"]["status"], "inconclusive");
    let gates = &verified["gate_receipt"]["gates"];
    assert_eq!(
        gates.get("resource_and_terminal_guards"),
        Some(&Value::Null)
    );
    assert_eq!(gates["reference_A_ranking"].as_bool(), Some(false));
    assert_eq!(gates["reference_B_ranking"].as_bool(), Some(false));
    let mut wrong_order = input.clone();
    let id = tasks[0]["task_id"].as_str().unwrap();
    wrong_order["selector"]["research_orders"][id]["w0"]
        .as_array_mut()
        .unwrap()
        .swap(0, 1);
    let refused = run_verifier(
        &reservation("changed-order", &wrong_order, &answer),
        &issuer_key,
        &graders,
    );
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("independently replayed selector"));
    let mut shortened = input.clone();
    shortened["tasks"][0]["facet_ids"]
        .as_array_mut()
        .unwrap()
        .pop()
        .unwrap();
    let refused = run_verifier(
        &reservation("shortened-scope", &shortened, &answer),
        &issuer_key,
        &graders,
    );
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("cards or facets differ from replay")
    );
    let refused = run_verifier(
        &reservation("switched-grader-authority", &wrong_order, &answer),
        &issuer_key,
        &issuer_key,
    );
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("locked profile-2 study"));
    let (_, swapped) = grade_answers(
        issuer,
        &projection,
        &reference,
        &root.join("swapped-grades"),
        true,
    );
    let swapped = publish(&root, "swapped-answer-closure.json", &swapped);
    let mut swapped_input = input;
    swapped_input["answer_grade_receipt_sha256"] = swapped["sha256"].clone();
    let refused = run_verifier(
        &reservation("resigned-swapped-answer", &swapped_input, &swapped),
        &issuer_key,
        &graders,
    );
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("exact retained operation"));
    let after = fs::read(&wire).unwrap();
    assert_eq!(
        before, after,
        "retained evaluation and controls must never dispatch a new call"
    );
    let evidence =
        PathBuf::from(std::env::var_os("SSX_O07_EVIDENCE").unwrap()).join("O08-native-profile2");
    private_tree(&evidence);
    let raw_evidence = evidence.join("public-grading");
    private_tree(&raw_evidence);
    for file in [
        "trusted-assessors.json",
        "evaluation-issuer.bin",
        "accepted-reservation.json",
        "accepted-input.json",
        "accepted-gate.json",
        "retained-evaluation-input.json",
        "reference-outputs.json",
        "answer-closure.json",
    ] {
        write_private(
            &raw_evidence.join(file),
            &fs::read(root.join(file)).unwrap(),
        );
    }
    write_private(
        &raw_evidence.join("reference-closure.json"),
        &fs::read(
            issuer
                .root
                .join("reference-closure/grade-closure-receipt.json"),
        )
        .unwrap(),
    );
    for (phase, roles) in [
        ("preassessment", GRADERS.as_slice()),
        ("answer", &["R1", "R2"]),
    ] {
        for role in roles {
            for name in ["outputs", "submission"] {
                let file = format!("{phase}-{role}-{name}.json");
                write_private(
                    &raw_evidence.join(&file),
                    &fs::read(root.join(&file)).unwrap(),
                );
            }
        }
    }
    let projection_file = publish(&evidence, "retained-projection.json", &projection);
    let evaluation_file = publish(&evidence, "evaluation.json", &verified);
    publish(
        &evidence,
        "verification.json",
        &json!({
            "schema":"slopsearx-o08-native-profile2-proof/1","stage_uuid":issuer.stage(),
            "source_revision":issuer.config["source_revision"],"binary_sha256":issuer.executable_pin,
            "wire_before_sha256":sha256(&before),"wire_after_sha256":sha256(&after),
            "changed_order_refused":true,"shortened_scope_refused":true,"switched_grader_authority_refused":true,
            "resigned_swapped_answer_refused":true,
            "projection_sha256":projection_file["sha256"],"evaluation_sha256":evaluation_file["sha256"],
            "resource_settlement":"not-established",
        }),
    );
}
