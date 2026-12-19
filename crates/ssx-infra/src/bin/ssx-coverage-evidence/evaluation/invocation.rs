use super::{
    Result,
    calculator::{self, Inputs},
    canonical_document, closeout, materials,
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

const PHASES: [&str; 7] = [
    "acquisition",
    "late-registration",
    "source-capture",
    "reference-closure",
    "selector",
    "paired-answer-material",
    "answer-execution",
];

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
        terminal: Pin,
        configuration: Pin,
        phases: Vec<Pin>,
        selector_terminal: Pin,
        answer_terminal: Pin,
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
        || receipt["submissions"]
            .as_array()
            .is_none_or(|rows| rows.is_empty())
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

fn phase_documents(
    terminal_declaration: &Value,
    pins: &[Pin],
    expected_dir: &Path,
) -> Result<Vec<Value>> {
    let phases = terminal_declaration["phases"]
        .as_array()
        .ok_or("native operator phase inventory missing")?;
    if phases.len() != PHASES.len() || pins.len() != PHASES.len() {
        return Err("native operator phase inventory incomplete".into());
    }
    PHASES
        .into_iter()
        .zip(phases)
        .zip(pins)
        .map(|((phase, row), pin)| {
            let name = format!("phase-{phase}.json");
            if row["phase"] != phase
                || row["status"] != "evidence-retained"
                || row["file"] != name
                || row["sha256"] != pin.sha256
                || pin.path.file_name() != Some(OsStr::new(&name))
                || pin.path.parent() != Some(expected_dir)
            {
                return Err(format!(
                    "native operator phase custody mismatch for {phase}"
                ));
            }
            canonical_document(&pin.read(4_000_000)?)
        })
        .collect()
}

fn verify_origin(manifest: &Manifest, input: &Inputs, binary_pin: &str) -> Result<String> {
    match &manifest.origin {
        Origin::NativeOperator {
            terminal,
            configuration,
            phases,
            selector_terminal,
            answer_terminal,
        } => {
            let bytes = terminal.read(4_000_000)?;
            let declaration = canonical_document(&bytes)?;
            if declaration["schema"] != "coverage-native-operator-execution/1"
                || declaration["status"] != "awaiting-independent-verification"
                || declaration["source_revision"] != manifest.source_revision
                || declaration["stage_uuid"] != manifest.stage_uuid
                || declaration["config_sha256"] != configuration.sha256
                || declaration["executable_sha256"] != binary_pin
                || declaration["authority_created"] != false
                || declaration["quality_credit"] != false
                || declaration["terminal_gate"] != "not-calculated"
                || terminal.path.file_name() != Some(OsStr::new("operator-execution.json"))
            {
                return Err("native operator origin does not match signed stage, source, config or executable".into());
            }
            let original_config = canonical_document(&configuration.read(4_000_000)?)?;
            if original_config["stage_uuid"] != manifest.stage_uuid
                || original_config["packet_stage_uuid"] != manifest.packet_stage_uuid
                || original_config["source_revision"] != manifest.source_revision
                || original_config["stage_kind"] != manifest.stage_kind
            {
                return Err(
                    "native operator origin configuration differs from the evaluated stage".into(),
                );
            }
            let dir = terminal
                .path
                .parent()
                .ok_or("native operator origin directory missing")?;
            custody::private_directory(dir)?;
            let evidence = phase_documents(&declaration, phases, dir)?;
            let selection = canonical_document(&selector_terminal.read(4_000_000)?)?;
            let answer = canonical_document(&answer_terminal.read(4_000_000)?)?;
            let answer_identity = &evidence[6]["execution"];
            if evidence[3]["reference_grade_receipt_sha256"] != manifest.reference_closure.sha256
                || evidence[4]["selector_terminal_sha256"] != selector_terminal.sha256
                || input.selector["terminal_inventory_sha256"] != selector_terminal.sha256
                || selection["stage_uuid"] != manifest.stage_uuid
                || selection["source_revision"] != manifest.source_revision
                || answer_identity["status"]
                    != "complete-structurally-valid-not-semantically-graded"
                || answer_identity["result_sha256"] != answer_terminal.sha256
                || answer["schema"] != "coverage-answer-stage-result/1"
                || answer["stage_uuid"] != manifest.stage_uuid
                || answer["source_revision"] != manifest.source_revision
                || answer["status"] != answer_identity["status"]
                || answer["owned_http_calls"] != answer_identity["owned_http_calls"]
                || answer["terminal_reason"] != Value::Null
                || answer["semantic_grade"] != false
            {
                return Err("independent evaluation is not attached to the retained O07 reference, selector and answer phases".into());
            }
            Ok(terminal.sha256.clone())
        }
        Origin::SyntheticFixture { binding } => {
            let document = canonical_document(&binding.read(16_384)?)?;
            let expected = json!({"schema":"slopsearx-o08-synthetic-evaluation-origin/1","source_revision":manifest.source_revision,
                "stage_uuid":manifest.stage_uuid,"packet_stage_uuid":manifest.packet_stage_uuid,
                "configuration_sha256":manifest.configuration.sha256,"executable_sha256":binary_pin,
                "reference_grade_receipt_sha256":manifest.reference_closure.sha256,
                "answer_grade_receipt_sha256":manifest.answer_closure.sha256,"quality_credit":false,"provider_calls":0});
            if document != expected {
                return Err(
                    "synthetic evaluation origin does not bind the complete sealed input".into(),
                );
            }
            Ok(binding.sha256.clone())
        }
    }
}

fn evaluate(manifest: Manifest, manifest_pin: &str, finalizing: bool) -> Result<Value> {
    if manifest.schema != "slopsearx-o08-evaluation-reservation/1"
        || manifest.provider_class != "synthetic-evaluation"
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
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    let measured = runtime.block_on(source::measure(
        &manifest.checkout,
        &manifest.source_revision,
    ))?;
    runtime.shutdown_timeout(std::time::Duration::from_secs(3));
    if measured["tree_sha256"] != manifest.source_closure_sha256 {
        return Err(
            "independent evaluation source closure does not match the current checkout".into(),
        );
    }
    let build: Build = crate::linux::read_json(&manifest.locked_build.read(64 * 1024)?)?;
    build.toolchain(&manifest.checkout, &manifest.source_revision)?;
    let mut image = Image::open(&manifest.executable, &build)?;
    image.verify_pinned()?;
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
    let input: Inputs = serde_json::from_value(canonical_document(
        &manifest.evaluation_input.read(4_000_000)?,
    )?)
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
            registered["task_id"] != task["task_id"] || registered["intent"] != task["intent"]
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
    let origin = verify_origin(&manifest, &input, &build.binary_sha256)?;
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
        "independent_finalization":independent,"issuer_authenticated":true,"production_authority":false}),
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
        ("evaluate-stage" | "finalize-evaluation", 4) => {
            let manifest_pin = pin("--manifest", "--manifest-sha256")?;
            let key = pin("--issuer-key", "--issuer-key-sha256")?.read(32)?;
            if key.len() != 32 {
                return Err("evaluation issuer public key must be 32 bytes".into());
            }
            let manifest: Manifest = signed(&manifest_pin, &key)?;
            evaluate(
                manifest,
                &manifest_pin.sha256,
                verb == "finalize-evaluation",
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
            "status":"complete","semantic_grade":false,"quality_credit":false,"submissions":[{"fixture":"independent closure"}],
            "closed_outputs_sha256":super::super::digest(b"O07 synthetic preassessment"),
        });
        let stage = "00000000-0000-0000-0000-000000000001";
        assert!(verify_grade_contents(&receipt, "preassessment", stage, &outputs).is_err());
        receipt["closed_outputs_sha256"] = json!(super::super::digest(
            &super::super::canonical(&outputs).unwrap()
        ));
        assert!(verify_grade_contents(&receipt, "preassessment", stage, &outputs).is_ok());
        assert!(verify_grade_contents(&receipt, "answer", stage, &outputs).is_err());
    }
}
