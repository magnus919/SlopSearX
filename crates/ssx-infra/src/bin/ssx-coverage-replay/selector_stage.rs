//! Verify and replay the complete registered selector inventory without dispatch.
use super::{
    coverage_request, coverage_response, read_bounded, response_archive, selector_inputs,
    transport::{digest, is_digest},
    w0_request, w0_response,
};
use selector_inputs::STABILITY_CASES;
#[cfg(unix)]
#[path = "retained_selector.rs"]
pub(super) mod retained;
#[cfg(unix)]
pub(super) use retained::{RetainedSelector, replay_retained};
#[cfg(target_os = "linux")]
#[path = "selector_operator.rs"]
mod operator;
#[cfg(target_os = "linux")]
pub(super) use operator::OperatorSelector;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    path::Path,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Registration {
    schema: String,
    stage_uuid: String,
    stage_kind: String,
    source_revision: String,
    pins: RegistrationPins,
    task_ids: Vec<String>,
    operation_ids: Vec<String>,
    navigation_skip_reasons: [Option<String>; 5],
    #[serde(default)]
    band_companion_sha256: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RegistrationPins {
    acquisition_plan: String,
    answer_assessment_plan: String,
    capture_plan: String,
    coverage_source: String,
    dependency_lock: String,
    production_rerank_source: String,
    protocol: String,
    qualified_source_closure: String,
    reference_manifest: String,
    source_capture_manifest: String,
    task_input_manifest: String,
}

impl RegistrationPins {
    fn binds(&self, manifest: &Value) -> bool {
        [
            &self.acquisition_plan,
            &self.answer_assessment_plan,
            &self.capture_plan,
            &self.coverage_source,
            &self.dependency_lock,
            &self.production_rerank_source,
            &self.protocol,
            &self.qualified_source_closure,
            &self.reference_manifest,
            &self.source_capture_manifest,
            &self.task_input_manifest,
        ]
        .into_iter()
        .all(|pin| is_digest(pin))
            && manifest["acquisition_plan_sha256"] == self.acquisition_plan
            && manifest["protocol_sha256"] == self.protocol
            && manifest["source_closure_sha256"] == self.qualified_source_closure
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ArchiveIndex {
    schema: String,
    stage_uuid: String,
    source_revision: String,
    registration_sha256: String,
    snapshot_index_sha256: String,
    operations: Vec<ArchiveSlot>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ArchiveSlot {
    operation_id: String,
    // Null is an explicit missing response in an interrupted archive.
    receipt_sha256: Value,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Arm {
    W0,
    Coverage,
}

impl Arm {
    fn suffix(self) -> &'static str {
        match self {
            Arm::W0 => "w0",
            Arm::Coverage => "candidate",
        }
    }
}

struct Operation<'a> {
    id: String,
    arm: Arm,
    variant: &'static str,
    acquisition: Option<&'a Value>,
}

fn read_pinned<T: DeserializeOwned>(path: &Path, pin: &str) -> Result<T, String> {
    let raw = read_bounded(path, 64_000)?;
    if !is_digest(pin) || digest(&raw) != pin {
        return Err("selector stage input digest mismatch".into());
    }
    serde_json::from_slice(&raw).map_err(|_| "invalid selector stage input document".into())
}

fn pair<'a>(
    operations: &mut Vec<Operation<'a>>,
    row: &'a Value,
    number: usize,
    variant: &'static str,
) {
    operations.extend([Arm::W0, Arm::Coverage].into_iter().map(|arm| Operation {
        id: format!("research-{number:02}-{variant}-{}", arm.suffix()),
        arm,
        variant,
        acquisition: Some(row),
    }));
}

pub(super) fn expected_registered_operation_ids(
    research_count: usize,
    navigation_skip_reasons: &[Option<String>],
) -> Result<Vec<String>, String> {
    if research_count != 8 || navigation_skip_reasons.len() != 5 {
        return Err("invalid registered selector operation inventory".into());
    }
    let mut ids = vec![
        w0_request::NEUTRAL_ID.to_string(),
        coverage_request::NEUTRAL_ID.to_string(),
    ];
    for ordinal in 1..=research_count {
        ids.push(format!("research-{ordinal:02}-base-w0"));
        ids.push(format!("research-{ordinal:02}-base-candidate"));
    }
    for ordinal in STABILITY_CASES {
        for variant in ["repeat", "rotate"] {
            ids.push(format!("research-{ordinal:02}-{variant}-w0"));
            ids.push(format!("research-{ordinal:02}-{variant}-candidate"));
        }
    }
    for (index, skip) in navigation_skip_reasons.iter().enumerate() {
        match skip.as_deref() {
            None => ids.push(format!("navigation-{:02}-w0", index + 1)),
            Some(
                "production-arity-lt-2" | "production-sensitive-query" | "production-too-long",
            ) => {}
            _ => return Err("invalid registered navigation skip reason".into()),
        }
    }
    Ok(ids)
}

fn schedule<'a>(
    inputs: &'a Value,
    manifest: &Value,
    registration: &Registration,
) -> Result<Vec<Operation<'a>>, String> {
    let acquisitions = inputs["operations"]
        .as_array()
        .ok_or("missing selector acquisition inventory")?;
    let tasks: Vec<_> = acquisitions
        .iter()
        .map(|row| {
            row["operation_id"]
                .as_str()
                .ok_or("invalid acquisition operation ID")
        })
        .collect::<Result<_, _>>()?;
    if registration.schema != "coverage-study-stage-registration/1"
        || manifest["stage"] != registration.stage_kind
        || inputs["stage_uuid"] != registration.stage_uuid
        || inputs["source_revision"] != registration.source_revision
        || tasks != registration.task_ids
        || !registration.pins.binds(manifest)
        || registration
            .band_companion_sha256
            .as_deref()
            .is_some_and(|pin| !is_digest(pin))
    {
        return Err("selector registration does not bind the verified acquisition".into());
    }
    let [research @ .., n1, n2, n3, n4, n5] = acquisitions.as_slice() else {
        return Err("invalid selector acquisition inventory".into());
    };
    let navigation = [n1, n2, n3, n4, n5];
    if research.len() != 8
        || research.iter().any(|row| row["kind"] != "research")
        || navigation.iter().any(|row| row["kind"] != "navigation")
    {
        return Err("invalid selector acquisition inventory".into());
    }
    let mut operations = vec![
        Operation {
            id: w0_request::NEUTRAL_ID.into(),
            arm: Arm::W0,
            variant: "base",
            acquisition: None,
        },
        Operation {
            id: coverage_request::NEUTRAL_ID.into(),
            arm: Arm::Coverage,
            variant: "base",
            acquisition: None,
        },
    ];
    for (index, row) in research.iter().enumerate() {
        pair(&mut operations, row, index + 1, "base");
    }
    for ordinal in STABILITY_CASES {
        for variant in ["repeat", "rotate"] {
            pair(&mut operations, &research[ordinal - 1], ordinal, variant);
        }
    }
    for (index, (row, skip)) in navigation
        .into_iter()
        .zip(&registration.navigation_skip_reasons)
        .enumerate()
    {
        match skip.as_deref() {
            None => operations.push(Operation {
                id: format!("navigation-{:02}-w0", index + 1),
                arm: Arm::W0,
                variant: "base",
                acquisition: Some(row),
            }),
            Some(
                "production-arity-lt-2" | "production-sensitive-query" | "production-too-long",
            ) => {}
            _ => return Err("invalid registered navigation skip reason".into()),
        }
    }
    let expected_ids =
        expected_registered_operation_ids(research.len(), &registration.navigation_skip_reasons)?;
    if !operations
        .iter()
        .map(|op| op.id.as_str())
        .eq(expected_ids.iter().map(String::as_str))
        || expected_ids != registration.operation_ids
    {
        return Err("selector registration operation inventory mismatch".into());
    }
    Ok(operations)
}

#[derive(Deserialize, Serialize)]
struct SelectionResult {
    status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    ordered_ids: Vec<String>,
    operation_input_sha256: String,
    request_sha256: String,
    response_sha256: String,
}

#[derive(Serialize)]
struct Outcome<'a> {
    operation_id: &'a str,
    acquisition_operation_id: Option<&'a str>,
    archive_receipt_sha256: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    replay: Option<SelectionResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    unavailable: Option<&'static str>,
}

#[derive(Default, Serialize)]
struct ResearchOrders {
    w0: Vec<String>,
    candidate: Vec<String>,
}

fn full_order(incumbent: &[Value], order: &[String], arm: Arm) -> Result<Vec<String>, String> {
    let incumbent: Vec<_> = incumbent
        .iter()
        .map(|id| id.as_str().ok_or("invalid incumbent source ID"))
        .collect::<Result<_, _>>()?;
    let length = match arm {
        Arm::W0 => incumbent.len().min(40),
        Arm::Coverage => incumbent.len(),
    };
    let expected: BTreeSet<_> = incumbent[..length].iter().copied().collect();
    if order.len() != length
        || order.iter().map(String::as_str).collect::<BTreeSet<_>>() != expected
    {
        return Err("selector replay order is not a permutation of the registered pool".into());
    }
    let mut full = order.to_vec();
    full.extend(incumbent[length..].iter().map(|id| (*id).to_owned()));
    Ok(full)
}

#[derive(Serialize)]
struct StageReplay<'a> {
    schema: &'static str,
    stage_uuid: &'a str,
    source_revision: &'a str,
    snapshot_index_sha256: &'a str,
    registration_sha256: &'a str,
    archive_index_sha256: &'a str,
    status: &'static str,
    operations: Vec<Outcome<'a>>,
    research_orders: BTreeMap<String, ResearchOrders>,
    provider_requests: u8,
    fresh_execution_authorized: bool,
    quality_credit: bool,
}

struct OperationReplay {
    selection: SelectionResult,
    w0_full_order: Option<Vec<String>>,
    #[cfg(unix)]
    raw: Value,
    #[cfg(unix)]
    request: Value,
}

async fn replay_operation(
    snapshots: &Value,
    snapshot_pin: &str,
    op: &Operation<'_>,
    id: &str,
    archive: &Path,
    receipt_pin: &str,
) -> Result<OperationReplay, String> {
    let (request, raw, w0_full_order) = match op.arm {
        Arm::W0 => {
            let prepared =
                w0_request::prepare_inputs_for_replay(snapshots, snapshot_pin, id, op.variant)?;
            if prepared.receipt["operation_id"] != op.id {
                return Err("W0 request operation does not match the registration".into());
            }
            let replay = w0_response::replay_for_stage(
                &prepared.receipt,
                &prepared.source_pool_ids,
                op.variant,
                archive,
                receipt_pin,
            )
            .await?;
            (prepared.receipt, replay.receipt, Some(replay.full_order))
        }
        Arm::Coverage => {
            let prepared =
                coverage_request::prepare_inputs(snapshots, snapshot_pin, id, op.variant)?;
            if prepared.2 != op.id {
                return Err("coverage request operation does not match the registration".into());
            }
            let request = prepared.0.clone();
            let raw = coverage_response::replay(prepared, op.variant, archive, receipt_pin)?;
            let replay =
                serde_json::from_slice(&raw).map_err(|_| "invalid coverage replay order")?;
            (request, replay, None)
        }
    };
    let mut public = raw.clone();
    if op.arm == Arm::W0 {
        public["ordered_ids"] = raw["ordered_source_ids"].clone();
    }
    let selection = serde_json::from_value(public).map_err(|_| "invalid selector replay order")?;
    #[cfg(not(unix))]
    let _ = request;
    Ok(OperationReplay {
        selection,
        w0_full_order,
        #[cfg(unix)]
        raw,
        #[cfg(unix)]
        request,
    })
}

fn record_order(
    op: &Operation<'_>,
    replay: &OperationReplay,
    research_orders: &mut BTreeMap<String, ResearchOrders>,
) -> Result<bool, String> {
    let result = &replay.selection;
    if let (Some(native_full_order), Some(row)) = (&replay.w0_full_order, op.acquisition) {
        let incumbent = row["selector_input"]["incumbent_order"]
            .as_array()
            .ok_or("missing W0 incumbent order")?;
        if &full_order(incumbent, &result.ordered_ids, Arm::W0)? != native_full_order {
            return Err(format!(
                "selector operation {}: W0 full order differs from its registered prefix",
                op.id
            ));
        }
    }
    let successful = result.status
        == match op.arm {
            Arm::W0 => "applied",
            Arm::Coverage => "selected",
        };
    if successful
        && op.variant == "base"
        && let Some(row) = op.acquisition.filter(|row| row["kind"] == "research")
    {
        let incumbent = row["selector_input"]["incumbent_order"]
            .as_array()
            .ok_or("missing research incumbent order")?;
        let order = full_order(incumbent, &result.ordered_ids, op.arm)?;
        let id = row["operation_id"]
            .as_str()
            .ok_or("missing research operation identity")?;
        let arms = research_orders.entry(id.to_owned()).or_default();
        match op.arm {
            Arm::W0 => arms.w0 = order,
            Arm::Coverage => arms.candidate = order,
        }
    }
    Ok(successful)
}

pub(super) async fn cli(
    snapshots: &Path,
    snapshot_pin: &str,
    registration: &Path,
    registration_pin: &str,
    archive: &Path,
    index: &Path,
    index_pin: &str,
) -> Result<(), String> {
    let (inputs, manifest) = selector_inputs::prepare_with_manifest(snapshots, snapshot_pin)?;
    let result = replay_verified(
        &inputs,
        &manifest,
        snapshot_pin,
        (registration, registration_pin),
        archive,
        (index, index_pin),
    )
    .await?;
    let mut stdout = std::io::stdout().lock();
    serde_json::to_writer(&mut stdout, &result).map_err(|error| error.to_string())?;
    stdout.write_all(b"\n").map_err(|error| error.to_string())?;
    if result["status"] == "complete" {
        Ok(())
    } else {
        Err("selector stage replay inconclusive".into())
    }
}

pub(super) async fn replay_verified(
    inputs: &Value,
    manifest: &Value,
    snapshot_pin: &str,
    registration: (&Path, &str),
    archive: &Path,
    index: (&Path, &str),
) -> Result<Value, String> {
    let (registration, registration_pin) = registration;
    let (index, index_pin) = index;
    let registration: Registration = read_pinned(registration, registration_pin)?;
    let operations = schedule(inputs, manifest, &registration)?;
    let index: ArchiveIndex = read_pinned(index, index_pin)?;
    if index.schema != "slopsearx-coverage-selector-archive-index/1"
        || index.stage_uuid != registration.stage_uuid
        || index.source_revision != registration.source_revision
        || index.registration_sha256 != registration_pin
        || index.snapshot_index_sha256 != snapshot_pin
        || !index
            .operations
            .iter()
            .map(|row| &row.operation_id)
            .eq(operations.iter().map(|op| &op.id))
    {
        return Err("selector archive index binding or operation order mismatch".into());
    }
    let mut archived = BTreeSet::new();
    for slot in &index.operations {
        match &slot.receipt_sha256 {
            Value::Null => (),
            Value::String(pin) if is_digest(pin) => {
                archived.insert(slot.operation_id.as_str());
            }
            _ => return Err("invalid selector archive receipt digest".into()),
        }
    }
    response_archive::verify_stage_inventory(archive, &registration.stage_uuid, &archived)?;

    let mut outcomes = Vec::with_capacity(operations.len());
    let mut research_orders = BTreeMap::<String, ResearchOrders>::new();
    let mut complete = true;
    for (op, slot) in operations.iter().zip(&index.operations) {
        let acquisition_id = op.acquisition.and_then(|row| row["operation_id"].as_str());
        let id = acquisition_id.unwrap_or(&op.id);
        let receipt_pin = slot.receipt_sha256.as_str();
        let unavailable = op.acquisition.is_some_and(|row| {
            !selector_inputs::complete_pool(row)
                || row["selector_input"]["candidates"]
                    .as_array()
                    .is_none_or(|cards| cards.len() < 2)
        });
        let mut outcome = Outcome {
            operation_id: &op.id,
            acquisition_operation_id: acquisition_id,
            archive_receipt_sha256: receipt_pin,
            replay: None,
            unavailable: None,
        };
        if let Some(receipt_pin) = receipt_pin {
            if unavailable {
                return Err(format!(
                    "selector archive slot {} has no eligible acquisition input",
                    op.id
                ));
            }
            let replay = replay_operation(inputs, snapshot_pin, op, id, archive, receipt_pin)
                .await
                .map_err(|error| format!("selector operation {}: {error}", op.id))?;
            complete &= record_order(op, &replay, &mut research_orders)?;
            outcome.replay = Some(replay.selection);
        } else {
            complete = false;
            outcome.unavailable = Some(if unavailable {
                "acquisition_unavailable"
            } else {
                "archive_response_absent"
            });
        }
        outcomes.push(outcome);
    }
    research_orders.retain(|_, pair| !pair.w0.is_empty() && !pair.candidate.is_empty());
    let result = StageReplay {
        schema: "slopsearx-coverage-selector-stage-replay/1",
        stage_uuid: &registration.stage_uuid,
        source_revision: &registration.source_revision,
        snapshot_index_sha256: snapshot_pin,
        registration_sha256: registration_pin,
        archive_index_sha256: index_pin,
        status: if complete { "complete" } else { "inconclusive" },
        operations: outcomes,
        research_orders,
        provider_requests: 0,
        fresh_execution_authorized: false,
        quality_credit: false,
    };
    serde_json::to_value(result).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn w0_permutation_preserves_the_incumbent_tail() {
        let incumbent: Vec<_> = (0..43).map(|i| json!(format!("c{i}"))).collect();
        let mut prefix: Vec<_> = (0..40).rev().map(|i| format!("c{i}")).collect();
        let full = full_order(&incumbent, &prefix, Arm::W0).unwrap();
        assert_eq!(&full[..40], &prefix[..]);
        assert_eq!(&full[40..], ["c40", "c41", "c42"]);
        prefix[1] = String::from("c42");
        assert!(full_order(&incumbent, &prefix, Arm::W0).is_err());
    }

    #[test]
    fn w0_stage_appends_tail_once_for_ranked_and_rotated_fallback_orders() {
        let incumbent: Vec<_> = (0..44).map(|index| json!(format!("c{index}"))).collect();
        let mut ranked_prefix = vec!["c1".to_owned(), "c0".to_owned()];
        ranked_prefix.extend((2..40).map(|index| format!("c{index}")));
        let ranked = full_order(&incumbent, &ranked_prefix, Arm::W0).unwrap();
        assert_eq!(ranked.len(), 44);
        assert_eq!(ranked[..40], ranked_prefix);
        assert_eq!(
            ranked[40..].iter().map(String::as_str).collect::<Vec<_>>(),
            ["c40", "c41", "c42", "c43"]
        );
        assert_eq!(
            ranked.iter().collect::<BTreeSet<_>>().len(),
            incumbent.len()
        );

        let mut rotated_fallback: Vec<_> = (0..40).map(|index| format!("c{index}")).collect();
        rotated_fallback.rotate_left(1);
        let rotated = full_order(&incumbent, &rotated_fallback, Arm::W0).unwrap();
        assert_eq!(rotated.len(), 44);
        assert_eq!(rotated[..40], rotated_fallback);
        assert_eq!(
            rotated[40..].iter().map(String::as_str).collect::<Vec<_>>(),
            ["c40", "c41", "c42", "c43"]
        );
        assert_eq!(
            rotated.iter().collect::<BTreeSet<_>>().len(),
            incumbent.len()
        );
    }
}
