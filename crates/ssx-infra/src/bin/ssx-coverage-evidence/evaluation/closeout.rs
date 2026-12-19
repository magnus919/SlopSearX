use super::{
    Result,
    calculator::{GATES, Report},
    canonical, canonical_document, digest,
    materials::Materials,
    status,
};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;

pub(super) const NAMES: [&str; 6] = [
    "inventory.json",
    "stage-closeout.json",
    "stage-pending-time.json",
    "gate-input-manifest.json",
    "gate-calculation-receipt.json",
    "resource-evidence.json",
];
pub(super) const LIMITS: [usize; 6] = [4_000_000, 16_384, 32_000, 1_000_000, 128_000, 2_000_000];
pub(super) const FSYNC: &str = "stage start through final decision inventory file and directory fsync; closeout receipt fsync excluded";

pub(super) struct Stage<'a> {
    pub(super) stage_uuid: &'a str,
    pub(super) stage_kind: &'a str,
    pub(super) source_revision: &'a str,
    pub(super) source_closure: Option<&'a str>,
    pub(super) companion: bool,
}

fn same_stage(document: &Value, stage: &Stage<'_>, materials: &Materials) -> bool {
    document["stage_uuid"] == stage.stage_uuid
        && document["source_revision"] == stage.source_revision
        && document["protocol_sha256"] == materials.protocol_pin
        && document["cohorts_sha256"] == materials.cohorts_pin
}

fn flags<'a>(value: &'a Value, names: &[&str]) -> Result<&'a Map<String, Value>> {
    value
        .as_object()
        .filter(|gates| {
            gates.len() == names.len()
                && names.iter().all(|name| {
                    gates
                        .get(*name)
                        .is_some_and(|value| value.is_boolean() || value.is_null())
                })
        })
        .ok_or_else(|| "finalization gate inventory invalid".into())
}

fn time(value: &Value) -> Result<f64> {
    value
        .as_f64()
        .filter(|value| value.is_finite() && *value >= 0.0)
        .ok_or_else(|| "finalization time is not finite and nonnegative".into())
}

/// All documents have already been read through their independently pinned
/// paths. Native closeout also binds the independently recalculated report.
pub(super) fn verify(
    stage: &Stage<'_>,
    materials: &Materials,
    raw: &[Vec<u8>; 6],
    recalculated: Option<&Report>,
) -> Result<Value> {
    if !matches!(stage.stage_kind, "development" | "confirmation") {
        return Err("invalid closeout stage kind".into());
    }
    let documents = raw
        .iter()
        .zip(LIMITS)
        .map(|(bytes, limit)| {
            if bytes.len() > limit || bytes.ends_with(b"\n") {
                return Err("noncanonical or oversized closeout document".into());
            }
            canonical_document(bytes)
        })
        .collect::<Result<Vec<_>>>()?;
    let [inventory, closeout, pending, input, gate, resources] = documents.as_slice() else {
        return Err("incomplete stage closeout evidence".into());
    };
    let [
        inventory_pin,
        closeout_pin,
        pending_pin,
        input_pin,
        gate_pin,
        resource_pin,
    ] = raw.each_ref().map(|bytes| digest(bytes));
    let binding = inventory["preacquisition_binding_sha256"]
        .as_str()
        .filter(|hash| {
            hash.len() == 64
                && hash
                    .bytes()
                    .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
        })
        .ok_or("closeout preacquisition binding missing")?;
    if !same_stage(inventory, stage, materials)
        || !same_stage(pending, stage, materials)
        || !same_stage(closeout, stage, materials)
        || !same_stage(resources, stage, materials)
        || inventory["stage_kind"] != stage.stage_kind
        || closeout["stage_kind"] != stage.stage_kind
        || pending["schema"] != "coverage-stage-pending-time/1"
        || pending["preacquisition_binding_sha256"] != binding
        || closeout["preacquisition_binding_sha256"] != binding
        || inventory["pending_elapsed_meaning"] != "lower-bound-only"
    {
        return Err("finalization stage, source or clock origin mismatch".into());
    }
    for (file_key, pin_key, name, pin) in [
        (
            "pending_time_receipt_file",
            "pending_time_receipt_sha256",
            NAMES[2],
            &pending_pin,
        ),
        (
            "gate_input_manifest_file",
            "gate_input_manifest_sha256",
            NAMES[3],
            &input_pin,
        ),
        (
            "gate_calculation_receipt_file",
            "gate_calculation_receipt_sha256",
            NAMES[4],
            &gate_pin,
        ),
        (
            "resource_evidence_receipt_file",
            "resource_evidence_receipt_sha256",
            NAMES[5],
            &resource_pin,
        ),
    ] {
        if inventory[file_key] != name || inventory[pin_key] != pin.as_str() {
            return Err(format!("closeout inventory does not bind {name}"));
        }
    }
    const FIELDS: [&str; 14] = [
        "schema",
        "stage_uuid",
        "stage_kind",
        "source_revision",
        "protocol_sha256",
        "cohorts_sha256",
        "preacquisition_binding_sha256",
        "final_inventory_sha256",
        "final_inventory_status",
        "final_inventory_terminal_reason",
        "stage_started_monotonic",
        "observed_after_final_inventory_fsync_monotonic",
        "stage_elapsed_seconds",
        "stage_deadline_seconds",
    ];
    let closeout_fields = closeout.as_object().expect("canonical object");
    if closeout_fields.len() != FIELDS.len() + 1
        || FIELDS.iter().any(|key| !closeout_fields.contains_key(*key))
        || closeout["schema"] != "coverage-stage-closeout/2"
        || closeout["measurement_basis"] != FSYNC
        || closeout["final_inventory_sha256"] != inventory_pin
        || closeout["final_inventory_status"] != inventory["status"]
        || closeout["final_inventory_terminal_reason"] != inventory["terminal_reason"]
        || inventory["status"] != "pending-independent-closeout"
        || inventory["gate_result_authoritative"] != false
    {
        return Err("finalization closeout is not the exact non-authoritative v2 inventory".into());
    }
    let start = time(&pending["stage_started_monotonic"])?;
    let lower_at = time(&pending["observed_monotonic"])?;
    let lower = time(&pending["pending_elapsed_seconds"])?;
    let final_at = time(&closeout["observed_after_final_inventory_fsync_monotonic"])?;
    let elapsed = time(&closeout["stage_elapsed_seconds"])?;
    let deadline = time(&pending["stage_deadline_seconds"])?;
    if deadline == 0.0
        || deadline > time(&materials.protocol["phase_limits"]["stage_wall_seconds"])?
        || start != time(&inventory["stage_started_monotonic"])?
        || start != time(&closeout["stage_started_monotonic"])?
        || deadline != time(&closeout["stage_deadline_seconds"])?
        || deadline != time(&inventory["stage_deadline_seconds"])?
        || lower != time(&inventory["pending_elapsed_seconds"])?
        || start > lower_at
        || final_at < lower_at
        || lower != lower_at - start
        || elapsed != final_at - start
        || elapsed < lower
        || lower >= deadline
    {
        return Err("finalization fsync clock or bounds mismatch".into());
    }
    if elapsed >= deadline {
        return Err("finalization deadline reached before durable completion".into());
    }
    let gates = flags(&gate["gates"], GATES)?;
    let gate_status = status(gates);
    let metrics = &inventory["gate_metrics"];
    if gate["schema"] != "coverage-first-gate-calculation-receipt/1"
        || gate["source_stage_uuid"] != stage.stage_uuid
        || gate["input_manifest_sha256"] != input_pin
        || gate["threshold_sha256"] != materials.threshold_pin
        || inventory["thresholds_sha256"] != materials.threshold_pin
        || gate["status"] != gate_status
        || inventory["gate_status"] != gate_status
        || metrics["status"] != gate_status
        || metrics["gates"] != gate["gates"]
        || gate["metrics_sha256"] != digest(&canonical(metrics)?)
        || gate["quality_credit"] != false
        || gate["admission_created"] != false
        || recalculated.is_some_and(|report| &report.receipt != gate || &report.metrics != metrics)
    {
        return Err("finalization gate calculation or metrics do not bind the input".into());
    }
    let (qualification, companion_fields) = verify_companion(
        stage,
        materials,
        inventory,
        input,
        gate,
        metrics,
        gate_status,
    )?;
    if inventory["terminal_reason"]
        != if qualification == "pass" {
            Value::Null
        } else {
            json!(format!("gate-{qualification}"))
        }
    {
        return Err("finalization terminal reason mismatches qualification".into());
    }
    let collector = json!({"schema":"coverage-resource-evidence/1","stage_uuid":resources["stage_uuid"],
        "observations":resources["observations"],"provenance":resources["provenance"]});
    let mut observations = resources["observations"]
        .as_object()
        .cloned()
        .ok_or("resource observations missing")?;
    observations.insert(
        "stage_elapsed_seconds".into(),
        pending["pending_elapsed_seconds"].clone(),
    );
    if input["stage_uuid"] != stage.stage_uuid
        || input["scope"] != "mixed-workload-only"
        || inventory["scope"] != "mixed-workload-only"
        || inventory["gate_scope"] != "mixed-workload-only"
        || input["protocol_sha256"] != materials.protocol_pin
        || input["cohorts_sha256"] != materials.cohorts_pin
        || input["pending_time_receipt_sha256"] != pending_pin
        || input["resource_evidence_receipt_sha256"] != resource_pin
        || input["resource_evidence"] != Value::Object(observations)
        || resources["schema"] != "coverage-resource-evidence/2"
        || !resources["provenance"].is_object()
        || resources["collector_receipt_sha256"] != digest(&canonical(&collector)?)
        || stage.source_closure.is_some_and(|pin| {
            input["source_closure_sha256"] != pin
                || resources["provenance"]["selector_source_closure_sha256"] != pin
        })
    {
        return Err("finalization resource and gate input provenance mismatch".into());
    }
    let decision = match qualification {
        "pass" => "gates-pass-awaiting-independent-decision",
        "fail" => "gates-failed",
        _ => "gates-inconclusive",
    };
    let mut result = json!({
        "schema":"coverage-stage-finalization/1","stage_uuid":stage.stage_uuid,"source_revision":stage.source_revision,
        "protocol_sha256":materials.protocol_pin,"cohorts_sha256":materials.cohorts_pin,"inventory_sha256":inventory_pin,
        "pending_time_receipt_sha256":pending_pin,"gate_calculation_receipt_sha256":gate_pin,"closeout_receipt_sha256":closeout_pin,
        "pending_elapsed_seconds":pending["pending_elapsed_seconds"],"actual_elapsed_seconds":elapsed,
        "actual_time_source":"verified-after-final-inventory-fsync-closeout-receipt","gates":gates,"status":decision,
        "eligible_for_independent_decision":qualification=="pass","product_authorized":false,"admission_created":false,
    });
    if let Some(pin) = stage.source_closure {
        result["source_closure_sha256"] = json!(pin);
    }
    result
        .as_object_mut()
        .expect("fixed finalization result")
        .extend(companion_fields);
    Ok(result)
}

fn verify_companion<'a>(
    stage: &Stage<'_>,
    materials: &Materials,
    inventory: &Value,
    input: &Value,
    gate: &Value,
    metrics: &Value,
    gate_status: &'a str,
) -> Result<(&'a str, Map<String, Value>)> {
    let companion_metrics = &metrics["band_companion"];
    if !stage.companion {
        if [
            "band_companion_sha256",
            "band_companion_status",
            "band_companion_gates",
            "release_qualification_status",
        ]
        .iter()
        .any(|key| {
            gate.get(*key).is_some() || inventory.get(*key).is_some() || input.get(*key).is_some()
        }) || metrics.get("band_companion").is_some()
        {
            return Err("finalization companion was not independently registered".into());
        }
        return Ok((gate_status, Map::new()));
    }
    let expected = ["research_le_40", "research_41_80"]
        .into_iter()
        .flat_map(|band| {
            [
                ("A", "ranking"),
                ("B", "ranking"),
                ("R1", "task_use"),
                ("R2", "task_use"),
            ]
            .into_iter()
            .map(move |(id, kind)| format!("band_{band}_{id}_{kind}"))
        })
        .collect::<Vec<_>>();
    let names = expected.iter().map(String::as_str).collect::<Vec<_>>();
    let gates = flags(&gate["band_companion_gates"], &names)?;
    let companion_status = status(gates);
    let combined = if gate_status == "inconclusive" || companion_status == "inconclusive" {
        "inconclusive"
    } else if gate_status == "fail" || companion_status == "fail" {
        "fail"
    } else {
        "pass"
    };
    if [gate, inventory, input]
        .iter()
        .any(|document| document["band_companion_sha256"] != materials.companion_pin)
        || gate["band_companion_status"] != companion_status
        || inventory["band_companion_status"] != companion_status
        || inventory["release_qualification_status"] != combined
        || companion_metrics["gates"] != gate["band_companion_gates"]
        || companion_metrics["status"] != companion_status
    {
        return Err("finalization band companion status or registration mismatch".into());
    }
    let groups = companion_metrics["groups"]
        .as_object()
        .ok_or("missing companion groups")?;
    if groups.keys().map(String::as_str).collect::<BTreeSet<_>>()
        != BTreeSet::from(["research_le_40", "research_41_80"])
    {
        return Err("finalization companion group inventory mismatch".into());
    }
    for (band, group) in groups {
        let prefix = format!("band_{band}_");
        let band_gates = gates
            .iter()
            .filter(|(name, _)| name.starts_with(&prefix))
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect::<Map<_, _>>();
        if group["status"] != status(&band_gates) {
            return Err("finalization companion group status mismatch".into());
        }
    }
    Ok((
        combined,
        Map::from_iter([
            (
                "band_companion_sha256".into(),
                json!(materials.companion_pin),
            ),
            ("band_companion_status".into(), json!(companion_status)),
            (
                "band_companion_gates".into(),
                gate["band_companion_gates"].clone(),
            ),
            ("release_qualification_status".into(), json!(combined)),
        ]),
    ))
}
