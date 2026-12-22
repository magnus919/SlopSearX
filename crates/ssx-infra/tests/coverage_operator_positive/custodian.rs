//! Independent test peer for the normal file-based authority exchange.

use super::*;

pub(super) const SCOPES: &[&str] = &[
    "acquisition",
    "late-registration",
    "source-capture",
    "reference-closure",
    "selector",
    "answer-execution",
];

pub(super) struct FixtureCustodian {
    pub(super) o08_evidence: Option<PathBuf>,
    pub(super) config: Value,
    pub(super) config_path: PathBuf,
    pub(super) artifacts: BTreeMap<String, PathBuf>,
    pub(super) root: PathBuf,
    pub(super) output: PathBuf,
    pub(super) wire: PathBuf,
    pub(super) clock: Vec<u8>,
    pub(super) manifest: PathBuf,
    pub(super) plan: PathBuf,
    pub(super) executable_pin: String,
    pub(super) config_pin: String,
    pub(super) active: Option<Value>,
    pub(super) controller: Option<frozen_settlement::Controller>,
    pub(super) reference_grade: Option<frozen_grading::ReferenceGrade>,
}

impl FixtureCustodian {
    pub(super) fn stage(&self) -> &str {
        self.config["stage_uuid"].as_str().unwrap()
    }

    pub(super) fn root_for(&self, name: &str) -> PathBuf {
        PathBuf::from(self.config["directories"][name].as_str().unwrap())
    }

    pub(super) fn stage_root(&self) -> PathBuf {
        self.root_for("stage_inventory").join(self.stage())
    }

    fn original(&self, name: &str) -> Vec<u8> {
        fs::read(&self.artifacts[name]).unwrap()
    }

    fn reply(&self, scope: &str, request: &[u8], files: BTreeMap<&str, String>) {
        let directory = self.root.join(scope);
        let mut bytes = canonical(&json!({
            "schema":"coverage-native-operator-response/1",
            "scope":scope,"stage_uuid":self.stage(),"request_sha256":sha256(request),
            "artifacts":files,
        }));
        bytes.push(b'\n');
        let pin = write_private(&directory.join("response.json"), &bytes);
        let ready = directory.join("response.pending");
        write_private(&ready, format!("{pin}\n").as_bytes());
        fs::rename(ready, directory.join("response.sha256")).unwrap();
    }

    pub(super) fn scopes(&self) -> &'static [&'static str] {
        if self.config["saved_origin"].is_object() {
            &[
                "saved-corpus-import",
                "late-registration",
                "reference-closure",
                "selector",
                "answer-execution",
            ]
        } else {
            SCOPES
        }
    }

    pub(super) fn respond_to_all(&mut self, child: &mut Child, stderr: &Path) {
        let directory = self.stage_root().join("authority-requests");
        let approved = if self
            .controller
            .as_ref()
            .is_some_and(|run| !run.case.complete())
        {
            &SCOPES[..3]
        } else {
            self.scopes()
        };
        for scope in approved {
            let request_path = directory.join(format!("{scope}.request.json"));
            let deadline = Instant::now() + Duration::from_secs(300);
            let bytes = loop {
                if let Ok(bytes) = fs::read(&request_path) {
                    break bytes;
                }
                if child.try_wait().unwrap().is_some() || Instant::now() >= deadline {
                    if let Some(controller) = &self.controller {
                        panic!(
                            "{}",
                            frozen_settlement::failure_message(
                                &controller.bundle,
                                &format!("no {scope} request"),
                            )
                        );
                    }
                    panic!(
                        "no {scope} request: {}",
                        fs::read_to_string(stderr).unwrap()
                    );
                }
                std::thread::sleep(Duration::from_millis(20));
            };
            let request: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(request["schema"], "coverage-native-operator-request/1");
            assert_eq!(request["scope"], *scope);
            assert_eq!(request["stage_uuid"], self.stage());
            assert_eq!(request["source_revision"], self.config["source_revision"]);
            assert_eq!(request["config_sha256"], self.config_pin);
            assert_eq!(request["executable_sha256"], self.executable_pin);
            assert_eq!(request["clock_sha256"], sha256(&self.clock));
            let raw_dir = self.root.join(scope);
            private_tree(&raw_dir);
            let bindings = &request["bindings"];
            let files = match *scope {
                "acquisition" => self.acquisition(&raw_dir, bindings),
                "saved-corpus-import" => self.saved_permit(&raw_dir, bindings),
                "late-registration" => self.late_registration(&raw_dir, bindings),
                "source-capture" => self.capture(&raw_dir, bindings),
                "reference-closure" => self.reference(&raw_dir, bindings),
                "selector" => self.selector(&raw_dir, bindings),
                "answer-execution" => self.answer(&raw_dir, bindings),
                _ => unreachable!(),
            };
            self.reply(scope, &bytes, files.clone());
            let stage = self.stage().to_owned();
            if let Some(controller) = self.controller.as_mut() {
                controller.approve(&raw_dir, scope, &stage, &bytes, files);
            }
        }
    }

    fn saved_permit(&self, dir: &Path, bindings: &Value) -> BTreeMap<&'static str, String> {
        let expected = json!({
            "stage_uuid":self.stage(), "packet_stage_uuid":self.config["packet_stage_uuid"],
            "source_revision":self.config["source_revision"],
            "source_closure_sha256":sha256(&self.original("qualified_source_closure")),
            "protocol_sha256":sha256(&self.original("protocol")),
            "cohorts_sha256":sha256(&self.original("cohorts")),
            "candidate_identity_sha256":sha256(&self.original("candidate_identity")),
            "candidate_endpoint_sha256":sha256(self.config["candidate_base_url"].as_str().unwrap().as_bytes()),
            "origin_package_sha256":self.config["saved_origin"]["expected_package_sha256"],
        });
        assert_eq!(
            bindings,
            &json!({"pool_input_mode":"saved-corpus/1","permit_bindings":expected})
        );
        let permit = canonical(&json!({
            "schema":"coverage-operator-authority-receipt/1","scope":"saved-corpus-import","decision":"allow",
            "bindings":expected,
        }));
        BTreeMap::from([(
            "permit.json",
            write_private(&dir.join("permit.json"), &permit),
        )])
    }

    fn check_origin(&self, bindings: &Value) {
        let (name, path) = if self.config["saved_origin"].is_object() {
            assert_eq!(bindings["pool_input_mode"], "saved-corpus/1");
            (
                "import_receipt_sha256",
                self.output.join("saved-corpus-import/import-receipt.json"),
            )
        } else if self.config["native_frozen_collection"].is_object() {
            assert!(bindings.get("pool_input_mode").is_none());
            (
                "frozen_pool_evidence_sha256",
                self.stage_root()
                    .join("collection/frozen-pool-evidence.json"),
            )
        } else {
            assert_eq!(bindings["pool_input_mode"], "live-acquisition/1");
            (
                "acquisition_execution_sha256",
                self.output
                    .join("live-acquisition-inputs/acquisition-execution.json"),
            )
        };
        assert_eq!(bindings[name], sha256(&fs::read(path).unwrap()));
    }

    fn acquisition(&self, dir: &Path, bindings: &Value) -> BTreeMap<&'static str, String> {
        let manifest = fs::read(&self.manifest).unwrap();
        let manifest_document: Value = serde_json::from_slice(&manifest).unwrap();
        if !self.config["native_frozen_collection"].is_object() {
            let mut expected = json!({
                "stage_manifest_sha256":sha256(&manifest),
                "stage_uuid":self.stage(),"source_revision":self.config["source_revision"],
                "source_closure_sha256":manifest_document["source_closure_sha256"],
                "protocol_sha256":manifest_document["protocol_sha256"],
                "cohorts_sha256":manifest_document["cohorts_sha256"],
                "input_manifest_sha256":manifest_document["input_manifest_sha256"],
                "acquisition_plan_sha256":sha256(&fs::read(&self.plan).unwrap()),
            });
            if let Some(profile) = manifest_document.get("execution_profile") {
                expected["execution_profile"] = profile.clone();
            }
            assert_eq!(
                bindings,
                &json!({"pool_input_mode":"live-acquisition/1","permit_bindings":expected})
            );
            let permit = canonical(&json!({
                "schema":"coverage-operator-authority-receipt/1","scope":"source-acquisition",
                "decision":"allow","bindings":expected,
            }));
            return BTreeMap::from([(
                "permit.json",
                write_private(&dir.join("permit.json"), &permit),
            )]);
        }

        let manifest_pin = write_private(&dir.join("acquisition-manifest.json"), &manifest);
        let plan_pin = write_private(
            &dir.join("acquisition-plan.json"),
            &fs::read(&self.plan).unwrap(),
        );
        let clock_pin = write_private(&dir.join("clock.json"), &self.clock);
        let candidate_pin = sha256(&self.original("candidate_identity"));
        let endpoint_pin = sha256(
            self.config["candidate_base_url"]
                .as_str()
                .unwrap()
                .as_bytes(),
        );
        assert_eq!(bindings["acquisition_manifest_sha256"], manifest_pin);
        assert_eq!(bindings["acquisition_plan_sha256"], plan_pin);
        assert_eq!(bindings["candidate_identity_sha256"], candidate_pin);
        let permit = canonical(&json!({
            "schema":"coverage-operator-authority-receipt/1","scope":"frozen-pool-collection","decision":"allow",
            "bindings":{
                "stage_kind":"development","stage_uuid":self.stage(),
                "source_revision":self.config["source_revision"],"pool_input_mode":"frozen-pool/1",
                "source_closure_sha256":manifest_document["source_closure_sha256"],
                "protocol_sha256":manifest_document["protocol_sha256"],
                "cohorts_sha256":manifest_document["cohorts_sha256"],
                "input_manifest_sha256":manifest_document["input_manifest_sha256"],
                "acquisition_plan_sha256":plan_pin,"legacy_manifest_sha256":manifest_pin,
                "stage_clock_sha256":clock_pin,"candidate_identity_sha256":candidate_pin,
                "candidate_endpoint_sha256":endpoint_pin,
            },
        }));
        let permit_pin = write_private(&dir.join("permit.json"), &permit);
        let mut descriptor = canonical(&json!({
            "schema":"coverage-native-frozen-acquisition-admission/1",
            "stage_manifest_sha256":manifest_pin,"acquisition_plan_sha256":plan_pin,
            "stage_clock_sha256":clock_pin,"permit_sha256":permit_pin,
            "candidate_identity_sha256":candidate_pin,"candidate_endpoint_sha256":endpoint_pin,
            "producer_executable_sha256":self.executable_pin,
        }));
        descriptor.push(b'\n');
        BTreeMap::from([(
            "descriptor.json",
            write_private(&dir.join("descriptor.json"), &descriptor),
        )])
    }

    fn late_registration(
        &mut self,
        dir: &Path,
        bindings: &Value,
    ) -> BTreeMap<&'static str, String> {
        let initial = self.original("initial_registration");
        assert_eq!(bindings["initial_registration_sha256"], sha256(&initial));
        self.check_origin(bindings);
        let mut registration: Value = serde_json::from_slice(&initial).unwrap();
        for (pin, file, field) in [
            (
                "task_input_manifest",
                "task-input-manifest.json",
                "task_input_manifest_sha256",
            ),
            (
                "source_capture_manifest",
                "source-capture-manifest.json",
                "source_capture_manifest_sha256",
            ),
        ] {
            let digest = sha256(&fs::read(self.output.join(file)).unwrap());
            assert_eq!(bindings[field], digest);
            registration["pins"][pin] = json!(digest);
        }
        let pin = write_private(
            &dir.join("registration-1.receipt"),
            &canonical(&registration),
        );
        self.active = Some(registration);
        BTreeMap::from([("registration-1.receipt", pin)])
    }

    pub(super) fn active(&self) -> &Value {
        self.active.as_ref().unwrap()
    }

    fn capture(&self, dir: &Path, bindings: &Value) -> BTreeMap<&'static str, String> {
        let manifest = self.output.join("source-capture-manifest.json");
        let manifest_pin = sha256(&fs::read(&manifest).unwrap());
        let protocol_pin = sha256(&self.original("protocol"));
        let identity = json_at(&self.artifacts["candidate_identity"]);
        assert_eq!(
            bindings["active_registration_sha256"],
            sha256(&canonical(self.active()))
        );
        assert_eq!(bindings["source_capture_manifest_sha256"], manifest_pin);
        assert_eq!(bindings["protocol_sha256"], protocol_pin);
        let schedule = accepted_process(
            Command::new(BINARY)
                .arg("prepare-source-capture")
                .arg(&manifest)
                .arg(&manifest_pin)
                .arg(&self.artifacts["protocol"])
                .arg(&protocol_pin),
            "compile independent capture schedule",
        );
        let operations = schedule["operations"].as_array().unwrap();
        let invoked = operations
            .iter()
            .filter(|op| op["request"].is_object())
            .collect::<Vec<_>>();
        assert_eq!(schedule["reserved_scrape_calls"], invoked.len());
        assert!(!invoked.is_empty());
        write_private(
            &self.wire.join("capture-wire.json"),
            &canonical(&json!(invoked)),
        );
        let source = Command::new(BINARY)
            .arg("source-capture-source-sha256")
            .output()
            .unwrap();
        assert!(source.status.success());
        assert_eq!(
            bindings["source_capture_producer_sha256"],
            std::str::from_utf8(&source.stdout).unwrap().trim()
        );
        let capture_transport =
            repository_root().join("crates/ssx-infra/src/bin/ssx-coverage-replay/capture_http.rs");
        assert_eq!(
            bindings["source_capture_transport_sha256"],
            sha256(&fs::read(capture_transport).unwrap())
        );
        let ca_pin = sha256(&fs::read(self.wire.join("ca.pem")).unwrap());
        assert_eq!(bindings["capture_ca_bundle_sha256"], ca_pin);
        let permit = canonical(&json!({
            "schema":"coverage-operator-authority-receipt/1","decision":"allow","scope":"source-capture",
            "bindings":{
                "stage_uuid":self.stage(),"source_revision":self.config["source_revision"],
                "protocol_sha256":protocol_pin,"cohorts_sha256":schedule["cohorts_sha256"],
                "manifest_sha256":manifest_pin,
                "candidate_identity_sha256":schedule["candidate_identity_sha256"],
                "candidate_endpoint_sha256":schedule["candidate_endpoint_sha256"],
                "source_count":operations.len(),"max_owned_calls":641,"max_health_calls":1,"max_scrape_calls":640,
                "timeout_seconds":30,"response_bytes":2_000_000,"source_context_characters":8_000,
                "ca_bundle_sha256":ca_pin,
            },
        }));
        let qualification = canonical(&json!({
            "schema":"coverage-operator-authority-receipt/1","decision":"allow","scope":"protected-source-capture",
            "bindings":{
                "stage_uuid":self.stage(),"source_revision":self.config["source_revision"],
                "protocol_sha256":protocol_pin,"candidate_endpoint_scheme":"https",
                "candidate_identity_sha256":schedule["candidate_identity_sha256"],
                "candidate_endpoint_sha256":schedule["candidate_endpoint_sha256"],
                "candidate_runtime_revision":identity["runtime"]["revision"],
                "capture_module_sha256":bindings["source_capture_producer_sha256"],"ca_bundle_sha256":ca_pin,
            },
            "evidence":{
                "grok_image_digest":format!("sha256:{}",sha256(b"O07 synthetic image")),
                "grok_config_sha256":sha256(b"O07 synthetic config"),
                "protected_profile_sha256":sha256(b"O07 synthetic protected profile"),
                "full_boundary_evidence_sha256":sha256(b"O07 synthetic boundary fixture"),
            },
        }));
        let qualification_pin = write_private(&dir.join("qualification.json"), &qualification);
        let permit_pin = write_private(&dir.join("permit.json"), &permit);
        let clock_pin = write_private(&dir.join("clock.json"), &self.clock);
        let descriptor = canonical(&json!({
            "schema":"slopsearx-source-capture-admission/1",
            "manifest_sha256":manifest_pin,"protocol_sha256":protocol_pin,
            "qualification_sha256":qualification_pin,"permit_sha256":permit_pin,"clock_sha256":clock_pin,
        }));
        BTreeMap::from([
            (
                "descriptor.json",
                write_private(&dir.join("descriptor.json"), &descriptor),
            ),
            ("qualification.json", qualification_pin),
        ])
    }

    fn reference(&mut self, dir: &Path, bindings: &Value) -> BTreeMap<&'static str, String> {
        let capture = self
            .root_for("capture_receipts")
            .join(self.stage())
            .join("inventory.json");
        assert_eq!(
            bindings["capture_inventory_sha256"],
            sha256(&fs::read(capture).unwrap())
        );
        let packet = self.config["packet_stage_uuid"].as_str().unwrap();
        assert_eq!(bindings["packet_stage_uuid"], packet);
        let grade_root = self
            .root_for("grader_handoff")
            .join("assessment-checkpoints")
            .join(packet)
            .join("closed");
        private_tree(&grade_root);
        let receipt = if self
            .controller
            .as_ref()
            .is_some_and(|run| run.case == frozen_settlement::Case::Grader)
        {
            let (receipt, grade) = frozen_grading::reference(self);
            assert!(self.reference_grade.replace(grade).is_none());
            receipt
        } else if self.o08_evidence.is_some() {
            native_evaluation::reference(self)
        } else {
            canonical(&json!({
            "schema":"coverage-grade-closure-receipt/1","phase":"preassessment","stage_uuid":packet,
            "status":"complete","submissions":[],"semantic_grade":false,"quality_credit":false,
            "closed_outputs_sha256":sha256(b"O07 synthetic preassessment"),
            "closed_source_outputs_sha256":sha256(b"O07 synthetic source preassessment"),
            }))
        };
        let pin = write_private(&grade_root.join("grade-closure-receipt.json"), &receipt);
        assert_eq!(
            write_private(&dir.join("grade-closure-receipt.json"), &receipt),
            pin
        );
        BTreeMap::from([("grade-closure-receipt.json", pin)])
    }

    fn derive_selector(&self, dir: &Path, bindings: &Value, active_pin: &str) -> Value {
        let acquisition = json_at(&self.output.join("phase-acquisition.json"));
        let (origin, lineage_field, archive_control) = if self.config["saved_origin"].is_object() {
            let permit = self.root.join("saved-corpus-import/permit.json");
            (
                json!({"pool_input_mode":"saved-corpus/1","import_permit":permit,
                    "import_permit_sha256":sha256(&fs::read(&permit).unwrap()),
                    "import_receipt_sha256":acquisition["import_receipt_sha256"]}),
                "import_receipt_sha256",
                self.root_for("capture_receipts")
                    .join(self.stage())
                    .join("import-receipt.json"),
            )
        } else if self.config["native_frozen_collection"].is_object() {
            (
                json!({"pool_input_mode":"frozen-pool/1",
                    "collection_admission_sha256":acquisition["admission_sha256"],
                    "collection_evidence_sha256":acquisition["frozen_pool_evidence_sha256"]}),
                "collection_evidence_sha256",
                self.stage_root()
                    .join("collection/frozen-pool-evidence.json"),
            )
        } else {
            let root = self.stage_root().join("acquisition");
            let terminal = json_at(&root.join("acquisition-execution.json"));
            (
                json!({"pool_input_mode":"live-acquisition/1",
                    "acquisition_execution_sha256":acquisition["acquisition_execution_sha256"]}),
                "acquisition_execution_sha256",
                root.join(terminal["operations"][0]["file"].as_str().unwrap()),
            )
        };
        let input = json!({
            "schema":"slopsearx-coverage-retained-selector-input/1",
            "stage_uuid":self.stage(),"source_revision":self.config["source_revision"],
            "active_registration_sha256":active_pin,"origin":origin,
        });
        let checkout = repository_root();
        let derivation = |name: &str, input: &Value| {
            let path = dir.join(format!("derive-{name}.json"));
            let pin = write_private(&path, &canonical(input));
            Command::new(BINARY)
                .env_clear()
                .env("PATH", "/no-python-no-user-tools")
                .arg("derive-registered-selector")
                .arg("--config")
                .arg(&self.config_path)
                .args(["--config-sha256", &self.config_pin, "--checkout"])
                .arg(&checkout)
                .arg("--retained-input")
                .arg(&path)
                .args(["--retained-input-sha256", &pin])
                .output()
                .unwrap()
        };
        let refuse = |output: Output, reason: Option<&str>| {
            assert!(!output.status.success());
            assert!(
                output.stdout.is_empty(),
                "failed derivation produced map output"
            );
            if let Some(reason) = reason {
                assert!(
                    String::from_utf8_lossy(&output.stderr).contains(reason),
                    "{output:?}"
                );
            }
        };

        let producer = self.output.join("selector-stage-inputs.json");
        let hidden = self.output.join("selector-stage-inputs.fixture-hidden");
        fs::rename(&producer, &hidden).unwrap();
        let derived = derivation("original", &input);
        fs::rename(&hidden, &producer).unwrap();
        assert!(
            derived.status.success(),
            "{}",
            String::from_utf8_lossy(&derived.stderr)
        );
        if let Some(evidence_root) = &self.o08_evidence {
            assert_eq!(origin["pool_input_mode"], "frozen-pool/1");
            evidence::check(
                self,
                evidence_root,
                &dir.join("derive-original.json"),
                active_pin,
                &derived.stdout,
            );
        }
        let derived: Value = serde_json::from_slice(&derived.stdout).unwrap();
        assert_eq!(
            derived["schema"],
            "slopsearx-coverage-registered-selector-derivation/1"
        );
        assert_eq!(derived["status"], "derived-awaiting-independent-admission");
        assert_eq!(
            derived["operation_input_map"],
            bindings["operation_input_map"]
        );
        assert_eq!(derived["active_registration_sha256"], active_pin);
        assert_eq!(derived["pool_input_mode"], origin["pool_input_mode"]);
        assert_eq!(derived["selector_dispatches"], 0);
        assert_eq!(derived["authority_created"], false);
        assert_eq!(derived["quality_credit"], false);

        let mut substituted_origin = input.clone();
        substituted_origin["origin"][lineage_field] = json!("0".repeat(64));
        refuse(derivation("substituted-origin", &substituted_origin), None);
        let removed = archive_control.with_extension("fixture-withheld");
        fs::rename(&archive_control, &removed).unwrap();
        let missing = derivation("missing-archive", &input);
        fs::rename(&removed, &archive_control).unwrap();
        refuse(missing, None);

        let active_path = self
            .root_for("operator_handoff")
            .join(self.stage())
            .join("late-registration/responses/registration-1.receipt");
        let original = fs::read(&active_path).unwrap();
        let mut active = self.active().clone();
        active["operation_ids"].as_array_mut().unwrap().swap(0, 1);
        let substituted = canonical(&active);
        let mut resealed_input = input.clone();
        resealed_input["active_registration_sha256"] = json!(sha256(&substituted));
        fs::write(&active_path, substituted).unwrap();
        let wrong_pin = derivation("substituted-registration", &input);
        let wrong_lineage = derivation("resealed-registration", &resealed_input);
        fs::write(&active_path, original).unwrap();
        refuse(wrong_pin, Some("digest or size invalid"));
        refuse(wrong_lineage, Some("late registration lineage"));

        if origin["pool_input_mode"] == "live-acquisition/1" {
            let terminal_path = self
                .stage_root()
                .join("acquisition/acquisition-execution.json");
            let original = fs::read(&terminal_path).unwrap();
            let mut terminal: Value = serde_json::from_slice(&original).unwrap();
            terminal["status"] = json!("inconclusive");
            let mut bytes = canonical(&terminal);
            bytes.push(b'\n');
            let mut resealed_input = input;
            resealed_input["origin"]["acquisition_execution_sha256"] = json!(sha256(&bytes));
            fs::write(&terminal_path, bytes).unwrap();
            let rejected = derivation("inconclusive-terminal", &resealed_input);
            fs::write(&terminal_path, original).unwrap();
            refuse(rejected, Some("does not bind a complete registered origin"));
        }

        write_private(
            &self.wire.join("selector-derivation.json"),
            &canonical(&derived),
        );
        let inputs = json_at(&producer);
        write_private(
            &self.wire.join("selector-oracle-input.json"),
            &canonical(&json!({
                "source_revision":derived["source_revision"],
                "registration":self.active(),
                "task_input_manifest_json":inputs["task_input_manifest_json"],
                "selector_inputs":inputs["operations"].as_array().unwrap().iter()
                    .map(|row| json!({"operation_id":row["operation_id"],"kind":row["kind"],"selector_input":row["selector_input"]}))
                    .collect::<Vec<_>>(),
            })),
        );
        derived
    }

    fn selector(&self, dir: &Path, bindings: &Value) -> BTreeMap<&'static str, String> {
        let active = self.active();
        let active_pin = sha256(&canonical(active));
        assert_eq!(bindings["active_registration_sha256"], active_pin);
        self.check_origin(bindings);
        let inputs_raw = fs::read(self.output.join("selector-stage-inputs.json")).unwrap();
        assert_eq!(
            bindings["selector_stage_inputs_sha256"],
            sha256(&inputs_raw)
        );
        let inputs: Value = serde_json::from_slice(&inputs_raw).unwrap();
        let derived = self.derive_selector(dir, bindings, &active_pin);
        let proposed = &derived["operation_input_map"];
        assert_eq!(
            proposed["snapshot_index_sha256"],
            inputs["snapshot_index_sha256"]
        );
        assert_eq!(
            proposed["acquisition_manifest_sha256"],
            inputs["stage_manifest_sha256"]
        );
        assert_eq!(
            proposed["task_input_manifest_sha256"],
            active["pins"]["task_input_manifest"]
        );
        let operations = proposed["operations"].as_array().unwrap();
        let ordered = operations
            .iter()
            .map(|row| row["operation_id"].clone())
            .collect::<Vec<_>>();
        assert_eq!(json!(ordered), active["operation_ids"]);
        let mut permits = Vec::new();
        for row in operations {
            let id = row["operation_id"].as_str().unwrap();
            let receipt = canonical(&json!({
                "schema":"coverage-jev-operation-permit/1","status":"verified-admitted",
                "stage_uuid":self.stage(),"source_revision":self.config["source_revision"],
                "operation_id":id,"parser_mode":row["parser_mode"],
                "protocol_sha256":active["pins"]["protocol"],"source_closure_sha256":active["pins"]["qualified_source_closure"],
                "operation_input_sha256":row["operation_input_sha256"],"request_body_sha256":row["request_body_sha256"],
            }));
            permits.push(json!({"operation_id":id,"receipt_sha256":sha256(&receipt),
                "receipt_json":String::from_utf8(receipt).unwrap()}));
        }
        write_private(
            &self.wire.join("selector-wire.json"),
            &canonical(&json!(operations)),
        );
        let checkout = repository_root();
        let source_hash = |relative: &str| sha256(&fs::read(checkout.join(relative)).unwrap());
        let neutral = "docs/experiments/evidence/coverage-first-study/draft-v2/selector-readiness-inputs.json";
        let map_document = canonical(&json!({
            "schema":"coverage-selector-input-map/2-registered","status":"complete-awaiting-external-admission",
            "stage_uuid":self.stage(),"source_revision":self.config["source_revision"],
            "original_registration_sha256":active_pin,"coverage_source_sha256":active["pins"]["coverage_source"],
            "production_rerank_source_sha256":active["pins"]["production_rerank_source"],
            "execution_source_sha256":source_hash("scripts/coverage_jev_execution.py"),
            "legacy_control_source_sha256":source_hash("scripts/coverage_legacy_control.py"),
            "current_service_source_sha256":source_hash("slopsearx/service.py"),
            "builder_source_sha256":source_hash("crates/ssx-infra/tests/coverage_operator_positive/custodian.rs"),
            "acquisition_snapshot_index_sha256":proposed["snapshot_index_sha256"],
            "acquisition_manifest_sha256":proposed["acquisition_manifest_sha256"],
            "task_input_manifest_sha256":proposed["task_input_manifest_sha256"],
            "neutral_fixture_sha256":source_hash(neutral),"operations":operations,
        }));
        let map = write_private(&dir.join("input-map.json"), &map_document);
        let admission = canonical(&json!({
            "schema":"coverage-selector-map-admission/1","status":"admitted",
            "stage_uuid":self.stage(),"source_revision":self.config["source_revision"],
            "protocol_sha256":active["pins"]["protocol"],"registration_sha256":active_pin,
            "source_closure_sha256":active["pins"]["qualified_source_closure"],"selector_input_map_sha256":map,
        }));
        let permits = canonical(&json!({
            "schema":"coverage-native-selector-permit-inventory/1","stage_uuid":self.stage(),
            "registration_sha256":active_pin,"selector_input_map_sha256":map,"operations":permits,
        }));
        BTreeMap::from([
            ("input-map.json", map),
            (
                "map-admission.json",
                write_private(&dir.join("map-admission.json"), &admission),
            ),
            (
                "permits.json",
                write_private(&dir.join("permits.json"), &permits),
            ),
        ])
    }

    fn answer(&self, dir: &Path, bindings: &Value) -> BTreeMap<&'static str, String> {
        let stage = self.stage();
        let pair = self.output.join("answer-pairs-input.json");
        let pair_pin = sha256(&fs::read(&pair).unwrap());
        assert_eq!(bindings["answer_pairs_input_sha256"], pair_pin);
        let child = Command::new(BINARY)
            .arg("prepare-answer-material")
            .arg(&pair)
            .arg(&pair_pin)
            .arg(stage)
            .output()
            .unwrap();
        assert!(
            child.status.success(),
            "{}",
            String::from_utf8_lossy(&child.stderr)
        );
        let material = child.stdout.strip_suffix(b"\n").unwrap().to_vec();
        assert_eq!(bindings["answer_task_material_sha256"], sha256(&material));
        let operations = fixture_answer_operations(&serde_json::from_slice(&material).unwrap());
        let operation_ids = operations
            .iter()
            .map(|row| row["operation_id"].clone())
            .collect::<Vec<_>>();
        assert_eq!(operations.len(), 18);
        write_private(
            &self.wire.join("answer-wire.json"),
            &canonical(&json!(operations)),
        );
        let manifest = canonical(&json!({
            "endpoint_security_mode":"trusted-private-http","operations":operations,
        }));
        let manifest_pin = sha256(&manifest);
        let capture = fs::read(self.output.join("source-capture-manifest.json")).unwrap();
        let tasks = fs::read(self.output.join("task-input-manifest.json")).unwrap();
        let reference = fs::read(self.output.join("answer-source-reference.json")).unwrap();
        assert_eq!(
            bindings["answer_source_reference_sha256"],
            sha256(&reference)
        );
        let active = canonical(self.active());
        assert_eq!(bindings["active_registration_sha256"], sha256(&active));
        let mut artifacts = BTreeMap::from([
            (
                "source-closure".to_owned(),
                self.original("qualified_source_closure"),
            ),
            (
                "initial-registration".to_owned(),
                self.original("initial_registration"),
            ),
            ("protocol".to_owned(), self.original("protocol")),
            ("cohorts".to_owned(), self.original("cohorts")),
            (
                "candidate-identity".to_owned(),
                self.original("candidate_identity"),
            ),
            ("active-registration".to_owned(), active),
            ("capture-manifest".to_owned(), capture),
            ("task-input-manifest".to_owned(), tasks),
            ("acquisition-plan".to_owned(), fs::read(&self.plan).unwrap()),
            ("answer-source-reference".to_owned(), reference),
            ("answer-request-manifest".to_owned(), manifest),
            ("answer-task-material".to_owned(), material),
            ("stage-clock".to_owned(), self.clock.clone()),
        ]);
        let rerank = self.original("production_rerank_source");
        assert_eq!(
            self.active()["pins"]["production_rerank_source"],
            sha256(&rerank),
            "custodian reranker source must match the independent active registration"
        );
        for input in self
            .artifacts
            .keys()
            .filter(|name| name.as_str() != "initial_registration")
        {
            assert_eq!(
                self.config["paths"][input],
                json!(self.artifacts[input]),
                "custodian artifact path differs from registered config: {input}"
            );
            artifacts.insert(
                format!("static-{}", input.replace('_', "-")),
                self.original(input),
            );
        }
        let source = &self.config["source_revision"];
        let source_closure = sha256(&artifacts["source-closure"]);
        let endpoint = self.config["answer_endpoint"].as_str().unwrap();
        let port = url::Url::parse(endpoint).unwrap().port().unwrap();
        let resolved = sha256(&canonical(&json!({"address":"127.0.0.1","port":port})));
        let endpoint_sha = sha256(&canonical(&json!({
            "endpoint":endpoint,"security_mode":"trusted-private-http","resolved_destination_sha256":resolved,
        })));
        let permit_bindings = json!({
            "stage_uuid":stage,"source_revision":source,
            "protocol_sha256":sha256(&artifacts["protocol"]),"cohorts_sha256":sha256(&artifacts["cohorts"]),
            "operation_manifest_sha256":manifest_pin,"endpoint_sha256":endpoint_sha,
            "resolved_destination_sha256":resolved,"endpoint_security_mode":"trusted-private-http",
            "operation_ids":operation_ids,
        });
        let permit = canonical(&json!({
            "schema":"coverage-operator-authority-receipt/1","scope":"answer-execution","decision":"allow",
            "bindings":permit_bindings,
            "evidence":{"max_calls":18,"request_bytes_maximum":384000,"response_bytes_maximum":2000000},
        }));
        let mut request_bindings = permit_bindings;
        request_bindings["source_closure_sha256"] = json!(source_closure);
        request_bindings["answer_pair_input_sha256"] = json!(pair_pin);
        request_bindings["native_runtime"] = json!({
            "schema":"coverage-native-answer-runtime/1","source_revision":source,
            "executable_sha256":self.executable_pin,"source_closure_sha256":source_closure,
        });
        let scope = self
            .root_for("operator_handoff")
            .join(stage)
            .join("answer-execution");
        let material_root = scope.join("artifacts/permit");
        private_tree(&material_root);
        let files = artifacts
            .iter()
            .map(|(name, bytes)| {
                let pin = write_private(&material_root.join(format!("{name}.bin")), bytes);
                json!({"name":name,"bytes":bytes.len(),"sha256":pin})
            })
            .collect::<Vec<_>>();
        let phase_artifacts = json!({
            "schema":"coverage-operator-phase-artifacts/1","stage_uuid":stage,
            "scope":"answer-execution","request_id":"permit","files":files,
        });
        let request = canonical(&json!({
            "schema":"coverage-native-answer-phase-handoff/1","scope":"answer-execution",
            "stage_uuid":stage,"request_id":"permit","bindings":request_bindings,
            "request_sha256":sha256(&canonical(&request_bindings)),
            "phase_artifacts":phase_artifacts,"phase_artifacts_sha256":sha256(&canonical(&phase_artifacts)),
        }));
        for name in ["requests", "responses", "pins"] {
            private_tree(&scope.join(name));
        }
        let request_pin = write_private(&scope.join("requests/permit.json"), &request);
        let permit_pin = write_private(&scope.join("responses/permit.receipt"), &permit);
        write_private(
            &scope.join("pins/permit.sha256"),
            format!("{permit_pin}\n").as_bytes(),
        );
        assert_eq!(
            write_private(&dir.join("request.json"), &request),
            request_pin
        );
        assert_eq!(
            write_private(&dir.join("permit.receipt"), &permit),
            permit_pin
        );
        BTreeMap::from([
            ("request.json", request_pin),
            ("permit.receipt", permit_pin),
        ])
    }
}
