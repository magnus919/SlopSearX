use super::{
    Result, answer_packets,
    calculator::{self, Inputs},
    canonical_document, checkpoint, closeout, host, materials, native, reference_packets,
    synthetic_host,
};
use crate::{
    coverage_evidence_contract::{valid_git_commit, valid_sha256},
    custody,
    linux::{Pin, acquisition::signed},
    operation::Image,
    source::{self, Build},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HostTranscriptPins {
    schema: String,
    expected: host::Expected,
    transcript: Pin,
    packet: Pin,
    response: Pin,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CloseoutPins {
    inventory: Pin,
    closeout: Pin,
    pending_time: Pin,
    gate_input: Pin,
    gate: Pin,
    resource_evidence: Pin,
}

impl CloseoutPins {
    fn read(&self) -> Result<[Vec<u8>; 6]> {
        let pins = [
            &self.inventory,
            &self.closeout,
            &self.pending_time,
            &self.gate_input,
            &self.gate,
            &self.resource_evidence,
        ];
        let root = self
            .inventory
            .path
            .parent()
            .ok_or("closeout directory missing")?;
        custody::private_directory(root)?;
        let contents = pins
            .iter()
            .zip(closeout::NAMES)
            .zip(closeout::LIMITS)
            .map(|((pin, name), limit)| {
                if pin.path.parent() != Some(root) || pin.path.file_name() != Some(OsStr::new(name))
                {
                    return Err(
                        "stage closeout artifacts must be the exact files in one private directory"
                            .into(),
                    );
                }
                pin.read(limit)
            })
            .collect::<Result<Vec<_>>>()?;
        contents
            .try_into()
            .map_err(|_| "closeout artifact inventory incomplete".into())
    }
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Origin {
    NativeOperator {
        selector_terminal: Pin,
    },
    NativeRetainedProfile2 {
        operator_config: Pin,
        retained_input: Pin,
        grade_keys_sha256: String,
        operator_source_closure_sha256: String,
    },
    SyntheticFixture {
        binding: Pin,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: String,
    provider_class: String,
    stage_kind: String,
    stage_uuid: String,
    packet_stage_uuid: String,
    source_revision: String,
    source_closure_sha256: String,
    material_set: String,
    companion_registered: bool,
    checkout: PathBuf,
    executable: PathBuf,
    locked_build: Pin,
    configuration: Pin,
    origin: Origin,
    evaluation_input: Pin,
    gate_input: Pin,
    reference_closure: Pin,
    answer_closure: Pin,
    closeout: Option<CloseoutPins>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ArchivedManifest {
    schema: String,
    checkout: PathBuf,
    material_set: String,
    stage_kind: String,
    stage_uuid: String,
    source_revision: String,
    source_closure_sha256: Option<String>,
    companion_registered: bool,
    closeout: CloseoutPins,
}

fn valid_stage(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(index, value)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                value == b'-'
            } else {
                value.is_ascii_digit() || matches!(value, b'a'..=b'f')
            }
        })
}

fn source_identity(stage: &str, revision: &str, closure: Option<&str>) -> Result<()> {
    if !valid_stage(stage)
        || revision.len() != 40
        || !valid_git_commit(revision)
        || closure.is_some_and(|pin| !valid_sha256(pin))
    {
        return Err("invalid evidence stage or exact source identity".into());
    }
    Ok(())
}

fn verify_grade_contents(receipt: &Value, phase: &str, stage: &str, outputs: &Value) -> Result<()> {
    if receipt["schema"] != "coverage-grade-closure-receipt/1"
        || receipt["phase"] != phase
        || receipt["stage_uuid"] != stage
        || receipt["status"] != "complete"
        || receipt["semantic_grade"] != false
        || receipt["quality_credit"] != false
        || receipt["closed_outputs_sha256"] != super::digest(&super::canonical(outputs)?)
        || receipt["submissions"] != json!([{"fixture":"independent sealed synthetic assessment"}])
        || receipt.get("closed_source_outputs_sha256") != Some(&Value::Null)
    {
        return Err(
            "independently sealed grade closure does not bind the exact phase and outputs".into(),
        );
    }
    Ok(())
}

fn grade_closure(pin: &Pin, phase: &str, stage: &str, outputs: &Value) -> Result<()> {
    verify_grade_contents(
        &canonical_document(&pin.read(256_000)?)?,
        phase,
        stage,
        outputs,
    )
}

fn verify_synthetic_scope(input: &Value) -> Result<()> {
    let oracle = super::decode(super::GATE_ORACLE)?;
    let expected = &oracle["input"];
    for field in [
        "tasks",
        "navigation",
        "task_catalogs",
        "reference_outputs",
        "stability_orders",
        "navigation_observations",
    ] {
        if input[field] != expected[field] {
            return Err(format!(
                "input differs from the exact synthetic evaluation oracle: {field}"
            ));
        }
    }
    for (field, binding) in [
        ("selector", "reference_grade_receipt_sha256"),
        ("answer_outputs", "preassessment_receipt_sha256"),
    ] {
        let mut sealed = expected[field].clone();
        sealed[binding] = input[field][binding].clone();
        if input[field] != sealed {
            return Err(format!(
                "input differs from the exact synthetic evaluation oracle: {field}"
            ));
        }
    }
    Ok(())
}

fn synthetic_origin(manifest: &Manifest) -> Result<&Pin> {
    match &manifest.origin {
        Origin::SyntheticFixture { binding } => Ok(binding),
        Origin::NativeRetainedProfile2 { .. } => {
            Err("expected an isolated synthetic evaluation origin".into())
        }
        Origin::NativeOperator { selector_terminal } => {
            let terminal = canonical_document(&selector_terminal.read(4_000_000)?)?;
            let valid_rows = super::resources::operation_schedule()
                .into_iter()
                .map(|id| json!({"operation_id":id,"state":"complete-success"}))
                .collect::<Vec<_>>();
            if terminal["schema"] != "coverage-jev-terminal-inventory/1"
                || terminal["stage_uuid"] != manifest.stage_uuid
                || terminal["source_revision"] != manifest.source_revision
                || terminal["status"] != "all-registered-calls-complete"
                || terminal["all_calls_complete"] != true
                || terminal.get("terminal_reason") != Some(&Value::Null)
                || terminal["operations"] != json!(valid_rows)
            {
                return Err(
                    "retained native selector terminal identity or complete schedule is invalid"
                        .into(),
                );
            }
            Err("native operator scoring is unavailable without independent retained selector and grade closure evidence".into())
        }
    }
}

fn verify_origin(manifest: &Manifest, binding: &Pin, binary_pin: &str) -> Result<String> {
    let document = canonical_document(&binding.read(16_384)?)?;
    let expected = json!({"schema":"slopsearx-o08-synthetic-evaluation-origin/1","source_revision":manifest.source_revision,
        "stage_uuid":manifest.stage_uuid,"packet_stage_uuid":manifest.packet_stage_uuid,
        "configuration_sha256":manifest.configuration.sha256,"executable_sha256":binary_pin,
        "reference_grade_receipt_sha256":manifest.reference_closure.sha256,
        "answer_grade_receipt_sha256":manifest.answer_closure.sha256,"quality_credit":false,"provider_calls":0});
    if document != expected {
        return Err("synthetic evaluation origin does not bind the complete sealed input".into());
    }
    Ok(binding.sha256.clone())
}

fn evaluate(
    manifest: Manifest,
    manifest_pin: &str,
    finalizing: bool,
    grader_keys: Option<&Pin>,
    issuer: &[u8],
) -> Result<Value> {
    if manifest.schema != "slopsearx-o08-evaluation-reservation/1"
        || !matches!(
            manifest.provider_class.as_str(),
            "synthetic-evaluation" | "retained-profile2-evaluation"
        )
        || !valid_stage(&manifest.packet_stage_uuid)
        || manifest.packet_stage_uuid == manifest.stage_uuid
        || !matches!(manifest.stage_kind.as_str(), "development" | "confirmation")
        || manifest.executable.file_name() != Some(OsStr::new("ssx-coverage-replay"))
    {
        return Err("invalid independent evaluation reservation".into());
    }
    source_identity(
        &manifest.stage_uuid,
        &manifest.source_revision,
        Some(&manifest.source_closure_sha256),
    )?;
    let native_mode = matches!(manifest.origin, Origin::NativeRetainedProfile2 { .. });
    if native_mode != grader_keys.is_some()
        || (manifest.provider_class == "retained-profile2-evaluation") != native_mode
        || (native_mode && finalizing)
    {
        return Err("native retained observations require independently pinned graders and cannot finalize pending stage settlement".into());
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    let measured = runtime.block_on(async {
        let source = source::measure(&manifest.checkout, &manifest.source_revision).await?;
        if source["tree_sha256"] != manifest.source_closure_sha256 {
            return Err("independent evaluation source closure does not match the current checkout".into());
        }
        let build: Build = crate::linux::read_json(&manifest.locked_build.read(64 * 1024)?)?;
        build.toolchain(&manifest.checkout, &manifest.source_revision)?;
        let mut image = Image::open(&manifest.executable, &build)?;
        image.verify_pinned()?;
        let projection = match &manifest.origin {
            Origin::NativeRetainedProfile2 { operator_config, retained_input, .. } => {
                if !native::valid_pin(operator_config) || !native::valid_pin(retained_input) {
                    return Err("retained operator config or input pin invalid".into());
                }
                let (raw, mut observed) = image.run_retained(
                    &manifest.checkout, operator_config, retained_input, None,
                ).await?;
                if observed.exit_code != 0
                    || observed.executable_sha256 != build.binary_sha256
                    || observed.finished_unix_ms < observed.started_unix_ms
                    || observed.monotonic_elapsed_ms > crate::operation::MAX_PROCESS_MS
                {
                    return Err("measured retained operator did not complete within its observation boundary".into());
                }
                observed.reservation_sha256 = manifest_pin.to_owned();
                Some((canonical_document(&raw)?, observed))
            }
            _ => {
                synthetic_origin(&manifest)?;
                None
            }
        };
        Ok::<_, String>((build, image, projection))
    });
    runtime.shutdown_timeout(crate::operation::REAP_TIMEOUT);
    let (build, image, derived) = measured?;
    let materials = materials::load(&manifest.checkout, &manifest.material_set)?;
    let configuration = canonical_document(&manifest.configuration.read(4_000_000)?)?;
    if configuration
        != json!({"schema":"slopsearx-o08-evaluation-config/1","stage_uuid":manifest.stage_uuid,
        "packet_stage_uuid":manifest.packet_stage_uuid,"stage_kind":manifest.stage_kind,
        "source_revision":manifest.source_revision,"material_lock_sha256":materials.lock_pin,
        "protocol_sha256":materials.protocol_pin,"cohorts_sha256":materials.cohorts_pin,
        "companion_registered":manifest.companion_registered})
    {
        return Err("independent evaluation configuration or material lock mismatch".into());
    }
    let input_document = canonical_document(&manifest.evaluation_input.read(4_000_000)?)?;
    let (origin, execution) = match (&manifest.origin, derived, grader_keys) {
        (
            Origin::NativeRetainedProfile2 {
                operator_config,
                retained_input,
                grade_keys_sha256,
                operator_source_closure_sha256,
            },
            Some((projection, observed)),
            Some(key_pin),
        ) => {
            if key_pin.sha256 != *grade_keys_sha256
                || projection["schema"] != "slopsearx-coverage-retained-evaluation-derivation/1"
                || projection["config_sha256"] != operator_config.sha256
                || projection["retained_input_sha256"] != retained_input.sha256
                || projection["source_revision"] != manifest.source_revision
                || projection["source_closure_sha256"] != *operator_source_closure_sha256
                || !valid_sha256(operator_source_closure_sha256)
                || projection["stage_uuid"] != manifest.stage_uuid
                || projection["packet_stage_uuid"] != manifest.packet_stage_uuid
                || projection["executable_sha256"] != build.binary_sha256
                || projection["protocol_sha256"] != materials.protocol_pin
                || projection["cohorts_sha256"] != materials.cohorts_pin
                || projection["reference_grade_receipt_sha256"] != manifest.reference_closure.sha256
                || projection["pool_input_mode"] != "frozen-pool/1"
                || projection["authority_created"].as_bool() != Some(false)
                || projection["quality_credit"].as_bool() != Some(false)
                || projection["provider_requests"].as_u64() != Some(0)
            {
                return Err(
                    "retained origin projection does not bind the locked profile-2 study".into(),
                );
            }
            let keys = native::GradeKeys::read(key_pin, issuer)?;
            native::verify(
                &projection,
                &input_document,
                &manifest.reference_closure,
                &manifest.answer_closure,
                &keys,
            )?;
            let projection_pin = super::digest(&super::canonical(&projection)?);
            (
                retained_input.sha256.clone(),
                Some(json!({
                    "projection_sha256":projection_pin, "observation":observed, "provider_requests":0,
                    "reference_grade_receipt_sha256":manifest.reference_closure.sha256,
                    "answer_grade_receipt_sha256":manifest.answer_closure.sha256,
                    "independent_grader_keys_sha256":grade_keys_sha256,
                    "native_resource_settlement":"not-established",
                })),
            )
        }
        (_, None, None) => {
            verify_synthetic_scope(&input_document)?;
            let binding = synthetic_origin(&manifest)?;
            let origin = verify_origin(&manifest, binding, &build.binary_sha256)?;
            (origin, None)
        }
        _ => return Err("invalid retained evaluation execution binding".into()),
    };
    let input: Inputs = serde_json::from_value(input_document)
        .map_err(|_| "independent evaluation input shape invalid")?;
    if input.stage_kind != manifest.stage_kind
        || input.source_stage_uuid != manifest.stage_uuid
        || input.packet_stage_uuid != manifest.packet_stage_uuid
        || input.reference_grade_receipt_sha256 != manifest.reference_closure.sha256
        || input.answer_grade_receipt_sha256 != manifest.answer_closure.sha256
    {
        return Err("evaluation input ascription differs from the signed reservation".into());
    }
    let stage = materials.cohorts["stages"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|row| row["stage"] == manifest.stage_kind)
        .ok_or("registered cohort stage missing")?;
    let research = stage["research_cases"]
        .as_array()
        .ok_or("registered research cases missing")?;
    let navigation = stage["navigation_targets"]
        .as_array()
        .ok_or("registered navigation cases missing")?;
    if research.len() != input.tasks.len()
        || navigation.len() != input.navigation.len()
        || research.iter().zip(&input.tasks).any(|(registered, task)| {
            registered["task_id"] != task["task_id"]
                || registered["intent"] != task["intent"]
                || (native_mode && registered["pool_plan"]["band"] != task["band"])
        })
        || navigation
            .iter()
            .zip(&input.navigation)
            .any(|(registered, task)| {
                registered["target_id"] != task["task_id"]
                    || registered["target_url"] != task["target_url"]
            })
    {
        return Err("evaluated tasks do not match the exact registered cohort and order".into());
    }
    if !native_mode {
        grade_closure(
            &manifest.reference_closure,
            "preassessment",
            &manifest.packet_stage_uuid,
            &input.reference_outputs,
        )?;
        grade_closure(
            &manifest.answer_closure,
            "answer",
            &manifest.packet_stage_uuid,
            &input.answer_outputs,
        )?;
    }
    let gate_input = canonical_document(&manifest.gate_input.read(1_000_000)?)?;
    if gate_input["stage_uuid"] != manifest.stage_uuid
        || gate_input["scope"] != "mixed-workload-only"
        || gate_input["source_closure_sha256"] != manifest.source_closure_sha256
        || gate_input["protocol_sha256"] != materials.protocol_pin
        || gate_input["cohorts_sha256"] != materials.cohorts_pin
        || gate_input["evaluation_inputs_sha256"] != manifest.evaluation_input.sha256
        || gate_input["origin_sha256"] != origin
        || gate_input["resource_evidence"] != input.resource_evidence
        || (manifest.companion_registered
            && gate_input["band_companion_sha256"] != materials.companion_pin)
        || (!manifest.companion_registered && gate_input.get("band_companion_sha256").is_some())
    {
        return Err(
            "frozen gate input does not bind the independently sealed origin, stage and resources"
                .into(),
        );
    }
    let report = calculator::calculate(
        &input,
        &materials,
        &manifest.gate_input.sha256,
        manifest.companion_registered,
    )?;
    let independent = if finalizing {
        let pins = manifest
            .closeout
            .ok_or("independent closeout pins are missing")?;
        if pins.gate_input.sha256 != manifest.gate_input.sha256 {
            return Err("closeout uses a different frozen gate input".into());
        }
        let stage = closeout::Stage {
            stage_uuid: &manifest.stage_uuid,
            stage_kind: &manifest.stage_kind,
            source_revision: &manifest.source_revision,
            source_closure: Some(&manifest.source_closure_sha256),
            companion: manifest.companion_registered,
        };
        Some(closeout::verify(
            &stage,
            &materials,
            &pins.read()?,
            Some(&report),
        )?)
    } else {
        None
    };
    image.verify_named_path()?;
    Ok(
        json!({"schema":"slopsearx-o08-native-evaluation/1","source_revision":manifest.source_revision,
        "source_closure_sha256":manifest.source_closure_sha256,"binary_sha256":build.binary_sha256,
        "stage_uuid":manifest.stage_uuid,"origin_sha256":origin,"reservation_sha256":manifest_pin,
        "material_lock_sha256":materials.lock_pin,"gate_receipt":report.receipt,"metrics":report.metrics,
        "independent_finalization":independent,"retained_execution":execution,
        "issuer_authenticated":true,"production_authority":false}),
    )
}

pub(crate) fn dispatch(verb: &str, flags: &BTreeMap<&OsStr, &OsStr>) -> Result<Value> {
    let arg = |name: &str| {
        flags
            .get(OsStr::new(name))
            .copied()
            .ok_or_else(|| format!("missing {name}"))
    };
    let pin = |name: &str, digest: &str| -> Result<Pin> {
        let hash = arg(digest)?
            .to_str()
            .filter(|pin| valid_sha256(pin))
            .ok_or("invalid independent SHA-256")?;
        Ok(Pin {
            path: PathBuf::from(arg(name)?),
            sha256: hash.into(),
        })
    };
    match (verb, flags.len()) {
        ("run-synthetic-grader", 3) => {
            let manifest = pin("--manifest", "--manifest-sha256")?;
            let inputs: synthetic_host::Fixture =
                serde_json::from_value(canonical_document(&manifest.read(2_000_000)?)?)
                    .map_err(|_| "synthetic grader input manifest is invalid")?;
            let reactor = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|error| error.to_string())?;
            let result = reactor.block_on(synthetic_host::run(inputs, Path::new(arg("--bundle")?)));
            reactor.shutdown_timeout(crate::operation::REAP_TIMEOUT);
            result
        }
        ("prepare-answer-packets", 3) => {
            let manifest = pin("--manifest", "--manifest-sha256")?;
            let inputs: answer_packets::AnswerPins =
                serde_json::from_value(canonical_document(&manifest.read(2_000_000)?)?)
                    .map_err(|_| "answer packet input manifest is invalid")?;
            answer_packets::prepare(inputs, Path::new(arg("--bundle")?))
        }
        ("prepare-reference-packets", 3) => {
            let manifest = pin("--manifest", "--manifest-sha256")?;
            let inputs: reference_packets::ReferencePins =
                serde_json::from_value(canonical_document(&manifest.read(2_000_000)?)?)
                    .map_err(|_| "reference packet input manifest is invalid")?;
            reference_packets::prepare(inputs, Path::new(arg("--bundle")?))
        }
        ("prepare-grader-handoff", 3) => {
            let manifest = pin("--manifest", "--manifest-sha256")?;
            let prepared: checkpoint::PreparedPins =
                serde_json::from_value(canonical_document(&manifest.read(2_000_000)?)?)
                    .map_err(|_| "prepared grader input manifest is invalid")?;
            checkpoint::prepare(prepared, Path::new(arg("--bundle")?))
        }
        ("seal-grader-handoff", 2) => {
            let manifest = pin("--manifest", "--manifest-sha256")?;
            let completed: checkpoint::CompletedPins =
                serde_json::from_value(canonical_document(&manifest.read(2_000_000)?)?)
                    .map_err(|_| "grader results input manifest is invalid")?;
            checkpoint::seal(completed)
        }
        ("verify-grader-handoff", 2) => {
            let manifest = pin("--manifest", "--manifest-sha256")?;
            let inputs: checkpoint::VerificationPins =
                serde_json::from_value(canonical_document(&manifest.read(2_000_000)?)?)
                    .map_err(|_| "grader verification manifest is invalid")?;
            checkpoint::verify(inputs)
        }
        ("preview-provider-schema", 2) => super::provider_schema::preview(crate::linux::Pin {
            path: std::path::PathBuf::from(arg("--packet")?),
            sha256: arg("--packet-sha256")?
                .to_str()
                .ok_or("invalid packet SHA-256")?
                .into(),
        }),
        ("verify-host-transcript", 2) => {
            let manifest = pin("--manifest", "--manifest-sha256")?;
            let pins: HostTranscriptPins =
                serde_json::from_value(canonical_document(&manifest.read(2_000_000)?)?)
                    .map_err(|_| "host transcript manifest is invalid")?;
            if pins.schema != "slopsearx-o08-host-transcript-input/1" {
                return Err("host transcript manifest schema is not supported".into());
            }
            host::verify(
                &pins.transcript.read(host::TRANSCRIPT_CAP)?,
                &pins.packet.read(host::PACKET_CAP)?,
                &pins.response.read(host::RESPONSE_CAP)?,
                &pins.expected,
            )
        }
        ("audit-method-locks", 1) => materials::verify_all(Path::new(arg("--checkout")?)),
        ("read-historical-finalization", 2) => {
            let pin = pin("--manifest", "--manifest-sha256")?;
            let manifest: ArchivedManifest =
                serde_json::from_value(canonical_document(&pin.read(64 * 1024)?)?)
                    .map_err(|_| "archived finalization manifest is invalid")?;
            if manifest.schema != "slopsearx-o08-historical-finalization/1" {
                return Err("archived finalization schema is not supported".into());
            }
            source_identity(
                &manifest.stage_uuid,
                &manifest.source_revision,
                manifest.source_closure_sha256.as_deref(),
            )?;
            let materials = materials::load(&manifest.checkout, &manifest.material_set)?;
            let stage = closeout::Stage {
                stage_uuid: &manifest.stage_uuid,
                stage_kind: &manifest.stage_kind,
                source_revision: &manifest.source_revision,
                source_closure: manifest.source_closure_sha256.as_deref(),
                companion: manifest.companion_registered,
            };
            let result = closeout::verify(&stage, &materials, &manifest.closeout.read()?, None)?;
            Ok(
                json!({"schema":"slopsearx-o08-historical-finalization-verification/1","historical_receipt":result,
                "manifest_sha256":pin.sha256,"issuer_authenticated":false,"production_authority":false}),
            )
        }
        ("evaluate-stage", 4 | 6) | ("finalize-evaluation", 4) => {
            let manifest_pin = pin("--manifest", "--manifest-sha256")?;
            let key = pin("--issuer-key", "--issuer-key-sha256")?.read(32)?;
            if key.len() != 32 {
                return Err("evaluation issuer public key must be 32 bytes".into());
            }
            let manifest: Manifest = signed(&manifest_pin, &key)?;
            let grader_keys = (flags.len() == 6)
                .then(|| pin("--grader-keys", "--grader-keys-sha256"))
                .transpose()?;
            evaluate(
                manifest,
                &manifest_pin.sha256,
                verb == "finalize-evaluation",
                grader_keys.as_ref(),
                &key,
            )
        }
        _ => Err("invalid native evaluation options".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_preassessment_placeholder_cannot_promote_closed_outputs() {
        let outputs = json!({"cards":{"D27-R01":{}}});
        let mut receipt = json!({
            "schema":"coverage-grade-closure-receipt/1","phase":"preassessment","stage_uuid":"00000000-0000-0000-0000-000000000001",
            "status":"complete","semantic_grade":false,"quality_credit":false,"submissions":[{"fixture":"independent sealed synthetic assessment"}],
            "closed_outputs_sha256":super::super::digest(b"O07 synthetic preassessment"),"closed_source_outputs_sha256":null,
        });
        let stage = "00000000-0000-0000-0000-000000000001";
        assert!(verify_grade_contents(&receipt, "preassessment", stage, &outputs).is_err());
        receipt["closed_outputs_sha256"] = json!(super::super::digest(
            &super::super::canonical(&outputs).unwrap()
        ));
        assert!(verify_grade_contents(&receipt, "preassessment", stage, &outputs).is_ok());
        assert!(verify_grade_contents(&receipt, "answer", stage, &outputs).is_err());
        receipt["submissions"] = json!([{"fixture":"substituted grader"}]);
        assert!(verify_grade_contents(&receipt, "preassessment", stage, &outputs).is_err());
    }
}
