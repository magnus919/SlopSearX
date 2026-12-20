//! Run registered stages using native executors and independent receipts.

use super::{
    LIVE_ACQUISITION_USAGE, OPERATOR_STAGE_USAGE, acquisition_execution,
    acquisition_live_stage::PreparedLiveStage,
    answer_stage::{OperatorAnswer, execute_operator_answer},
    capture_live, capture_schedule, frozen_collection_selector, frozen_pipeline,
    frozen_pools::write_once,
    late_registration, live_acquisition, offline_stage,
    operator_authority::{
        Authority, Scope, absolute_private_directory, create_private_directory, publish_document,
    },
    operator_checkout,
    operator_inputs::{PoolInputMode, VerifiedOperatorInputs},
    private_artifacts::read_private_file,
    retained_pairs, saved_import, selector_stage,
    transport::{digest, is_digest},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    io::{self, Write},
    path::{Path, PathBuf},
};

const JSON_LIMIT: usize = 4_000_000;
pub(super) const PHASES: &[&str] = &[
    "acquisition",
    "late-registration",
    "source-capture",
    "reference-closure",
    "selector",
    "paired-answer-material",
    "answer-execution",
];

struct Options<'a> {
    config: &'a Path,
    config_pin: &'a str,
    checkout: &'a Path,
    authority: &'a Path,
    authority_pin: &'a str,
    output: &'a Path,
}

impl<'a> Options<'a> {
    fn parse(args: &'a [OsString], usage: &'static str) -> Result<Self, String> {
        let mut values = BTreeMap::new();
        let mut args = args.iter();
        while let Some(flag) = args.next() {
            let flag = flag.to_str().ok_or(usage)?;
            if !matches!(
                flag,
                "--config"
                    | "--config-sha256"
                    | "--checkout"
                    | "--authority-directory"
                    | "--authority-sha256"
                    | "--output-directory"
            ) || values
                .insert(flag, args.next().ok_or(usage)?.as_os_str())
                .is_some()
            {
                return Err(usage.into());
            }
        }
        if values.len() != 6 {
            return Err(usage.into());
        }
        let pin = |name| {
            values[name]
                .to_str()
                .filter(|pin| is_digest(pin))
                .ok_or(usage)
        };
        Ok(Self {
            config: Path::new(values["--config"]),
            config_pin: pin("--config-sha256")?,
            checkout: Path::new(values["--checkout"]),
            authority: Path::new(values["--authority-directory"]),
            authority_pin: pin("--authority-sha256")?,
            output: Path::new(values["--output-directory"]),
        })
    }
}

struct Stage<'a> {
    options: Options<'a>,
    verified: VerifiedOperatorInputs,
    authority: Authority,
    acquisition: Value,
    outbound: PathBuf,
    phases: Vec<Value>,
    terminal_phase_recorded: bool,
    capture_ca_bundle: Option<Vec<u8>>,
}

struct Collection {
    projection: Value,
    origin: CollectionOrigin,
}

enum CollectionOrigin {
    Frozen { admission: String, evidence: String },
    Live { terminal: String },
    Saved(saved_import::RegisteredImport),
}

impl CollectionOrigin {
    fn add_binding(&self, mut bindings: Value) -> Value {
        match self {
            Self::Frozen { evidence, .. } => {
                bindings["frozen_pool_evidence_sha256"] = json!(evidence)
            }
            Self::Live { terminal } => {
                bindings["pool_input_mode"] = json!(PoolInputMode::LiveAcquisition.as_str());
                bindings["acquisition_execution_sha256"] = json!(terminal);
            }
            Self::Saved(imported) => {
                bindings["pool_input_mode"] = json!(PoolInputMode::SavedDevelopment.as_str());
                bindings["import_receipt_sha256"] = json!(imported.receipt_sha256);
            }
        }
        bindings
    }
}

struct Registration {
    value: Value,
    pin: String,
    capture_manifest: PathBuf,
    receipt_sha256: String,
}

struct Capture {
    inventory_pin: String,
    live: Option<LiveCapture>,
    had_source_failures: bool,
}

struct LiveCapture {
    qualification_pin: String,
    producer_pin: String,
    transport_pin: String,
}

fn private_json(path: &Path, limit: usize) -> Result<(Value, Vec<u8>), String> {
    let raw = read_private_file(path, limit, true)?;
    capture_schedule::validate_unique_json_keys(&raw)?;
    let value = serde_json::from_slice(&raw).map_err(|_| "operator artifact JSON invalid")?;
    Ok((value, raw))
}

fn field<'a>(object: &'a Value, name: &str) -> Result<&'a str, String> {
    object[name]
        .as_str()
        .ok_or_else(|| format!("registered operator field missing: {name}"))
}

fn sha_field<'a>(object: &'a Value, name: &str) -> Result<&'a str, String> {
    let pin = field(object, name)?;
    if !is_digest(pin) {
        return Err(format!("registered operator digest invalid: {name}"));
    }
    Ok(pin)
}

fn require_fresh(path: &Path, reason: &str) -> Result<(), String> {
    match path.symlink_metadata() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        _ => Err(reason.into()),
    }
}

fn overlap(left: &Path, right: &Path) -> bool {
    left.starts_with(right) || right.starts_with(left)
}

impl<'a> Stage<'a> {
    fn preflight(options: Options<'a>, acquisition_only: bool) -> Result<Self, String> {
        let verified = super::operator_inputs::verify(options.config, options.config_pin)?;
        let frozen = verified.pool_mode == PoolInputMode::FrozenPool;
        if acquisition_only && verified.pool_mode != PoolInputMode::LiveAcquisition {
            return Err("registered live acquisition requires live-acquisition/1".into());
        }
        if frozen && verified.config.get("native_frozen_collection").is_none() {
            return Err(
                "admitted native operator requires registered profile-2 frozen collection".into(),
            );
        }
        let capture_ca_bundle = if verified.pool_mode == PoolInputMode::SavedDevelopment {
            None
        } else {
            verified.config["private_paths"]["capture_ca_bundle"]
                .as_str()
                .map(|path| {
                    read_private_file(Path::new(path), super::capture_http::MAX_CA_BYTES, true)
                })
                .transpose()?
        };
        if let Some(bytes) = capture_ca_bundle.as_deref() {
            super::capture_http::scoped_roots(bytes)?;
        }
        let checkout = options
            .checkout
            .canonicalize()
            .map_err(|_| "registered operator checkout inaccessible")?;
        operator_checkout::verify_checkout_sources_with_pins(
            &checkout,
            &verified.checkout.source_revision,
            &verified.checkout.paths,
            &verified.checkout.material_bytes,
            verified.pool_mode.permits_retained_rerank(),
            verified.checkout.source_pins.as_ref(),
        )
        .map_err(str::to_string)?;
        super::operator_inputs::verify_development_receipt(&verified)?;
        let acquisition: Value = serde_json::from_slice(&verified.acquisition_manifest)
            .map_err(|_| "registered operator acquisition manifest invalid")?;
        // Refuse invalid registered cohorts, including C27, before any claim or dispatch.
        offline_stage::registered_cohort(&acquisition)?;
        let id = field(&verified.config, "stage_uuid")?;
        let authority = Authority::read(
            options.authority,
            options.authority_pin,
            id,
            &verified.checkout.source_revision,
            &verified.config_sha256,
        )?;
        if frozen
            && field(
                &verified.config["native_frozen_collection"],
                "executable_sha256",
            )? != authority.executable_sha256()
        {
            return Err(
                "operator collector executable differs from independently pinned runtime".into(),
            );
        }
        if let Some(capture) = verified.config.get("native_capture")
            && field(capture, "executable_sha256")? != authority.executable_sha256()
        {
            return Err(
                "operator capture executable differs from independently pinned runtime".into(),
            );
        }
        let parent = options
            .output
            .parent()
            .ok_or("operator output parent missing")?;
        absolute_private_directory(parent)?;
        if options.output.file_name().is_none()
            || overlap(options.output, options.authority)
            || overlap(options.output, &checkout)
            || overlap(options.authority, &checkout)
        {
            return Err(
                "operator output and independent authority must be disjoint from the checkout"
                    .into(),
            );
        }
        let roots = &verified.checkout.directories;
        for root in roots.values() {
            absolute_private_directory(root)?;
            if overlap(root, options.output) || overlap(root, options.authority) {
                return Err(
                    "operator output and independent authority must be disjoint from stage custody"
                        .into(),
                );
            }
        }
        for key in [
            "stage_inventory",
            "operator_handoff",
            "capture_receipts",
            "selector_archive",
            "answer_archive",
        ] {
            require_fresh(
                &roots[key].join(id),
                "operator stage identity already used or unavailable",
            )?;
        }
        require_fresh(options.output, "operator output directory must be fresh")?;
        let outbound = roots["stage_inventory"].join(id).join("authority-requests");
        Ok(Self {
            options,
            verified,
            authority,
            acquisition,
            outbound,
            phases: Vec::new(),
            terminal_phase_recorded: false,
            capture_ca_bundle,
        })
    }

    fn id(&self) -> &str {
        self.verified.config["stage_uuid"]
            .as_str()
            .expect("checked registered UUID")
    }

    fn root(&self, name: &str) -> &Path {
        &self.verified.checkout.directories[name]
    }

    fn phase(&mut self, name: &str, evidence: Value) -> Result<(), String> {
        self.record_phase(name, evidence, true)
    }

    fn record_phase(&mut self, name: &str, evidence: Value, complete: bool) -> Result<(), String> {
        if PHASES.get(self.phases.len()) != Some(&name) || self.terminal_phase_recorded {
            return Err("operator phase publication order invalid".into());
        }
        let file = format!("phase-{name}.json");
        let raw = frozen_pipeline::canonical_line(&evidence)?;
        publish_document(self.options.output, &file, &raw)?;
        self.phases.push(json!({
            "phase":name, "status":if complete {"evidence-retained"} else {"terminal-incomplete"},
            "file":file, "sha256":digest(&raw),
        }));
        self.terminal_phase_recorded = !complete;
        Ok(())
    }

    async fn collect(&mut self) -> Result<Collection, String> {
        let stage_root = self.root("stage_inventory").join(self.id());
        match self.verified.pool_mode {
            PoolInputMode::FrozenPool => self.collect_frozen().await,
            PoolInputMode::LiveAcquisition => {
                let projection = live_acquisition::run_for_stage(
                    &self.verified,
                    &self.authority,
                    &stage_root,
                    &self.outbound,
                    &self.options.output.join("live-acquisition-inputs"),
                )
                .await?;
                let origin = &projection["origin"];
                let terminal = sha_field(origin, "acquisition_execution_sha256")?.to_owned();
                self.phase("acquisition", origin.clone())?;
                Ok(Collection {
                    projection,
                    origin: CollectionOrigin::Live { terminal },
                })
            }
            PoolInputMode::SavedDevelopment => {
                let approved = self
                    .authority
                    .request(
                        &self.outbound,
                        Scope::SavedImport,
                        json!({"pool_input_mode":self.verified.pool_mode.as_str(),
                        "permit_bindings":saved_import::permit_bindings(&self.verified)?}),
                        &["permit.json"],
                    )
                    .await?;
                let output = self.options.output.join("saved-corpus-import");
                let mut imported = saved_import::prepare_registered(
                    &self.verified,
                    &approved.read("permit.json", 16_384)?,
                    approved.pin("permit.json")?,
                    Some(&output),
                )?;
                imported.publish(&output)?;
                let projection = imported.projection.take();
                self.phase(
                    "acquisition",
                    json!({
                        "pool_input_mode": self.verified.pool_mode.as_str(),
                        "authority_response_sha256": approved.response_sha256,
                        "import_receipt_sha256": imported.receipt_sha256,
                        "physical_search_requests": 0,
                    }),
                )?;
                Ok(Collection {
                    projection,
                    origin: CollectionOrigin::Saved(imported),
                })
            }
        }
    }

    async fn collect_frozen(&mut self) -> Result<Collection, String> {
        let manifest_pin = digest(&self.verified.acquisition_manifest);
        let stage_root = self.root("stage_inventory").join(self.id());
        let collection_root = stage_root.join("collection");
        let approval = self
            .authority
            .request(
                &self.outbound,
                Scope::Acquisition,
                json!({
                    "acquisition_manifest_sha256":manifest_pin,
                    "acquisition_plan_sha256":digest(&self.verified.acquisition_plan),
                    "candidate_identity_sha256":self.verified.artifact_sha256["candidate_identity"],
                }),
                &["descriptor.json"],
            )
            .await?;
        let prepared =
            PreparedLiveStage::read(&approval.directory, approval.pin("descriptor.json")?)?;
        prepared.bind_operator(
            &self.verified,
            self.authority.clock_sha256(),
            self.authority.executable_sha256(),
        )?;
        create_private_directory(&collection_root)?;
        let parser = acquisition_execution::open_collection_parser()?;
        let result = prepared
            .collect(&collection_root, self.root("lease_root"), &parser)
            .await;
        let shutdown = parser.shutdown().await;
        let output = result?;
        shutdown.map_err(|error| error.to_string())?;
        let (_, raw) = private_json(
            &collection_root.join("frozen-pool-evidence.json"),
            JSON_LIMIT,
        )?;
        let evidence_pin = digest(&raw);
        let projection = frozen_collection_selector::prepare_registered_stage(
            &collection_root,
            &manifest_pin,
            &output.admission_sha256,
            &evidence_pin,
        );
        self.record_phase(
            "acquisition",
            json!({
                "provenance":"admitted-native-collection",
                "authority_response_sha256":approval.response_sha256,
                "admission_sha256":output.admission_sha256,
                "frozen_pool_evidence_sha256":evidence_pin,
                "physical_search_requests":output.provider_requests,
                "terminal_status":output.pools.status,
            }),
            projection.is_ok(),
        )?;
        Ok(Collection {
            projection: projection?,
            origin: CollectionOrigin::Frozen {
                admission: output.admission_sha256,
                evidence: evidence_pin,
            },
        })
    }

    async fn late_registration(&mut self, collection: &Collection) -> Result<Registration, String> {
        let manifest = frozen_pipeline::canonical_line(
            &collection.projection["pipeline"]["capture_manifest"],
        )?;
        let task_manifest = field(&collection.projection, "task_input_manifest_json")?;
        let capture_manifest = self.options.output.join("source-capture-manifest.json");
        publish_document(
            self.options.output,
            "source-capture-manifest.json",
            &manifest,
        )?;
        publish_document(
            self.options.output,
            "task-input-manifest.json",
            task_manifest.as_bytes(),
        )?;
        let approval = self.authority.request(
            &self.outbound,
            Scope::LateRegistration,
            collection.origin.add_binding(json!({
                "initial_registration_sha256":self.verified.artifact_sha256["initial_registration"],
                "source_capture_manifest_sha256":digest(&manifest),
                "task_input_manifest_sha256":digest(task_manifest.as_bytes()),
            })),
            &["registration-1.receipt"],
        ).await?;
        let raw = approval.read("registration-1.receipt", JSON_LIMIT)?;
        let pin = approval.pin("registration-1.receipt")?.to_owned();
        let value = late_registration::verify(
            &self.verified.artifacts["initial_registration"],
            &raw,
            &pin,
            task_manifest.as_bytes(),
            &manifest,
        )?;
        let scope_root = self
            .root("operator_handoff")
            .join(self.id())
            .join("late-registration");
        create_private_directory(&scope_root)?;
        let responses = scope_root.join("responses");
        create_private_directory(&responses)?;
        publish_document(&responses, "registration-1.receipt", &raw)?;
        self.phase(
            "late-registration",
            json!({
                "authority_response_sha256":approval.response_sha256,
                "active_registration_sha256":pin,
            }),
        )?;
        Ok(Registration {
            value,
            pin,
            capture_manifest,
            receipt_sha256: approval.response_sha256,
        })
    }

    async fn capture(
        &mut self,
        collection: &Collection,
        registration: &Registration,
    ) -> Result<Capture, String> {
        if let CollectionOrigin::Saved(imported) = &collection.origin {
            let root = self.root("capture_receipts").join(self.id());
            imported.capture_evidence(&root)?;
            self.phase(
                "source-capture",
                json!({
                    "pool_input_mode": self.verified.pool_mode.as_str(),
                    "import_receipt_sha256": imported.receipt_sha256,
                    "capture_inventory_sha256": imported.inventory_sha256,
                    "physical_capture_requests": 0,
                }),
            )?;
            return Ok(Capture {
                inventory_pin: imported.inventory_sha256.clone(),
                live: None,
                had_source_failures: imported.had_source_failures,
            });
        }
        let manifest_pin = sha_field(&registration.value["pins"], "source_capture_manifest")?;
        let protocol_pin = &self.verified.artifact_sha256["protocol"];
        let source_pin = capture_live::source_sha256()?;
        let transport_pin = digest(include_bytes!("capture_http.rs"));
        let approval = self
            .authority
            .request(
                &self.outbound,
                Scope::Capture,
                json!({
                    "active_registration_sha256":registration.pin,
                    "late_registration_response_sha256":registration.receipt_sha256,
                    "source_capture_manifest_sha256":manifest_pin,
                    "protocol_sha256":protocol_pin,
                    "source_capture_producer_sha256":source_pin,
                    "source_capture_transport_sha256":transport_pin,
                    "capture_ca_bundle_sha256":self.capture_ca_bundle.as_deref().map(digest),
                }),
                &["descriptor.json", "qualification.json"],
            )
            .await?;
        let descriptor_raw = approval.read("descriptor.json", 4096)?;
        capture_schedule::validate_unique_json_keys(&descriptor_raw)?;
        let descriptor: Value = serde_json::from_slice(&descriptor_raw)
            .map_err(|_| "capture admission descriptor invalid")?;
        let qualification_pin = approval.pin("qualification.json")?.to_owned();
        if descriptor["qualification_sha256"] != qualification_pin {
            return Err("capture qualification differs from independent operator response".into());
        }
        let protocol = self.options.output.join("capture-protocol.json");
        let identity = self.options.output.join("capture-candidate-identity.json");
        write_once(&protocol, &self.verified.artifacts["protocol"])?;
        write_once(&identity, &self.verified.artifacts["candidate_identity"])?;
        let outcome = capture_live::execute(
            capture_live::Inputs {
                manifest: &registration.capture_manifest,
                manifest_pin,
                protocol: &protocol,
                protocol_pin,
                identity: &identity,
                descriptor: &approval.directory.join("descriptor.json"),
                descriptor_pin: approval.pin("descriptor.json")?,
                candidate_base_url: field(&self.verified.config, "candidate_base_url")?,
                lease_root: self.root("lease_root"),
                receipt_root: self.root("capture_receipts"),
                token_file: Some(Path::new(field(
                    &self.verified.config["private_paths"],
                    "candidate_operator_token",
                )?)),
            },
            Some(self.authority.clock_sha256()),
            self.capture_ca_bundle.as_deref(),
        )
        .await?;
        self.record_phase(
            "source-capture",
            json!({
                "authority_response_sha256":approval.response_sha256,
                "capture":outcome.report,
            }),
            outcome.complete,
        )?;
        if !outcome.complete {
            return Err("native source capture incomplete".into());
        }
        Ok(Capture {
            inventory_pin: sha_field(&outcome.report, "inventory_sha256")?.into(),
            live: Some(LiveCapture {
                qualification_pin,
                producer_pin: source_pin,
                transport_pin,
            }),
            had_source_failures: outcome.report["status"] == "complete-with-source-failures",
        })
    }

    async fn reference_closure(
        &mut self,
        registration: &Registration,
        capture: &Capture,
    ) -> Result<String, String> {
        let approval = self
            .authority
            .request(
                &self.outbound,
                Scope::ReferenceClosure,
                json!({
                    "active_registration_sha256":registration.pin,
                    "capture_inventory_sha256":capture.inventory_pin,
                    "packet_stage_uuid":self.verified.config["packet_stage_uuid"],
                }),
                &["grade-closure-receipt.json"],
            )
            .await?;
        let pin = approval.pin("grade-closure-receipt.json")?.to_owned();
        retained_pairs::check_reference_closure(&self.verified, &pin)?;
        self.phase(
            "reference-closure",
            json!({
                "authority_response_sha256":approval.response_sha256,
                "reference_grade_receipt_sha256":pin,
            }),
        )?;
        Ok(pin)
    }

    async fn selector(
        &mut self,
        collection: &Collection,
        registration: &Registration,
        reference_pin: &str,
    ) -> Result<String, String> {
        let plan = selector_stage::OperatorSelector::prepare(
            &collection.projection,
            &self.acquisition,
            registration.value.clone(),
            &registration.pin,
        )?;
        let native_inputs = frozen_pipeline::canonical_line(&collection.projection)?;
        publish_document(
            self.options.output,
            "selector-stage-inputs.json",
            &native_inputs,
        )?;
        let approved = self
            .authority
            .request(
                &self.outbound,
                Scope::Selector,
                collection.origin.add_binding(json!({
                    "active_registration_sha256":registration.pin,
                    "reference_grade_receipt_sha256":reference_pin,
                    "selector_stage_inputs_sha256":digest(&native_inputs),
                    "operation_input_map":plan.approval_material(),
                })),
                &["input-map.json", "map-admission.json", "permits.json"],
            )
            .await?;
        let result = plan
            .execute(&approved, &self.verified, &self.authority)
            .await?;
        self.record_phase(
            "selector",
            json!({
                "authority_response_sha256":approved.response_sha256,
                "selector_terminal_sha256":result.terminal_sha256,
                "selector_dispatches":result.dispatches,
            }),
            result.complete,
        )?;
        if !result.complete {
            return Err("native selector schedule incomplete".into());
        }
        Ok(result.terminal_sha256)
    }

    async fn pair(
        &mut self,
        collection: &Collection,
        registration: &Registration,
        capture: &Capture,
        reference_pin: &str,
        selector_pin: &str,
    ) -> Result<retained_pairs::PairArtifacts, String> {
        let pairs = if let CollectionOrigin::Frozen {
            admission,
            evidence,
        } = &collection.origin
        {
            let live = capture
                .live
                .as_ref()
                .ok_or("frozen collection capture evidence missing")?;
            let pins_raw = frozen_pipeline::canonical_line(&json!({
                "schema":"slopsearx-coverage-retained-pair-input/1",
                "stage_uuid":self.id(),
                "source_revision":self.verified.checkout.source_revision,
                "active_registration_sha256":registration.pin,
                "collection_admission_sha256":admission,
                "collection_evidence_sha256":evidence,
                "capture_inventory_sha256":capture.inventory_pin,
                "capture_qualification_sha256":live.qualification_pin,
                "capture_producer_sha256":live.producer_pin,
                "capture_transport_sha256":live.transport_pin,
                "reference_grade_receipt_sha256":reference_pin,
                "selector_terminal_sha256":selector_pin,
            }))?;
            let pin = digest(&pins_raw);
            let input = self.options.output.join("retained-pair-input.json");
            publish_document(self.options.output, "retained-pair-input.json", &pins_raw)?;
            let pins = retained_pairs::EvidencePins::read(&input, &pin, &self.verified.config)?;
            retained_pairs::prepare(&self.verified, &pins, &pin).await?
        } else {
            self.prepare_composed_pairs(
                collection,
                registration,
                capture,
                reference_pin,
                selector_pin,
            )
            .await?
        };
        for (name, raw) in [
            ("answer-pairs-input.json", &pairs.pair_bytes),
            ("answer-task-material.json", &pairs.material),
            ("answer-source-reference.json", &pairs.source_reference),
            ("retained-pair-evidence.json", &pairs.receipt),
        ] {
            publish_document(self.options.output, name, raw)?;
        }
        self.phase(
            "paired-answer-material",
            json!({
                "answer_pairs_input_sha256":digest(&pairs.pair_bytes),
                "answer_task_material_sha256":digest(&pairs.material),
                "answer_source_reference_sha256":digest(&pairs.source_reference),
                "retained_pair_receipt_sha256":digest(&pairs.receipt),
            }),
        )?;
        Ok(pairs)
    }

    async fn prepare_composed_pairs(
        &self,
        collection: &Collection,
        registration: &Registration,
        capture: &Capture,
        reference_pin: &str,
        selector_pin: &str,
    ) -> Result<retained_pairs::PairArtifacts, String> {
        let root = self.root("capture_receipts").join(self.id());
        let pipeline = &collection.projection["pipeline"];
        let manifest = frozen_pipeline::canonical_line(&pipeline["capture_manifest"])?;
        let pin = digest(&manifest);
        if pipeline["capture_manifest_sha256"] != pin
            || registration.value["pins"]["source_capture_manifest"] != pin
            || read_private_file(
                &root.join("source-manifest.json"),
                capture_schedule::MAX_MANIFEST_BYTES,
                true,
            )? != manifest
        {
            return Err(
                "capture archive differs from the independently registered source manifest".into(),
            );
        }
        let contexts = match (&collection.origin, &capture.live) {
            (CollectionOrigin::Live { .. }, Some(live)) => {
                retained_pairs::capture_context_projection(
                    &self.verified,
                    &retained_pairs::LiveCapturePins {
                        stage_uuid: self.id(),
                        source_revision: &self.verified.checkout.source_revision,
                        inventory_sha256: &capture.inventory_pin,
                        qualification_sha256: &live.qualification_pin,
                        producer_sha256: &live.producer_pin,
                        transport_sha256: &live.transport_pin,
                    },
                    pipeline,
                    &root,
                    &manifest,
                )?
            }
            (CollectionOrigin::Saved(imported), None) => saved_import::project_registered_capture(
                &root,
                self.id(),
                &pin,
                &capture.inventory_pin,
                &imported.receipt_sha256,
                &self.verified.config["saved_origin"]["expected_package_sha256"],
                &pipeline["capture_manifest"],
            )?,
            _ => {
                return Err(
                    "capture evidence does not match the registered acquisition origin".into(),
                );
            }
        };
        retained_pairs::check_reference_closure(&self.verified, reference_pin)?;
        retained_pairs::assemble(
            &self.verified,
            &collection.projection,
            pipeline,
            &contexts,
            registration.value.clone(),
            retained_pairs::PairPins {
                inventory: &capture.inventory_pin,
                terminal: selector_pin,
                registration: &registration.pin,
            },
            collection
                .origin
                .add_binding(json!({"reference_grade_receipt_sha256":reference_pin})),
        )
        .await
    }

    async fn answer(
        &mut self,
        registration: &Registration,
        pairs: &retained_pairs::PairArtifacts,
    ) -> Result<(), String> {
        let pair_pin = digest(&pairs.pair_bytes);
        let approval = self
            .authority
            .request(
                &self.outbound,
                Scope::Answer,
                json!({
                    "active_registration_sha256":registration.pin,
                    "answer_pairs_input_sha256":pair_pin,
                    "answer_task_material_sha256":digest(&pairs.material),
                    "answer_source_reference_sha256":digest(&pairs.source_reference),
                }),
                &["request.json", "permit.receipt"],
            )
            .await?;
        let result = execute_operator_answer(OperatorAnswer {
            config: self.options.config,
            config_sha256: self.options.config_pin,
            checkout: self.options.checkout,
            pair_input: &self.options.output.join("answer-pairs-input.json"),
            pair_input_sha256: &pair_pin,
            request_sha256: approval.pin("request.json")?,
            permit_sha256: approval.pin("permit.receipt")?,
            executable_sha256: self.authority.executable_sha256(),
            active_registration_sha256: &registration.pin,
            clock: &self.authority.clock_document,
        })
        .await?;
        let complete = result["status"] == "complete-structurally-valid-not-semantically-graded";
        self.record_phase(
            "answer-execution",
            json!({
                "authority_response_sha256":approval.response_sha256,
                "execution":result,
            }),
            complete,
        )?;
        if !complete {
            return Err("native answer execution incomplete".into());
        }
        Ok(())
    }

    async fn run_phases(&mut self) -> Result<(), String> {
        let collection = self.collect().await?;
        let registration = self.late_registration(&collection).await?;
        let capture = self.capture(&collection, &registration).await?;
        let reference_pin = self.reference_closure(&registration, &capture).await?;
        let selector_pin = self
            .selector(&collection, &registration, &reference_pin)
            .await?;
        let pairs = self
            .pair(
                &collection,
                &registration,
                &capture,
                &reference_pin,
                &selector_pin,
            )
            .await?;
        self.answer(&registration, &pairs).await?;
        if capture.had_source_failures {
            return Err("source capture finished with retained source failures".into());
        }
        Ok(())
    }

    async fn run(mut self) -> Result<(), String> {
        let stage_root = self.root("stage_inventory").join(self.id());
        create_private_directory(&stage_root)?;
        create_private_directory(&self.root("operator_handoff").join(self.id()))?;
        create_private_directory(&self.outbound)?;
        create_private_directory(self.options.output)?;
        let result = self.run_phases().await;
        let executed = self.phases.len();
        let terminal_phase_recorded = self.terminal_phase_recorded;
        self.phases.extend(PHASES[executed..].iter().enumerate().map(|(i, phase)| {
            json!({"phase":phase, "status":if i == 0 && !terminal_phase_recorded {"refused-or-incomplete"} else {"not-invoked"}})
        }));
        let report = frozen_pipeline::canonical_line(&json!({
            "schema":"coverage-native-operator-execution/1",
            "stage_uuid":self.id(),
            "source_revision":self.verified.checkout.source_revision,
            "config_sha256":self.verified.config_sha256,
            "executable_sha256":self.authority.executable_sha256(),
            "stage_clock_sha256":self.authority.clock_sha256(),
            "status":if result.is_ok() {"awaiting-independent-verification"} else {"inconclusive"},
            "phases":self.phases,
            "authority_created":false,
            "quality_credit":false,
            "terminal_gate":"not-calculated",
        }))?;
        publish_document(&stage_root, "operator-execution.json", &report)?;
        publish_document(self.options.output, "operator-execution.json", &report)?;
        std::io::stdout()
            .lock()
            .write_all(&report)
            .map_err(|error| error.to_string())?;
        result
    }
}

pub(super) async fn cli(args: &[OsString]) -> Result<(), String> {
    Stage::preflight(Options::parse(args, OPERATOR_STAGE_USAGE)?, false)?
        .run()
        .await
}

pub(super) async fn live_acquisition_cli(args: &[OsString]) -> Result<(), String> {
    let stage = Stage::preflight(Options::parse(args, LIVE_ACQUISITION_USAGE)?, true)?;
    let stage_root = stage.root("stage_inventory").join(stage.id());
    super::live_acquisition::run(
        &stage.verified,
        &stage.authority,
        &stage_root,
        &stage.outbound,
        stage.options.output,
    )
    .await
}
