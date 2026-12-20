//! Prepare paired inputs from the retained profile-2 producer artifacts.
use super::{
    RETAINED_PAIRS_USAGE, answer_pairs, capture_authority, capture_contexts, capture_schedule,
    frozen_collection_selector, frozen_pipeline, frozen_pools,
    intent_replay::canonical,
    late_registration, offline_stage, operator_checkout, operator_inputs, private_artifacts,
    registered_stage, response_archive, selector_stage,
    transport::{digest, is_digest},
};
use private_artifacts::{private_directory, read_pinned_file, read_private_file};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    io::Write,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
};

const INPUT_LIMIT: usize = 16_384;
const JSON_LIMIT: usize = 4_000_000;
const CAPTURE_RECEIPT_LIMIT: usize = 16_384;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct EvidencePins {
    schema: String,
    stage_uuid: String,
    source_revision: String,
    active_registration_sha256: String,
    collection_admission_sha256: String,
    collection_evidence_sha256: String,
    capture_inventory_sha256: String,
    capture_qualification_sha256: String,
    capture_producer_sha256: String,
    capture_transport_sha256: String,
    reference_grade_receipt_sha256: String,
    selector_terminal_sha256: String,
}

impl EvidencePins {
    pub(super) fn read(path: &Path, pin: &str, config: &Value) -> Result<Self, String> {
        let parent = path
            .parent()
            .ok_or("retained input has no private parent")?;
        require_private_absolute(parent)?;
        let raw = read_pinned_file(path, pin, INPUT_LIMIT, true)?;
        let evidence: Self =
            serde_json::from_slice(&raw).map_err(|_| "invalid retained pair evidence input")?;
        if evidence.schema != "slopsearx-coverage-retained-pair-input/1"
            || config["stage_uuid"] != evidence.stage_uuid
            || config["source_revision"] != evidence.source_revision
            || ![
                &evidence.active_registration_sha256,
                &evidence.collection_admission_sha256,
                &evidence.collection_evidence_sha256,
                &evidence.capture_inventory_sha256,
                &evidence.capture_qualification_sha256,
                &evidence.capture_producer_sha256,
                &evidence.capture_transport_sha256,
                &evidence.reference_grade_receipt_sha256,
                &evidence.selector_terminal_sha256,
            ]
            .into_iter()
            .all(|pin| is_digest(pin))
        {
            return Err("retained pair evidence does not bind registered stage".into());
        }
        Ok(evidence)
    }
}

fn require_private_absolute(path: &Path) -> Result<(), String> {
    if !path.is_absolute() || !fs::canonicalize(path).is_ok_and(|resolved| resolved == path) {
        return Err("retained pair path must be absolute and symlink-free".into());
    }
    private_directory(path)
}

pub(super) fn private_child(root: &Path, parts: &[&str]) -> Result<PathBuf, String> {
    require_private_absolute(root)?;
    let mut current = root.to_path_buf();
    for part in parts {
        current.push(part);
        private_directory(&current)?;
    }
    Ok(current)
}

fn parse_json(raw: &[u8]) -> Result<Value, String> {
    capture_schedule::validate_unique_json_keys(raw)
        .map_err(|_| "retained receipt contains duplicate keys")?;
    serde_json::from_slice(raw).map_err(|_| "retained receipt JSON invalid".into())
}

pub(super) fn check_reference_closure(
    verified: &operator_inputs::VerifiedOperatorInputs,
    reference_grade_receipt_sha256: &str,
) -> Result<(), String> {
    let packet_stage = verified.config["packet_stage_uuid"]
        .as_str()
        .ok_or("reference packet stage missing")?;
    let root = private_child(
        &verified.checkout.directories["grader_handoff"],
        &["assessment-checkpoints", packet_stage, "closed"],
    )?;
    let raw = read_pinned_file(
        &root.join("grade-closure-receipt.json"),
        reference_grade_receipt_sha256,
        JSON_LIMIT,
        true,
    )?;
    let receipt = parse_json(&raw)?;
    if receipt["schema"] != "coverage-grade-closure-receipt/1"
        || receipt["phase"] != "preassessment"
        || receipt["stage_uuid"] != packet_stage
        || receipt["status"] != "complete"
        || receipt["semantic_grade"] != false
        || receipt["quality_credit"] != false
        || canonical(&receipt)? != raw
    {
        return Err("retained reference grade closure binding mismatch".into());
    }
    Ok(())
}

pub(super) struct LiveCapturePins<'a> {
    pub(super) stage_uuid: &'a str,
    pub(super) source_revision: &'a str,
    pub(super) inventory_sha256: &'a str,
    pub(super) qualification_sha256: &'a str,
    pub(super) producer_sha256: &'a str,
    pub(super) transport_sha256: &'a str,
}

fn verify_captured_response(
    root: &Path,
    pins: &LiveCapturePins<'_>,
    operation: &Value,
    row: &Value,
) -> Result<(), String> {
    let id = operation["operation_id"]
        .as_str()
        .ok_or("retained capture operation missing")?;
    let slot = root.join(id);
    private_directory(&slot).map_err(|error| format!("retained capture slot {id}: {error}"))?;
    let files = fs::read_dir(&slot).map_err(|_| "retained capture slot unavailable")?;
    let inventory_error = || format!("retained capture slot {id} inventory mismatch");
    let mut seen = 0;
    for entry in files.take(3) {
        let name = entry.map_err(|_| inventory_error())?.file_name();
        if name != "receipt.json" && name != "response.bin" {
            return Err(inventory_error());
        }
        seen += 1;
    }
    if seen != 2 {
        return Err(inventory_error());
    }
    let receipt_pin = row["receipt_sha256"]
        .as_str()
        .ok_or("retained capture receipt pin missing")?;
    let receipt = read_pinned_file(
        &slot.join("receipt.json"),
        receipt_pin,
        CAPTURE_RECEIPT_LIMIT,
        true,
    )
    .and_then(|raw| {
        response_archive::verify_receipt(
            &raw,
            &json!({
                "stage_uuid": pins.stage_uuid,
                "source_revision": pins.source_revision,
                "operation_id": id,
                "request_sha256": operation["request"]["body_sha256"],
            }),
        )
    })
    .map_err(|error| format!("retained capture receipt {id}: {error}"))?;
    if !is_digest(&receipt.response_body_sha256)
        || row["response_sha256"] != receipt.response_body_sha256
        || row["response_body_bytes"] != receipt.response_body_bytes
        || receipt.response_body_bytes > capture_schedule::MAX_RESPONSE_BYTES
        || row
            .get("response_status")
            .is_some_and(|status| *status != receipt.http_status)
    {
        return Err(format!("retained capture response {id} inventory mismatch"));
    }
    read_private_file(
        &slot.join("response.bin"),
        receipt.response_body_bytes,
        true,
    )
    .and_then(|body| receipt.verify_body(&body))
    .map_err(|error| format!("retained capture response {id}: {error}"))
}

pub(super) fn capture_context_projection(
    verified: &operator_inputs::VerifiedOperatorInputs,
    pins: &LiveCapturePins<'_>,
    pipeline: &Value,
    root: &Path,
    manifest: &[u8],
) -> Result<Value, String> {
    let manifest_pin = digest(manifest);
    let protocol = &verified.artifacts["protocol"];
    let schedule = capture_schedule::prepare(manifest, &manifest_pin, protocol, &digest(protocol))?;
    let identity = capture_schedule::verify_candidate_identity(
        &schedule,
        &verified.artifacts["candidate_identity"],
    )?;
    let endpoints = capture_authority::CandidateEndpoints::verify(
        verified.config["candidate_base_url"]
            .as_str()
            .ok_or("registered capture endpoint missing")?,
        schedule["candidate_endpoint_sha256"]
            .as_str()
            .ok_or("capture endpoint pin missing")?,
    )?;
    let qualification = read_pinned_file(
        &root.join("protected-capture-qualification.json"),
        pins.qualification_sha256,
        65_536,
        true,
    )?;
    let qualification_document = parse_json(&qualification)?;
    let ca_bundle_pin = match verified.config["private_paths"]["capture_ca_bundle"].as_str() {
        Some(path) => {
            let pin = qualification_document["bindings"]["ca_bundle_sha256"]
                .as_str()
                .ok_or("retained capture qualification CA pin missing")?;
            read_pinned_file(Path::new(path), pin, 262_144, true)?;
            Some(pin)
        }
        None => None,
    };
    let qualification = capture_authority::verify_qualification(
        &schedule,
        &identity,
        &endpoints,
        pins.producer_sha256,
        &qualification,
        pins.qualification_sha256,
        ca_bundle_pin,
    )?;
    let raw = read_pinned_file(
        &root.join("inventory.json"),
        pins.inventory_sha256,
        JSON_LIMIT,
        true,
    )?;
    let inventory = parse_json(&raw)?;
    let qualification_observation = &inventory["protected_capture_qualification"];
    let controls = &inventory["execution_control_attestation"];
    if ![
        "stage_uuid",
        "source_revision",
        "protocol_sha256",
        "cohorts_sha256",
        "candidate_identity_sha256",
        "source_manifest_sha256",
    ]
    .iter()
    .all(|key| inventory[*key] == schedule[*key])
        || inventory["schema"] != "coverage-source-capture-inventory/1"
        || inventory["health_status"] != "healthy_runtime_match"
        || inventory["quality_credit"] != false
        || !matches!(
            inventory["status"].as_str(),
            Some("complete" | "complete-with-source-failures")
        )
        || !inventory["lease_receipt_sha256"]
            .as_str()
            .is_some_and(is_digest)
        || qualification_observation["status"] != "verified-qualified"
        || qualification_observation["scope"] != "protected-source-capture"
        || qualification_observation["receipt_file"] != "protected-capture-qualification.json"
        || qualification_observation["receipt_sha256"] != pins.qualification_sha256
        || qualification_observation["bindings"] != qualification["bindings"]
        || !qualification["evidence"]
            .as_object()
            .is_some_and(|evidence| {
                evidence
                    .iter()
                    .all(|(key, value)| &qualification_observation[key] == value)
            })
        || controls["schema"] != "coverage-capture-execution-controls/1"
        || controls["operation_plan_sha256"] != manifest_pin
        || controls["producer_module_sha256"] != pins.producer_sha256
        || controls["execution_controls_module_sha256"] != pins.transport_sha256
        || (ca_bundle_pin.is_some()
            && (controls["transport_configuration"]["ca_bundle_sha256"] != json!(ca_bundle_pin)
                || controls["transport_configuration"]["tls_verification"] != "pinned-public-ca"))
        || ![
            "stage_uuid",
            "source_revision",
            "protocol_sha256",
            "cohorts_sha256",
        ]
        .iter()
        .all(|key| controls[*key] == schedule[*key])
    {
        return Err(
            "retained protected capture inventory binding mismatch or incomplete stage".into(),
        );
    }
    let operations = schedule["operations"]
        .as_array()
        .ok_or("capture operations missing")?;
    let sources = pipeline["capture_manifest"]["sources"]
        .as_array()
        .ok_or("capture sources missing")?;
    let rows = inventory["sources"]
        .as_array()
        .filter(|rows| rows.len() == operations.len())
        .ok_or("retained capture inventory source count mismatch")?;
    let mut contexts = BTreeMap::new();
    let mut failures = 0;
    let mut attempts = 0;
    for (index, (row, operation)) in rows.iter().zip(operations).enumerate() {
        if operation["status"] == "pending" {
            if row["attempted"] != true
                || !matches!(
                    row["status"].as_str(),
                    Some("captured" | "source_response_failure")
                )
            {
                return Err(
                    "retained capture source did not attempt its registered operation".into(),
                );
            }
            attempts += 1;
        } else if row["attempted"] != false || row["status"] != operation["status"] {
            return Err(
                "retained capture source disposition differs from the registered schedule".into(),
            );
        }
        if row["status"] == "captured" {
            verify_captured_response(root, pins, operation, row)?;
            let name = format!("context-{:04}.json", index + 1);
            if row["context_artifact"] != name {
                return Err("retained capture context ordinal mismatch".into());
            }
            let pin = row["context_artifact_sha256"]
                .as_str()
                .ok_or("retained capture context pin missing")?;
            let context = read_pinned_file(&root.join(&name), pin, 64_000, true)?;
            let context =
                String::from_utf8(context).map_err(|_| "retained capture context UTF-8 invalid")?;
            contexts.insert(name, context);
        } else {
            if !row["context_artifact"].is_null() {
                return Err("retained unavailable capture has unexpected context".into());
            }
            failures += usize::from(row["status"] == "source_response_failure");
        }
    }
    if inventory["scrape_calls"] != attempts
        || inventory["health_calls"] != 1
        || inventory["owned_http_calls"] != attempts + 1
        || inventory["status"]
            != if failures == 0 {
                "complete"
            } else {
                "complete-with-source-failures"
            }
    {
        return Err("retained capture attempt or failure accounting mismatch".into());
    }
    capture_contexts::project_bound(
        capture_contexts::Input {
            stage_uuid: pins.stage_uuid.into(),
            inventory_json: String::from_utf8(raw)
                .map_err(|_| "retained capture inventory UTF-8 invalid")?,
            inventory_sha256: pins.inventory_sha256.into(),
            context_artifacts: contexts,
        },
        pins.inventory_sha256,
        pins.stage_uuid,
        &manifest_pin,
        sources,
    )
}

fn parse_options(args: &[OsString]) -> Result<BTreeMap<&str, &Path>, String> {
    let mut options = BTreeMap::new();
    let mut args = args.iter();
    while let Some(flag) = args.next() {
        let flag = flag.to_str().ok_or(RETAINED_PAIRS_USAGE)?;
        let value = args
            .next()
            .filter(|value| !value.is_empty())
            .ok_or(RETAINED_PAIRS_USAGE)?;
        if ![
            "--config",
            "--config-sha256",
            "--checkout",
            "--retained-input",
            "--retained-input-sha256",
            "--output-directory",
        ]
        .contains(&flag)
            || options.insert(flag, Path::new(value)).is_some()
        {
            return Err(RETAINED_PAIRS_USAGE.into());
        }
    }
    if options.len() != 6 {
        return Err(RETAINED_PAIRS_USAGE.into());
    }
    Ok(options)
}

pub(super) async fn cli(args: &[OsString]) -> Result<(), String> {
    let options = parse_options(args)?;
    let pin = |flag: &str| options[flag].to_str().ok_or(RETAINED_PAIRS_USAGE);
    let verified = operator_inputs::verify(options["--config"], pin("--config-sha256")?)?;
    if !verified.checkout.frozen_pool_mode
        || verified.config.get("native_frozen_collection").is_none()
    {
        return Err(
            "retained pair preparation requires registered native frozen-pool/1 collection".into(),
        );
    }
    let checkout_root = options["--checkout"];
    operator_checkout::verify_checkout_sources_with_pins(
        checkout_root,
        &verified.checkout.source_revision,
        &verified.checkout.paths,
        &verified.checkout.material_bytes,
        verified.checkout.frozen_pool_mode,
        verified.checkout.source_pins.as_ref(),
    )
    .map_err(str::to_string)?;
    operator_inputs::verify_development_receipt(&verified)?;
    let pins = EvidencePins::read(
        options["--retained-input"],
        pin("--retained-input-sha256")?,
        &verified.config,
    )?;
    let dirs = &verified.checkout.directories;
    let dest = options["--output-directory"];
    let parent = dest.parent().ok_or("retained pair output parent missing")?;
    require_private_absolute(parent)?;
    let checkout_root =
        fs::canonicalize(checkout_root).map_err(|_| "retained pair checkout missing")?;
    if dest.file_name().is_none()
        || dest.starts_with(&checkout_root)
        || dirs.values().any(|root| {
            dest.starts_with(root)
                || fs::canonicalize(root).is_ok_and(|resolved| dest.starts_with(resolved))
        })
    {
        return Err(
            "retained pair output must be outside the checkout and stage custody roots".into(),
        );
    }
    prepare_and_publish(
        &verified,
        &pins,
        pin("--retained-input-sha256")?,
        dest,
        parent,
    )
    .await
}

async fn prepare_and_publish(
    verified: &operator_inputs::VerifiedOperatorInputs,
    pins: &EvidencePins,
    input_pin: &str,
    dest: &Path,
    parent: &Path,
) -> Result<(), String> {
    prepare(verified, pins, input_pin)
        .await?
        .publish(dest, parent)
}

pub(super) struct PairArtifacts {
    pub(super) pair_bytes: Vec<u8>,
    pub(super) material: Vec<u8>,
    pub(super) source_reference: Vec<u8>,
    pub(super) receipt: Vec<u8>,
    #[cfg(target_os = "linux")]
    pub(super) selector: Value,
    #[cfg(target_os = "linux")]
    pub(super) acquired: Vec<Value>,
}

pub(super) async fn prepare(
    verified: &operator_inputs::VerifiedOperatorInputs,
    pins: &EvidencePins,
    input_pin: &str,
) -> Result<PairArtifacts, String> {
    let stage = &pins.stage_uuid;
    let dirs = &verified.checkout.directories;
    let collection = private_child(&dirs["stage_inventory"], &[stage, "collection"])?;
    let mut projected = frozen_collection_selector::prepare_registered_stage(
        &collection,
        &digest(&verified.acquisition_manifest),
        &pins.collection_admission_sha256,
        &pins.collection_evidence_sha256,
    )?;
    let pipeline = projected["pipeline"].take();
    let capture_root = private_child(&dirs["capture_receipts"], &[stage])?;
    let manifest = read_private_file(
        &capture_root.join("source-manifest.json"),
        capture_schedule::MAX_MANIFEST_BYTES,
        true,
    )?;
    if manifest != frozen_pipeline::canonical_line(&pipeline["capture_manifest"])?
        || pipeline["capture_manifest_sha256"] != digest(&manifest)
    {
        return Err("retained capture manifest differs from registered collection sources".into());
    }
    let task_manifest = projected["task_input_manifest_json"]
        .as_str()
        .ok_or("retained collection task manifest missing")?;
    let response_root = private_child(
        &dirs["operator_handoff"],
        &[stage, "late-registration", "responses"],
    )?;
    let active = read_pinned_file(
        &response_root.join("registration-1.receipt"),
        &pins.active_registration_sha256,
        JSON_LIMIT,
        true,
    )?;
    let active = late_registration::verify(
        &verified.artifacts["initial_registration"],
        &active,
        &pins.active_registration_sha256,
        task_manifest.as_bytes(),
        &manifest,
    )?;
    let contexts = capture_context_projection(
        verified,
        &LiveCapturePins {
            stage_uuid: stage,
            source_revision: &pins.source_revision,
            inventory_sha256: &pins.capture_inventory_sha256,
            qualification_sha256: &pins.capture_qualification_sha256,
            producer_sha256: &pins.capture_producer_sha256,
            transport_sha256: &pins.capture_transport_sha256,
        },
        &pipeline,
        &capture_root,
        &manifest,
    )?;
    check_reference_closure(verified, &pins.reference_grade_receipt_sha256)?;
    assemble(
        verified,
        &projected,
        &pipeline,
        &contexts,
        active,
        PairPins {
            inventory: &pins.capture_inventory_sha256,
            terminal: &pins.selector_terminal_sha256,
            registration: &pins.active_registration_sha256,
        },
        json!({
            "retained_input_sha256":input_pin,
            "collection_evidence_sha256":pins.collection_evidence_sha256,
            "reference_grade_receipt_sha256":pins.reference_grade_receipt_sha256,
        }),
    )
    .await
}

pub(super) struct PairPins<'a> {
    pub(super) inventory: &'a str,
    pub(super) terminal: &'a str,
    pub(super) registration: &'a str,
}

pub(super) async fn assemble(
    verified: &operator_inputs::VerifiedOperatorInputs,
    projected: &Value,
    pipeline: &Value,
    contexts: &Value,
    active: Value,
    pins: PairPins<'_>,
    origin: Value,
) -> Result<PairArtifacts, String> {
    let stage = verified.config["stage_uuid"]
        .as_str()
        .ok_or("pair stage missing")?;
    let dirs = &verified.checkout.directories;
    let acquisition = parse_json(&verified.acquisition_manifest)?;
    let cohort = offline_stage::registered_cohort(&acquisition)?;
    let selector = selector_stage::replay_retained(
        projected,
        &acquisition,
        active,
        selector_stage::RetainedSelector {
            result_root: &dirs["selector_results"],
            archive_root: &dirs["selector_archive"],
            terminal_sha256: pins.terminal,
            registration_sha256: pins.registration,
        },
    )
    .await?;
    let pairs = registered_stage::pair_input(&cohort, pipeline, contexts, &selector)?;
    let pair_bytes = canonical(&pairs)?;
    if pair_bytes.len() > answer_pairs::MAX_INPUT_BYTES {
        return Err("retained pair input exceeds its byte bound".into());
    }
    let material = answer_pairs::prepare_material(&pair_bytes, stage)?;
    let source_reference = canonical(&json!({
        "schema":"coverage-answer-source-reference/1", "stage_uuid":stage,
        "capture_inventory_sha256":pins.inventory,
        "selector_terminal_inventory_sha256":pins.terminal,
    }))?;
    let mut receipt = origin;
    receipt.as_object_mut().ok_or("pair provenance missing")?.extend(
        json!({
            "schema":"slopsearx-coverage-retained-pair-evidence/1",
            "status":"retained-paired-inputs-prepared",
            "stage_uuid":stage, "source_revision":verified.checkout.source_revision,
            "config_sha256":verified.config_sha256,
            "active_registration_sha256":pins.registration,
            "capture_inventory_sha256":pins.inventory,
            "selector_terminal_sha256":pins.terminal,
            "answer_pairs_input_sha256":digest(&pair_bytes), "answer_task_material_sha256":digest(&material),
            "answer_source_reference_sha256":digest(&source_reference),
            "authority_created":false, "fresh_execution_authorized":false, "provider_requests":0,
        }).as_object().expect("pair receipt object").clone(),
    );
    Ok(PairArtifacts {
        pair_bytes,
        material,
        source_reference,
        receipt: frozen_pipeline::canonical_line(&receipt)?,
        #[cfg(target_os = "linux")]
        selector,
        #[cfg(target_os = "linux")]
        acquired: projected["operations"]
            .as_array()
            .ok_or("paired acquisition inventory missing")?
            .iter()
            .map(|row| {
                json!({
                    "operation_id": row["operation_id"],
                    "kind": row["kind"],
                    "snapshot_sha256": row["snapshot_sha256"],
                    "facets": row["selector_input"]["facets"],
                })
            })
            .collect(),
    })
}

impl PairArtifacts {
    fn publish(self, dest: &Path, parent: &Path) -> Result<(), String> {
        let Self {
            pair_bytes,
            material,
            source_reference,
            receipt,
            ..
        } = self;
        fs::DirBuilder::new()
            .mode(0o700)
            .create(dest)
            .map_err(|_| "retained pair output directory must be fresh")?;
        for (name, bytes) in [
            ("answer-pairs-input.json", pair_bytes),
            ("answer-task-material.json", material),
            ("answer-source-reference.json", source_reference),
            ("retained-pair-evidence.json", receipt.clone()),
        ] {
            frozen_pools::write_once(&dest.join(name), &bytes)?;
        }
        for path in [dest, parent] {
            fs::File::open(path)
                .and_then(|dir| dir.sync_all())
                .map_err(|_| "retained pair output sync failed")?;
        }
        std::io::stdout()
            .lock()
            .write_all(&receipt)
            .map_err(|_| "retained pair output failed".into())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{
        capture_artifacts::{ArchivedResponse, CaptureArchive, CapturedContext},
        selector_stage::retained::tests::seal_fixture,
    };

    pub(crate) const IDENTITY: &[u8] =
    b"{\"runtime\":{\"model\":\"free\",\"revision\":\"1111111111111111111111111111111111111111\"}}\n";
    pub(crate) const ENDPOINT: &str = "https://capture.example.invalid";
    const PROTOCOL: &[u8] = include_bytes!(
        "../../../../../docs/experiments/evidence/coverage-first-study/registered-2026-10-12-acquisition-v2/protocol.json"
    );
    const INITIAL: &[u8] = include_bytes!(
        "../../../../../docs/experiments/evidence/coverage-first-study/registered-2026-10-12-acquisition-v2/confirmation/initial-registration.json"
    );

    fn mkdir(path: &Path) {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)
            .unwrap();
    }

    pub(crate) async fn retained_pairs_match_registered_task_material(
        root: &Path,
        collection: &Path,
        manifest_raw: &[u8],
        inputs: &Value,
        admission_pin: &str,
        evidence_pin: &str,
    ) {
        mkdir(root);
        let manifest = parse_json(manifest_raw).unwrap();
        let stage = manifest["stage_uuid"].as_str().unwrap();
        let revision = manifest["source_revision"].as_str().unwrap();
        let packet_stage = "25230488-6863-4d17-b2b9-d6143560b530";
        let directories: BTreeMap<String, PathBuf> = [
            "stage_inventory",
            "capture_receipts",
            "operator_handoff",
            "grader_handoff",
            "selector_results",
            "selector_archive",
        ]
        .into_iter()
        .map(|key| (key.to_owned(), root.join(key)))
        .collect();
        for dir in directories
            .values()
            .filter(|dir| !dir.ends_with("capture_receipts"))
        {
            mkdir(dir);
        }
        let retained_collection = directories["stage_inventory"]
            .join(stage)
            .join("collection");
        mkdir(&retained_collection);
        for entry in fs::read_dir(collection).unwrap() {
            let entry = entry.unwrap();
            fs::copy(entry.path(), retained_collection.join(entry.file_name())).unwrap();
        }
        let pipeline = &inputs["pipeline"];
        let capture = frozen_pipeline::canonical_line(&pipeline["capture_manifest"]).unwrap();
        let task_manifest = inputs["task_input_manifest_json"].as_str().unwrap();
        let mut active = parse_json(INITIAL).unwrap();
        active["pins"]["task_input_manifest"] = json!(digest(task_manifest.as_bytes()));
        active["pins"]["source_capture_manifest"] = json!(digest(&capture));
        let active_bytes = canonical(&active).unwrap();
        let active_pin = digest(&active_bytes);
        assert_ne!(active_pin, digest(INITIAL));
        let response_root = directories["operator_handoff"]
            .join(stage)
            .join("late-registration/responses");
        mkdir(&response_root);
        frozen_pools::write_once(&response_root.join("registration-1.receipt"), &active_bytes)
            .unwrap();

        let (producer, transport, fixture_pin) = ("a".repeat(64), "b".repeat(64), "c".repeat(64));
        let schedule =
            capture_schedule::prepare(&capture, &digest(&capture), PROTOCOL, &digest(PROTOCOL))
                .unwrap();
        let mut capture_archive =
            CaptureArchive::create(&directories["capture_receipts"], &schedule, &capture).unwrap();
        let qualification = json!({
            "schema":"coverage-operator-authority-receipt/1", "decision":"allow", "scope":"protected-source-capture",
            "bindings":{
                "stage_uuid":stage,"source_revision":revision,"protocol_sha256":digest(PROTOCOL),
                "candidate_identity_sha256":digest(IDENTITY), "candidate_endpoint_sha256":digest(ENDPOINT.as_bytes()),
                "candidate_endpoint_scheme":"https", "candidate_runtime_revision":"1".repeat(40),
                "capture_module_sha256":producer, "ca_bundle_sha256":null,
            },
            "evidence":{
                "grok_image_digest":format!("sha256:{fixture_pin}"), "grok_config_sha256":fixture_pin,
                "protected_profile_sha256":fixture_pin, "full_boundary_evidence_sha256":fixture_pin,
            },
        });
        let qualification_raw = canonical(&qualification).unwrap();
        let qualification_pin = digest(&qualification_raw);
        let capture_root = directories["capture_receipts"].join(stage);
        frozen_pools::write_once(
            &capture_root.join("protected-capture-qualification.json"),
            &qualification_raw,
        )
        .unwrap();
        let controls = json!({
            "schema":"coverage-capture-execution-controls/1","stage_uuid":stage,"source_revision":revision,
            "protocol_sha256":digest(PROTOCOL),"cohorts_sha256":manifest["cohorts_sha256"],
            "operation_plan_sha256":digest(&capture),"producer_module_sha256":producer,
            "execution_controls_module_sha256":transport,
        });
        let mut qualification_observation = qualification["evidence"].clone();
        for (key, value) in [
            ("status", json!("verified-qualified")),
            ("scope", qualification["scope"].clone()),
            (
                "receipt_file",
                json!("protected-capture-qualification.json"),
            ),
            ("receipt_sha256", json!(qualification_pin)),
            ("bindings", qualification["bindings"].clone()),
        ] {
            qualification_observation[key] = value;
        }
        let text = "Retained café 🦀 excerpt.";
        let context = CapturedContext::from_markdown(text);
        let response = canonical(&json!({"success":true,"data":{"markdown":text}})).unwrap();
        let mut attempts = 0;
        let mut captured = Vec::new();
        let mut rows = Vec::new();
        for (index, op) in schedule["operations"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
        {
            let row = if op["status"] != "pending" {
                json!({"status":op["status"], "attempted":false})
            } else {
                attempts += 1;
                if index != 1 && captured.len() < 2 {
                    let id = op["operation_id"].as_str().unwrap();
                    let receipt_pin = capture_archive
                        .write_response(
                            id,
                            op["request"]["body_sha256"].as_str().unwrap(),
                            ArchivedResponse {
                                complete: true,
                                status: "complete",
                                http_status: Some(200),
                                body: &response,
                            },
                        )
                        .unwrap();
                    let (name, pin) = capture_archive.write_context(index, &context).unwrap();
                    captured.push((index, id));
                    json!({"status":"captured", "attempted":true, "receipt_sha256":receipt_pin,
                    "response_status":200,"response_sha256":digest(&response),"response_body_bytes":response.len(),
                    "response_content_encoding":"identity",
                    "context_artifact":name,"context_artifact_sha256":pin,"context_sha256":context.sha256,
                    "context_characters":context.characters,"context_truncated":context.truncated})
                } else {
                    json!({"status":"source_response_failure","attempted":true})
                }
            };
            rows.push(row);
        }
        assert!(attempts > 2);
        assert_eq!(captured.len(), 2);
        let state = json!({
            "stage_uuid":stage,"source_revision":revision,"source_manifest_sha256":digest(&capture),
            "protocol_sha256":digest(PROTOCOL),"cohorts_sha256":manifest["cohorts_sha256"],"candidate_identity_sha256":digest(IDENTITY),
            "lease_receipt_sha256":fixture_pin, "health_status":"healthy_runtime_match", "status":"complete-with-source-failures",
            "scrape_calls":attempts,"health_calls":1,"owned_http_calls":attempts + 1, "quality_credit":false,
            "protected_capture_qualification":qualification_observation,"execution_control_attestation":controls,
        });
        let inventory_pin = capture_archive.write_inventory(&state, &rows).unwrap();

        let grade_root = directories["grader_handoff"]
            .join("assessment-checkpoints")
            .join(packet_stage)
            .join("closed");
        mkdir(&grade_root);
        let reference_raw = canonical(&json!({
        "schema":"coverage-grade-closure-receipt/1","phase":"preassessment","stage_uuid":packet_stage,
        "status":"complete","submissions":[],"closed_outputs_sha256":fixture_pin,
        "closed_source_outputs_sha256":fixture_pin,"semantic_grade":false,"quality_credit":false,
    })).unwrap();
        frozen_pools::write_once(
            &grade_root.join("grade-closure-receipt.json"),
            &reference_raw,
        )
        .unwrap();
        let terminal = seal_fixture(
            inputs,
            &manifest,
            &active,
            &active_pin,
            &directories["selector_results"],
            &directories["selector_archive"],
        )
        .await;
        let terminal_path =
            directories["selector_results"].join(format!("{stage}.terminal-inventory.json"));
        let terminal_raw = fs::read(&terminal_path).unwrap();
        let verified = operator_inputs::VerifiedOperatorInputs {
            pool_mode: operator_inputs::PoolInputMode::FrozenPool,
            config: json!({"candidate_base_url":ENDPOINT,"stage_uuid":stage,"source_revision":revision,
            "packet_stage_uuid":packet_stage,"native_frozen_collection":{"executable_sha256":fixture_pin}}),
            report: Value::Null,
            checkout: operator_inputs::CheckoutInputs {
                source_revision: revision.to_owned(),
                frozen_pool_mode: true,
                paths: BTreeMap::new(),
                material_bytes: BTreeMap::new(),
                source_pins: None,
                directories,
            },
            artifacts: BTreeMap::from([
                ("initial_registration".into(), INITIAL.to_vec()),
                ("protocol".into(), PROTOCOL.to_vec()),
                ("candidate_identity".into(), IDENTITY.to_vec()),
            ]),
            artifact_sha256: BTreeMap::new(),
            acquisition_manifest: manifest_raw.to_vec(),
            acquisition_plan: Vec::new(),
            config_sha256: fixture_pin.clone(),
        };
        let input = json!({
            "schema":"slopsearx-coverage-retained-pair-input/1","stage_uuid":stage,"source_revision":revision,
            "collection_admission_sha256":admission_pin,"collection_evidence_sha256":evidence_pin,
            "active_registration_sha256":active_pin,"capture_inventory_sha256":inventory_pin,
            "capture_qualification_sha256":qualification_pin,"capture_producer_sha256":producer,"capture_transport_sha256":transport,
            "reference_grade_receipt_sha256":digest(&reference_raw),"selector_terminal_sha256":digest(&terminal_raw),
        });
        let file = root.join("retained-input.json");
        let raw = canonical(&input).unwrap();
        frozen_pools::write_once(&file, &raw).unwrap();
        let digest_input = digest(&raw);
        let mut pins = EvidencePins::read(&file, &digest_input, &verified.config).unwrap();
        let artifacts = prepare(&verified, &pins, &digest_input).await.unwrap();
        let pairs: Value = parse_json(&artifacts.pair_bytes).unwrap();
        let material: Value = parse_json(&artifacts.material).unwrap();
        let receipt: Value = parse_json(&artifacts.receipt).unwrap();
        assert_eq!(
            receipt["answer_pairs_input_sha256"],
            digest(&artifacts.pair_bytes)
        );
        assert_eq!(
            receipt["answer_task_material_sha256"],
            digest(&artifacts.material)
        );
        assert_eq!(receipt["fresh_execution_authorized"], false);
        assert_eq!(receipt["provider_requests"], 0);
        assert_eq!(material["tasks"].as_array().unwrap().len(), 8);
        let sources = pairs[0]["source_id_by_card_id"].as_object().unwrap();
        assert_eq!(
            pairs[0]["captures"][sources["c0"].as_str().unwrap()]["context"],
            text
        );
        assert_eq!(
            pairs[0]["captures"][sources["c1"].as_str().unwrap()]["state"],
            "source_response_failure"
        );
        assert_eq!(pairs[0]["critical_checks"].as_array().unwrap().len(), 4);
        assert_eq!(pairs[7]["orders"]["w0"].as_array().unwrap().len(), 41);
        assert_eq!(pairs[7]["orders"]["w0"][40], "c40");
        let (source_index, id) = captured[1];
        let slot = capture_root.join(id);
        let receipt_path = slot.join("receipt.json");
        let body_path = slot.join("response.bin");
        let receipt_raw = fs::read(&receipt_path).unwrap();
        let inventory_path = capture_root.join("inventory.json");
        let inventory_raw = fs::read(&inventory_path).unwrap();
        let inventory = parse_json(&inventory_raw).unwrap();
        let dest = root.join("refused-pair-output");
        let assert_refused = async |pins: &EvidencePins, message: &str| {
            let error = prepare_and_publish(&verified, pins, &digest_input, &dest, root)
                .await
                .unwrap_err();
            assert!(error.contains(message), "{message}: {error}");
            assert!(matches!(
                fs::symlink_metadata(&dest).unwrap_err().kind(),
                std::io::ErrorKind::NotFound
            ));
        };
        // Leave the pinned inventory and the captured context intact while altering each archive file.
        for (path, original, error) in [
            (
                &receipt_path,
                receipt_raw.as_slice(),
                "retained capture receipt",
            ),
            (&body_path, response.as_slice(), "retained capture response"),
        ] {
            let held = root.join("temporarily-absent-response-artifact");
            fs::rename(path, &held).unwrap();
            assert_refused(&pins, "inventory mismatch").await;
            fs::rename(held, path).unwrap();

            let mut corrupted = original.to_vec();
            corrupted[0] ^= 1;
            fs::write(path, &corrupted).unwrap();
            assert_refused(&pins, error).await;
            fs::write(path, original).unwrap();
        }
        let oversized = vec![b'x'; CAPTURE_RECEIPT_LIMIT + 1];
        fs::write(&receipt_path, oversized).unwrap();
        assert_refused(&pins, "file type or size invalid").await;
        fs::write(&receipt_path, &receipt_raw).unwrap();
        fs::write(
            &body_path,
            vec![b'x'; capture_schedule::MAX_RESPONSE_BYTES + 1],
        )
        .unwrap();
        assert_refused(&pins, "file type or size invalid").await;
        fs::write(&body_path, &response).unwrap();

        // Re-pin the published inventory as well as its receipt to test contents independently of digests.
        let reseal = |inventory: &Value, pins: &mut EvidencePins| {
            let raw = frozen_pipeline::canonical_line(inventory).unwrap();
            pins.capture_inventory_sha256 = digest(&raw);
            fs::write(&inventory_path, raw).unwrap();
        };
        for (field, bad, error) in [
            (
                "operation_id",
                json!(captured[0].1),
                "archive receipt binding mismatch",
            ),
            (
                "request_body_sha256",
                json!("d".repeat(64)),
                "archive receipt binding mismatch",
            ),
            (
                "source_revision",
                json!("f".repeat(40)),
                "archive receipt binding mismatch",
            ),
            (
                "stage_uuid",
                json!(packet_stage),
                "archive receipt binding mismatch",
            ),
            (
                "complete",
                json!(false),
                "requires a complete successful response",
            ),
            (
                "response_body_sha256",
                json!("d".repeat(64)),
                "response inventory mismatch",
            ),
        ] {
            let mut receipt = parse_json(&receipt_raw).unwrap();
            receipt[field] = bad;
            let edited_receipt = frozen_pools::document(&receipt).unwrap();
            fs::write(&receipt_path, &edited_receipt).unwrap();
            let mut edited_inventory = inventory.clone();
            edited_inventory["sources"][source_index]["receipt_sha256"] =
                json!(digest(&edited_receipt));
            reseal(&edited_inventory, &mut pins);
            let reason = if field == "response_body_sha256" {
                format!("retained capture response {id} inventory mismatch")
            } else {
                error.into()
            };
            assert_refused(&pins, &reason).await;
        }
        fs::write(&receipt_path, &receipt_raw).unwrap();
        fs::write(&inventory_path, &inventory_raw).unwrap();
        pins.capture_inventory_sha256 = digest(&inventory_raw);

        let previous = pins.selector_terminal_sha256.clone();
        let mut tampered = terminal.clone();
        tampered["resource_observations"][0]["operation_id"] = json!("foreign-operation");
        let tampered = frozen_pipeline::canonical_line(&tampered).unwrap();
        fs::write(&terminal_path, &tampered).unwrap();
        assert!(
            prepare(&verified, &pins, &digest_input)
                .await
                .err()
                .unwrap()
                .contains("digest")
        );
        pins.selector_terminal_sha256 = digest(&tampered);
        assert!(
            prepare(&verified, &pins, &digest_input)
                .await
                .err()
                .unwrap()
                .contains("retained selector result binding")
        );
        fs::write(&terminal_path, &terminal_raw).unwrap();
        pins.selector_terminal_sha256 = previous;
        pins.active_registration_sha256 = digest(INITIAL);
        assert!(
            prepare(&verified, &pins, &digest_input)
                .await
                .err()
                .unwrap()
                .contains("digest")
        );

        if let Some(path) = std::env::var_os("SSX_RETAINED_PAIRS_DIFFERENTIAL_DIR") {
            let path = PathBuf::from(path);
            let orders = (1..=8)
                .map(|index| {
                    let path = &verified.checkout.directories["selector_results"];
                    let read_order = |arm| {
                        let raw = fs::read(path.join(format!(
                            "{stage}.research-{index:02}-base-{arm}.result.json"
                        )))
                        .unwrap();
                        parse_json(&raw).unwrap()["ordered_ids"].clone()
                    };
                    json!({"w0":read_order("w0"),"candidate":read_order("candidate")})
                })
                .collect::<Vec<_>>();
            for (index, _) in &captured {
                let name = format!("context-{:04}.json", index + 1);
                fs::copy(capture_root.join(&name), path.join(&name)).unwrap();
            }
            for (name, bytes) in [
                (
                    "production-inventory.json",
                    fs::read(capture_root.join("inventory.json")).unwrap(),
                ),
                ("production-pipeline.json", canonical(pipeline).unwrap()),
                (
                    "production-cohort.json",
                    canonical(&manifest["research_cases"]).unwrap(),
                ),
                (
                    "production-selector-orders.json",
                    canonical(&json!(orders)).unwrap(),
                ),
                ("answer-pairs-input.json", artifacts.pair_bytes),
                ("answer-task-material.json", artifacts.material),
            ] {
                frozen_pools::write_once(&path.join(name), &bytes).unwrap();
            }
        }
    }
}
