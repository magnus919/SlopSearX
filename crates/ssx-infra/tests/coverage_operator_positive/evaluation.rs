//! Independent signed synthetic evaluation and finalization through the real CLI.
use super::*;
use aws_lc_rs::{
    rand::SystemRandom,
    signature::{Ed25519KeyPair, KeyPair},
};
use base64::{Engine, prelude::BASE64_STANDARD};
use std::process::Output;

#[path = "../../src/bin/ssx-coverage-evidence/evaluation/exact.rs"]
mod exact;

const METHOD: &str = "input-corrected-method-materials";

fn secret_key() -> Ed25519KeyPair {
    let document = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
    Ed25519KeyPair::from_pkcs8(document.as_ref()).unwrap()
}

fn pin(path: &Path, raw: &[u8]) -> Value {
    json!({"path":path,"sha256":write_private(path,raw)})
}

fn record(directory: &Path, name: &str, value: &Value) -> Value {
    pin(&directory.join(name), &canonical(value))
}

fn closure(phase: &str, stage: &Value, hash: &str) -> Value {
    json!({"schema":"coverage-grade-closure-receipt/1","phase":phase,"stage_uuid":stage,
        "status":"complete","semantic_grade":false,"quality_credit":false,
        "closed_outputs_sha256":hash,"closed_source_outputs_sha256":null,
        "submissions":[{"fixture":"independent sealed synthetic assessment"}]})
}

#[derive(Clone, Copy)]
enum Case {
    Complete,
    Failure,
    Unknown,
    Placeholder,
    SubstitutedOrigin,
    ShortenedFacets,
    RetainedNative,
    SubstitutedNativeProjection,
}

struct Fixture {
    checkout: PathBuf,
    locked_build: PathBuf,
    stage_source: Value,
    evidence: PathBuf,
    key: Ed25519KeyPair,
    public_key: Value,
    material: Value,
    oracle: Value,
}

impl Fixture {
    fn new(scratch: &Path) -> Self {
        let checkout = repository_root();
        let retained = PathBuf::from(std::env::var_os("SSX_O07_EVIDENCE").unwrap());
        let stage_source = json_at(&retained.join("O08-selector-evidence/accepted/source.json"));
        let locked_build = PathBuf::from(std::env::var_os("SSX_O08_LOCKED_BUILD").unwrap());
        let method = checkout
            .join("docs/experiments/evidence/coverage-first-study")
            .join(METHOD);
        let material = json_at(&method.join("material-lock.json"));
        let oracle = exact::decode(
            &fs::read(checkout.join("docs/rust-rewrite/o08/gate-oracle-v1.json")).unwrap(),
        )
        .unwrap();
        let key = secret_key();
        let public_key = pin(&scratch.join("issuer-key.bin"), key.public_key().as_ref());
        Self {
            checkout,
            locked_build,
            stage_source,
            evidence: retained,
            key,
            public_key,
            material,
            oracle,
        }
    }

    fn signed(&self, directory: &Path, label: &str, manifest: &Value) -> Value {
        let payload = canonical(manifest);
        let signature = self.key.sign(&payload);
        record(
            directory,
            label,
            &json!({"schema":"slopsearx-o08-signed-document/1",
            "payload":BASE64_STANDARD.encode(payload),"signature":BASE64_STANDARD.encode(signature.as_ref())}),
        )
    }

    fn invoke(&self, verb: &str, manifest: &Value) -> Output {
        Command::new(env!("CARGO_BIN_EXE_ssx-coverage-evidence"))
            .env_clear()
            .arg(verb)
            .arg("--manifest")
            .arg(manifest["path"].as_str().unwrap())
            .arg("--manifest-sha256")
            .arg(manifest["sha256"].as_str().unwrap())
            .arg("--issuer-key")
            .arg(self.public_key["path"].as_str().unwrap())
            .arg("--issuer-key-sha256")
            .arg(self.public_key["sha256"].as_str().unwrap())
            .output()
            .unwrap()
    }

    fn prepare(&self, directory: &Path, case: Case) -> (Value, Value, Value) {
        private_tree(directory);
        let mut inputs = self.oracle["input"].clone();
        match case {
            Case::Failure => {
                inputs["resource_evidence"]["acquisition_engine_calls"]["brave"] = json!(1)
            }
            Case::Unknown => {
                inputs["resource_evidence"]["acquisition_engine_calls"]
                    .as_object_mut()
                    .unwrap()
                    .remove("brave");
            }
            Case::ShortenedFacets => {
                inputs["answer_outputs"]["answers"]["D27-R01"]["candidate"]["R1"]["tasks"][0]["arms"][0]
                    ["facet_assessments"].as_array_mut().unwrap().truncate(1);
            }
            Case::SubstitutedNativeProjection => {
                inputs["selector"]["research_orders"]["D27-R01"]["w0"]
                    .as_array_mut()
                    .unwrap()
                    .swap(0, 1);
                inputs["selector"]["operation_rows"]
                    .as_array_mut()
                    .unwrap()
                    .swap(0, 1);
                inputs["stability_orders"] = json!({});
                inputs["navigation_observations"] = json!({});
            }
            _ => {}
        }
        let native_terminal = matches!(
            case,
            Case::RetainedNative | Case::SubstitutedNativeProjection
        )
        .then(|| {
            let path = self.evidence.join("selector-terminal.json");
            let raw = fs::read(&path).unwrap();
            let terminal = exact::decode(&raw).unwrap();
            inputs["source_stage_uuid"] = terminal["stage_uuid"].clone();
            inputs["selector"]["stage_uuid"] = terminal["stage_uuid"].clone();
            let terminal_pin = sha256(&raw);
            inputs["selector"]["terminal_inventory_sha256"] = json!(terminal_pin);
            json!({"path":path,"sha256":terminal_pin})
        });
        let packet = inputs["packet_stage_uuid"].clone();
        let stage = inputs["source_stage_uuid"].clone();
        let reference_hash = if matches!(case, Case::Placeholder) {
            sha256(b"O07 synthetic preassessment")
        } else {
            sha256(&canonical(&inputs["reference_outputs"]))
        };
        let reference = record(
            directory,
            "reference.json",
            &closure("preassessment", &packet, &reference_hash),
        );
        inputs["selector"]["reference_grade_receipt_sha256"] = reference["sha256"].clone();
        inputs["reference_grade_receipt_sha256"] = reference["sha256"].clone();
        inputs["answer_outputs"]["preassessment_receipt_sha256"] = reference["sha256"].clone();
        let answer = record(
            directory,
            "answer.json",
            &closure(
                "answer",
                &packet,
                &sha256(&canonical(&inputs["answer_outputs"])),
            ),
        );
        inputs["answer_grade_receipt_sha256"] = answer["sha256"].clone();
        let inputs_pin = record(directory, "evaluation-inputs.json", &inputs);
        let revision = &self.stage_source["git_commit"];
        let source_closure = &self.stage_source["tree_sha256"];
        let binary = &self.stage_source["binary"]["sha256"];
        let lock_hash = sha256(
            &fs::read(
                self.checkout
                    .join("docs/experiments/evidence/coverage-first-study")
                    .join(METHOD)
                    .join("material-lock.json"),
            )
            .unwrap(),
        );
        let config = record(
            directory,
            "evaluation-config.json",
            &json!({
                "schema":"slopsearx-o08-evaluation-config/1","stage_uuid":stage,"packet_stage_uuid":packet,
                "stage_kind":"development","source_revision":revision,"material_lock_sha256":lock_hash,
                "protocol_sha256":self.material["protocol_sha256"],"cohorts_sha256":self.material["cohorts_sha256"],
                "companion_registered":true,
            }),
        );
        let origin = record(
            directory,
            "origin.json",
            &json!({"schema":"slopsearx-o08-synthetic-evaluation-origin/1",
            "source_revision":revision,"stage_uuid":if matches!(case,Case::SubstitutedOrigin){&packet}else{&stage},
            "packet_stage_uuid":packet,"configuration_sha256":config["sha256"],"executable_sha256":binary,
            "reference_grade_receipt_sha256":reference["sha256"],"answer_grade_receipt_sha256":answer["sha256"],
            "quality_credit":false,"provider_calls":0}),
        );
        let mut observations = inputs["resource_evidence"].clone();
        let lower = observations
            .as_object_mut()
            .unwrap()
            .remove("stage_elapsed_seconds")
            .unwrap();
        let binding =
            sha256(b"synthetic evaluation origin and independently retained closing time");
        let provenance = json!({"selector_source_closure_sha256":source_closure,"measurement":"synthetic-reference"});
        let collector = json!({"schema":"coverage-resource-evidence/1","stage_uuid":stage,
            "observations":observations,"provenance":provenance});
        let resource = record(
            directory,
            "resource-evidence.json",
            &json!({
                "schema":"coverage-resource-evidence/2","stage_uuid":stage,"source_revision":revision,
                "protocol_sha256":self.material["protocol_sha256"],"cohorts_sha256":self.material["cohorts_sha256"],
                "observations":observations,"provenance":provenance,"collector_receipt_sha256":sha256(&canonical(&collector)),
            }),
        );
        let pending = record(
            directory,
            "stage-pending-time.json",
            &json!({
                "schema":"coverage-stage-pending-time/1","stage_uuid":stage,"source_revision":revision,
                "protocol_sha256":self.material["protocol_sha256"],"cohorts_sha256":self.material["cohorts_sha256"],
                "preacquisition_binding_sha256":binding,"pending_elapsed_seconds":lower,
                "stage_started_monotonic":100.0,"observed_monotonic":100.0+lower.as_f64().unwrap(),"stage_deadline_seconds":28800.0,
            }),
        );
        let origin_kind = if let Some(terminal) = native_terminal {
            json!({"kind":"native_operator","selector_terminal":terminal})
        } else {
            json!({"kind":"synthetic_fixture","binding":origin})
        };
        let origin_pin = match origin_kind["kind"].as_str() {
            Some("native_operator") => &origin_kind["selector_terminal"]["sha256"],
            _ => &origin_kind["binding"]["sha256"],
        };
        let gate_input = record(
            directory,
            "gate-input-manifest.json",
            &json!({
                "stage_uuid":stage,"scope":"mixed-workload-only","protocol_sha256":self.material["protocol_sha256"],
                "cohorts_sha256":self.material["cohorts_sha256"],"band_companion_sha256":self.material["band_companion_sha256"],
                "source_closure_sha256":source_closure,"origin_sha256":origin_pin,"evaluation_inputs_sha256":inputs_pin["sha256"],
                "resource_evidence":inputs["resource_evidence"],"pending_time_receipt_sha256":pending["sha256"],
                "resource_evidence_receipt_sha256":resource["sha256"],
            }),
        );
        let manifest = json!({
            "schema":"slopsearx-o08-evaluation-reservation/1","provider_class":"synthetic-evaluation",
            "stage_kind":"development","stage_uuid":stage,"packet_stage_uuid":packet,"source_revision":revision,
            "source_closure_sha256":source_closure,"material_set":METHOD,"companion_registered":true,
            "checkout":self.checkout,"executable":BINARY,
            "locked_build":{"path":self.locked_build,"sha256":sha256(&fs::read(&self.locked_build).unwrap())},
            "configuration":config,"origin":origin_kind,"evaluation_input":inputs_pin,
            "gate_input":gate_input,"reference_closure":reference,"answer_closure":answer,"closeout":null
        });
        (manifest, resource, pending)
    }

    fn finalize(
        &self,
        directory: &Path,
        mut manifest: Value,
        resource: Value,
        pending: Value,
        report: &Value,
        late: bool,
    ) -> Output {
        let gate = record(
            directory,
            "gate-calculation-receipt.json",
            &report["gate_receipt"],
        );
        let pending_document = json_at(Path::new(pending["path"].as_str().unwrap()));
        let inventory = record(
            directory,
            "inventory.json",
            &json!({
                "stage_uuid":manifest["stage_uuid"],"stage_kind":"development","source_revision":manifest["source_revision"],
                "protocol_sha256":self.material["protocol_sha256"],"cohorts_sha256":self.material["cohorts_sha256"],
                "preacquisition_binding_sha256":pending_document["preacquisition_binding_sha256"],"scope":"mixed-workload-only",
                "status":"pending-independent-closeout","terminal_reason":null,"gate_result_authoritative":false,
                "stage_started_monotonic":100.0,"stage_deadline_seconds":28800.0,
                "pending_elapsed_seconds":pending_document["pending_elapsed_seconds"],"pending_elapsed_meaning":"lower-bound-only",
                "pending_time_receipt_file":"stage-pending-time.json","pending_time_receipt_sha256":pending["sha256"],
                "gate_input_manifest_file":"gate-input-manifest.json","gate_input_manifest_sha256":manifest["gate_input"]["sha256"],
                "gate_calculation_receipt_file":"gate-calculation-receipt.json","gate_calculation_receipt_sha256":gate["sha256"],
                "resource_evidence_receipt_file":"resource-evidence.json","resource_evidence_receipt_sha256":resource["sha256"],
                "gate_scope":"mixed-workload-only","gate_status":"pass","thresholds_sha256":report["gate_receipt"]["threshold_sha256"],
                "gate_metrics":report["metrics"],"band_companion_sha256":self.material["band_companion_sha256"],
                "band_companion_status":"pass","release_qualification_status":"pass",
            }),
        );
        fs::File::open(directory).unwrap().sync_all().unwrap();
        let elapsed = if late { 28_800.0 } else { 101.25 };
        let closeout = record(
            directory,
            "stage-closeout.json",
            &json!({
                "schema":"coverage-stage-closeout/2","stage_uuid":manifest["stage_uuid"],"stage_kind":"development",
                "source_revision":manifest["source_revision"],"protocol_sha256":self.material["protocol_sha256"],
                "cohorts_sha256":self.material["cohorts_sha256"],"preacquisition_binding_sha256":pending_document["preacquisition_binding_sha256"],
                "final_inventory_sha256":inventory["sha256"],"final_inventory_status":"pending-independent-closeout",
                "final_inventory_terminal_reason":null,"stage_started_monotonic":100.0,
                "observed_after_final_inventory_fsync_monotonic":100.0+elapsed,"stage_elapsed_seconds":elapsed,
                "stage_deadline_seconds":28800.0,
                "measurement_basis":"stage start through final decision inventory file and directory fsync; closeout receipt fsync excluded",
            }),
        );
        manifest["closeout"] = json!({"inventory":inventory,"closeout":closeout,"pending_time":pending,
            "gate_input":manifest["gate_input"],"gate":gate,"resource_evidence":resource});
        self.invoke(
            "finalize-evaluation",
            &self.signed(directory, "finalize-signed.json", &manifest),
        )
    }
}

fn accepted(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    exact::decode(&output.stdout).unwrap()
}
fn refused(output: Output, reason: &str) {
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success() && output.stdout.is_empty() && error.contains(reason),
        "{output:?}"
    );
}

#[test]
#[ignore = "requires the hosted disposable Linux network and measured read-only native binaries"]
fn signed_evaluation_and_finalization_match_original_oracle_in_isolation() {
    assert_private_network();
    let scratch = Scratch::new();
    fs::set_permissions(&scratch.0, fs::Permissions::from_mode(0o700)).unwrap();
    let fixture = Fixture::new(&scratch.0);
    for (label, case, status, counter) in [
        ("complete", Case::Complete, "pass", json!(true)),
        ("known-failure", Case::Failure, "fail", json!(false)),
        (
            "missing-observation",
            Case::Unknown,
            "inconclusive",
            Value::Null,
        ),
    ] {
        let directory = scratch.0.join(label);
        let (manifest, resource, pending) = fixture.prepare(&directory, case);
        let report = accepted(fixture.invoke(
            "evaluate-stage",
            &fixture.signed(&directory, "evaluate-signed.json", &manifest),
        ));
        assert_eq!(report["gate_receipt"]["status"], status);
        assert_eq!(
            report["gate_receipt"]["gates"]["resource_and_terminal_guards"],
            counter
        );
        assert_eq!(report["issuer_authenticated"], true);
        assert_eq!(report["production_authority"], false);
        if label == "complete" {
            assert_eq!(
                report["gate_receipt"]["gates"],
                fixture.oracle["expected"]["gates"]
            );
            assert_eq!(
                report["gate_receipt"]["band_companion_gates"],
                fixture.oracle["expected"]["companion_gates"]
            );
            let result =
                accepted(fixture.finalize(&directory, manifest, resource, pending, &report, false));
            assert_eq!(
                result["independent_finalization"]["eligible_for_independent_decision"],
                true
            );
            assert_eq!(
                result["independent_finalization"]["product_authorized"],
                false
            );
            record(
                &fixture.evidence,
                "O08-synthetic-finalization.json",
                &result,
            );
            let retained = fixture.evidence.join("O08-evaluation-case-files");
            private_tree(&retained);
            for file in [
                "reference.json",
                "answer.json",
                "evaluation-inputs.json",
                "evaluation-config.json",
                "origin.json",
                "resource-evidence.json",
                "stage-pending-time.json",
                "gate-input-manifest.json",
                "evaluate-signed.json",
                "gate-calculation-receipt.json",
                "inventory.json",
                "stage-closeout.json",
                "finalize-signed.json",
            ] {
                write_private(
                    &retained.join(file),
                    &fs::read(directory.join(file)).unwrap(),
                );
            }
            write_private(
                &retained.join("issuer-key.bin"),
                fixture.key.public_key().as_ref(),
            );
        }
    }
    let directory = scratch.0.join("deadline-equality");
    let (manifest, resource, pending) = fixture.prepare(&directory, Case::Complete);
    let report = accepted(fixture.invoke(
        "evaluate-stage",
        &fixture.signed(&directory, "evaluate-signed.json", &manifest),
    ));
    refused(
        fixture.finalize(&directory, manifest, resource, pending, &report, true),
        "deadline reached",
    );
    for (label, case, reason) in [
        (
            "substituted-origin",
            Case::SubstitutedOrigin,
            "synthetic evaluation origin",
        ),
        (
            "preassessment-placeholder",
            Case::Placeholder,
            "sealed grade closure",
        ),
        (
            "shortened-facets",
            Case::ShortenedFacets,
            "exact synthetic evaluation oracle: answer_outputs",
        ),
        (
            "retained-native",
            Case::RetainedNative,
            "native operator scoring is unavailable",
        ),
        (
            "substituted-native-projection",
            Case::SubstitutedNativeProjection,
            "native operator scoring is unavailable",
        ),
    ] {
        let directory = scratch.0.join(label);
        let (manifest, _, _) = fixture.prepare(&directory, case);
        refused(
            fixture.invoke(
                "evaluate-stage",
                &fixture.signed(&directory, "evaluate-signed.json", &manifest),
            ),
            reason,
        );
    }
    record(
        &fixture.evidence,
        "O08-evaluation-cases.json",
        &json!({
            "schema":"slopsearx-o08-synthetic-evaluation-proof/1","source_revision":fixture.stage_source["git_commit"],
            "binary_sha256":fixture.stage_source["binary"]["sha256"],"status":"passed","production_authority":false,
            "all_nine_gates_recomputed":true,"known_failure":true,"unknown_observation":true,"independent_closeout":true,
            "exact_deadline_refused":true,"substituted_origin_refused":true,"placeholder_refused":true,
            "shortened_facets_refused":true,"retained_native_refused":true,"substituted_native_projection_refused":true,
            "non_loopback_ipv4_denied":true,"non_loopback_ipv6_denied":true,
        }),
    );
}
