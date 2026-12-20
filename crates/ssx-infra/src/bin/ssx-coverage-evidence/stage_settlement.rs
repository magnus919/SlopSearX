//! Reconcile a frozen-stage execution against an independently signed wire witness.
use super::*;
use crate::coverage_evidence_contract::{
    validate_qualification_binding, validate_runtime_receipt, validate_source_receipt,
};
use std::collections::BTreeSet;

const WIRE_LIMIT: usize = 2_000_000;
const BODY_LIMIT: usize = 2_000_001;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settlement {
    schema: String,
    reservation_sha256: String,
    observation_sha256: String,
    stage_uuid: String,
    source_revision: String,
    wire: Pin,
    settled_unix_ms: u64,
    synthetic_nonbillable: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireRow {
    phase: String,
    id: String,
    request_sha256: String,
    response_status: Option<u16>,
    response_sha256: Option<String>,
}

struct Attempt {
    phase: &'static str,
    id: String,
    request: String,
    archive: Option<Archive>,
}

struct Archive {
    complete: bool,
    status: Option<u16>,
    response: String,
    terminal: Value,
}

fn number(value: &Value, name: &str) -> Result<u64> {
    value[name]
        .as_u64()
        .ok_or_else(|| format!("invalid native accounting number: {name}"))
}

fn array<'a>(value: &'a Value, name: &str, cap: u64) -> Result<&'a [Value]> {
    value[name]
        .as_array()
        .filter(|rows| rows.len() as u64 <= cap)
        .map(Vec::as_slice)
        .ok_or_else(|| format!("invalid or excessive native inventory: {name}"))
}

fn operation_id(value: &Value, field: &str) -> Result<String> {
    let id = text(value, field)?;
    if id.len() > 128
        || id.is_empty()
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
    {
        return Err("operation ID cannot name a native archive".into());
    }
    Ok(id.into())
}

fn exact(path: &Path, pin: &str) -> Result<(Value, Vec<u8>)> {
    let raw = custody::pinned(path, pin, Mode::Private, DOCUMENT_LIMIT)?;
    Ok((native_json(&raw)?, raw))
}

fn pinned_artifact(path: &Path, pin: &str, bytes: usize) -> Value {
    json!({"path":path,"sha256":pin,"size_bytes":bytes})
}

fn archive(root: &Path, id: &str, pin: &str, request: &str, context: &Context) -> Result<Archive> {
    let slot = root.join(id);
    let path = slot.join("receipt.json");
    let (receipt, raw) = exact(&path, pin)?;
    if receipt["schema"] != "intent-ranking-response-archive/1"
        || receipt["stage_uuid"] != context.reservation.stage_uuid
        || receipt["source_revision"] != context.reservation.source_revision
        || receipt["operation_id"] != id
        || receipt["request_body_sha256"] != request
        || !valid_sha256(request)
    {
        return Err("response archive is not bound to the measured stage request".into());
    }
    let response = text(&receipt, "response_body_sha256")?.to_owned();
    let body = custody::pinned(
        &slot.join("response.bin"),
        &response,
        Mode::PrivateBytes,
        BODY_LIMIT,
    )?;
    if number(&receipt, "response_body_bytes")? != body.len() as u64 {
        return Err("response archive byte count differs".into());
    }
    Ok(Archive {
        complete: receipt["complete"]
            .as_bool()
            .ok_or("archive completion missing")?,
        status: http_status(&receipt, "http_status")?,
        response,
        terminal: pinned_artifact(&path, pin, raw.len()),
    })
}

fn http_status(document: &Value, field: &str) -> Result<Option<u16>> {
    match document.get(field) {
        Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .filter(|status| (100..=599).contains(status))
            .map(|status| Some(status as u16))
            .ok_or("HTTP status outside protocol bounds".into()),
        None => Err("HTTP status observation absent".into()),
    }
}

fn native_lease(context: &Context, scope: &str, pin: &str, permit: &str) -> Result<()> {
    let stage = &context.reservation.stage_uuid;
    let name = format!(
        "{}.lease.json",
        digest(json!([scope, stage, null]).to_string().as_bytes())
    );
    let (lease, _) = exact(&context.root("lease_root")?.join(name), pin)?;
    if lease
        != json!({
            "schema":"coverage-local-one-shot-lease/1","scope":scope,"stage_uuid":stage,
            "operation_id":null,"permit_sha256":permit,"request_sha256":null,"status":"consumed",
        })
    {
        return Err("native phase lease doesn't match its signed permit".into());
    }
    Ok(())
}

fn acquisition(context: &Context, evidence: &Value, phase: &Approval) -> Result<Vec<Attempt>> {
    let root = context.stage_root.join("collection");
    let (admission, _) = exact(
        &root.join("admission.json"),
        text(evidence, "admission_sha256")?,
    )?;
    native_lease(
        context,
        "frozen-pool-collection",
        text(&admission, "lease_sha256")?,
        &phase.artifacts["permit.json"],
    )?;
    let (frozen, _) = exact(
        &root.join("frozen-pool-evidence.json"),
        text(evidence, "frozen_pool_evidence_sha256")?,
    )?;
    let (collector, _) = exact(
        &root.join("collector-receipt.json"),
        text(&frozen, "collector_receipt_sha256")?,
    )?;
    if collector["stage_uuid"] != context.reservation.stage_uuid
        || collector["source_revision"] != context.reservation.source_revision
        || collector["admission_sha256"] != evidence["admission_sha256"]
        || collector["status"] != evidence["terminal_status"]
    {
        return Err(
            "frozen collection terminal does not bind its stage and durable admission".into(),
        );
    }
    let (ledger, _) = exact(
        &root.join("request-ledger-index.json"),
        text(&collector, "request_ledger_index_sha256")?,
    )?;
    let (plan, _) = exact(
        &root.join("acquisition-plan.json"),
        &phase.artifacts["acquisition-plan.json"],
    )?;
    if plan["schema"] != "coverage-study-acquisition-plan/1"
        || plan["stage_uuid"] != context.reservation.stage_uuid
        || ledger["schema"] != "coverage-frozen-request-ledger-index/1"
        || ledger["stage_uuid"] != context.reservation.stage_uuid
    {
        return Err("raw acquisition call plan or HTTP ledger belongs to another stage".into());
    }
    let plan_ops = array(&plan, "tasks", 13)?;
    if plan_ops.len() != 13 {
        return Err("expected all 13 registered acquisition call-plan tasks".into());
    }
    let mut last_group = 0;
    let mut per_engine = BTreeMap::<(usize, String), u64>::new();
    let mut attempts = Vec::new();
    for (index, row) in array(&ledger, "entries", CAPS[0])?.iter().enumerate() {
        let seq = index + 1;
        let start_file = format!("http-{seq:04}-start.json");
        let final_file = format!("http-{seq:04}-final.json");
        let response_file = format!("http-{seq:04}-response.bin");
        if row["sequence"] != seq
            || row["start_file"] != start_file
            || row["final_file"] != final_file
            || row["raw_response_file"] != response_file
            || row["raw_response_overflow_witness"] != false
        {
            return Err(
                "frozen acquisition archive slot is malformed or lacks a bounded response".into(),
            );
        }
        let (start, start_raw) = exact(&root.join(start_file), text(row, "start_sha256")?)?;
        let final_path = root.join(final_file);
        let (final_row, final_raw) = exact(&final_path, text(row, "final_sha256")?)?;
        for key in [
            "schema",
            "sequence",
            "operation_id",
            "engine",
            "method",
            "host",
            "path",
            "request_sha256",
            "request_bytes",
            "timeout_seconds",
        ] {
            if start.get(key).is_none() || start[key] != final_row[key] {
                return Err("frozen acquisition start and terminal identity differ".into());
            }
        }
        let operation = operation_id(&start, "operation_id")?;
        let engine = operation_id(&start, "engine")?;
        let group = plan_ops
            .iter()
            .position(|slot| slot["task_id"] == operation)
            .ok_or("native acquisition operation outside the signed call plan")?;
        let call_cap = number(&plan_ops[group]["engine_calls"], &engine)?;
        if call_cap == 0 {
            return Err("native acquisition engine outside the signed call plan".into());
        }
        if group < last_group
            || start["schema"] != "coverage-acquisition-http-receipt/1"
            || start["sequence"] != seq
            || start["status"] != "attempted"
            || start["method"] != "GET"
            || row["engine"] != engine
            || row["operation_id"] != operation
            || row["start_bytes"] != start_raw.len()
            || row["final_bytes"] != final_raw.len()
            || row["raw_response_complete"] != final_row["complete"]
        {
            return Err(
                "native acquisition lost its planned grouped order or exact archive binding".into(),
            );
        }
        last_group = group;
        let response = text(row, "raw_response_sha256")?;
        let body = custody::pinned(
            &root.join(response_file),
            response,
            Mode::PrivateBytes,
            BODY_LIMIT,
        )?;
        let complete = final_row["complete"]
            .as_bool()
            .ok_or("missing frozen acquisition archive state")?;
        let dispatched = final_row["dispatched"]
            .as_bool()
            .ok_or("missing frozen acquisition dispatch state")?;
        if number(row, "raw_response_bytes")? != body.len() as u64
            || number(&final_row, "response_bytes")? != body.len() as u64
            || (complete || !body.is_empty()) && final_row["response_sha256"] != response
            || (!complete && body.is_empty()) && !final_row["response_sha256"].is_null()
            || !dispatched && (complete || !body.is_empty())
        {
            return Err("frozen acquisition response bytes or dispatch count differ".into());
        }
        if dispatched {
            let observed = per_engine.entry((group, engine.clone())).or_default();
            *observed = observed
                .checked_add(1)
                .ok_or("physical engine count overflow")?;
            if *observed > call_cap {
                return Err("physical engine calls exceed the signed task limit".into());
            }
            let request = text(&start, "request_sha256")?;
            attempts.push(Attempt {
                phase: "acquisition",
                id: format!("{operation}/{engine}/{request}"),
                request: request.into(),
                archive: Some(Archive {
                    complete,
                    status: http_status(&final_row, "response_status")?,
                    response: response.into(),
                    terminal: pinned_artifact(
                        &final_path,
                        text(row, "final_sha256")?,
                        final_raw.len(),
                    ),
                }),
            });
        }
    }
    if evidence["physical_search_requests"] != attempts.len() {
        return Err("frozen acquisition terminal dispatch counter differs".into());
    }
    Ok(attempts)
}

fn capture(context: &Context, evidence: &Value, phase: &Approval) -> Result<Vec<Attempt>> {
    let root = context
        .root("capture_receipts")?
        .join(&context.reservation.stage_uuid);
    let (inventory, _) = exact(
        &root.join("inventory.json"),
        text(&evidence["capture"], "inventory_sha256")?,
    )?;
    native_lease(
        context,
        "source-capture",
        text(&inventory, "lease_receipt_sha256")?,
        &phase.artifacts["permit.json"],
    )?;
    if inventory["stage_uuid"] != context.reservation.stage_uuid
        || inventory["source_revision"] != context.reservation.source_revision
    {
        return Err("capture inventory belongs to another operator invocation".into());
    }
    let controls = array(
        &inventory["execution_control_attestation"],
        "operations",
        CAPS[1],
    )?;
    let sources = array(&inventory, "sources", CAPS[1] - 1)?;
    if controls.len() != sources.len() + 1 || controls[0]["operation_id"] != "health" {
        return Err("capture controls do not cover the exact health and source inventory".into());
    }
    if inventory["status"] == "terminal-incomplete"
        && (inventory["health_calls"] != 1
            || inventory["scrape_calls"] != 0
            || inventory["owned_http_calls"] != 1
            || !matches!(
                text(&inventory, "health_status")?,
                "health_http_failure" | "terminal_transport_failure"
            )
            || inventory["health_receipt_sha256"].as_str().is_none()
            || controls[0]["transport_dispatch_count"] != 1
            || controls[1..]
                .iter()
                .any(|row| row["transport_dispatch_count"] != 0)
            || sources
                .iter()
                .any(|row| row["attempted"] != false || row["receipt_sha256"].is_string()))
    {
        return Err(
            "cannot release reserved capture capacity after an unproven terminal stop".into(),
        );
    }
    let mut attempts = Vec::new();
    for (index, row) in controls.iter().enumerate() {
        let id = operation_id(row, "operation_id")?;
        let count = number(row, "transport_dispatch_count")?;
        if count > 1 {
            return Err("capture violated its one-attempt claim".into());
        }
        if count == 0 {
            continue;
        }
        let pin = if index == 0 {
            inventory["health_receipt_sha256"].as_str()
        } else {
            sources[index - 1]["receipt_sha256"].as_str()
        };
        let retained = if let Some(pin) = pin {
            let (receipt, _) = exact(&root.join(&id).join("receipt.json"), pin)?;
            let request = text(&receipt, "request_body_sha256")?.to_owned();
            if index == 0 && request != digest(b"") {
                return Err("capture health archive has a different request body".into());
            }
            Some((
                request.clone(),
                archive(&root, &id, pin, &request, context)?,
            ))
        } else {
            None
        };
        attempts.push(Attempt {
            phase: "capture",
            id,
            request: retained
                .as_ref()
                .map(|(pin, _)| pin.clone())
                .unwrap_or_default(),
            archive: retained.map(|(_, archive)| archive),
        });
    }
    if inventory["owned_http_calls"] != attempts.len()
        || evidence["capture"]["owned_http_calls"] != attempts.len()
    {
        return Err("capture dispatch count differs from stage controls".into());
    }
    Ok(attempts)
}

fn selector(
    context: &Context,
    evidence: &Value,
    authority: &Path,
    approval: &Approval,
) -> Result<Vec<Attempt>> {
    let stage = &context.reservation.stage_uuid;
    let results = context.root("selector_results")?;
    let (term, _) = exact(
        &results.join(format!("{stage}.terminal-inventory.json")),
        text(evidence, "selector_terminal_sha256")?,
    )?;
    let (map, _) = exact(
        &authority.join("input-map.json"),
        &approval.artifacts["input-map.json"],
    )?;
    let (permits, _) = exact(
        &authority.join("permits.json"),
        &approval.artifacts["permits.json"],
    )?;
    let operations = array(&term, "operations", CAPS[2])?;
    let plan = array(&map, "operations", CAPS[2])?;
    let permits = array(&permits, "operations", CAPS[2])?;
    let observations = array(&term, "resource_observations", CAPS[2])?;
    if term["stage_uuid"] != *stage
        || term["source_revision"] != context.reservation.source_revision
        || operations.len() != plan.len()
        || operations.len() != permits.len()
    {
        return Err("selector terminal is not the authorized operation roster".into());
    }
    let leases = context.root("lease_root")?;
    let root = context.root("selector_archive")?.join(stage);
    let mut attempts = Vec::new();
    for ((operation, planned), permit) in operations.iter().zip(plan).zip(permits) {
        let id = operation_id(operation, "operation_id")?;
        if planned["operation_id"] != id || permit["operation_id"] != id {
            return Err(
                "selector terminal operation order differs from the signed approvals".into(),
            );
        }
        let request = text(planned, "request_body_sha256")?;
        let marker_name = format!("{stage}.{id}.native-dispatch");
        let marker = optional(&leases.join(&marker_name), METADATA_LIMIT)?;
        if marker.is_none()
            && matches!(
                text(operation, "state")?,
                "not-invoked" | "claimed-without-send"
            )
        {
            continue;
        }
        let marker = marker.ok_or("selector dispatch marker missing")?;
        let claim = custody::read(
            &leases.join(format!("{stage}.{id}.claim.json")),
            Mode::Private,
            METADATA_LIMIT,
        )?;
        let claim: Value = read_json(&claim)?;
        if marker != text(permit, "receipt_sha256")?.as_bytes()
            || claim["schema"] != "coverage-jev-one-shot-claim/1"
            || claim["stage_uuid"] != *stage
            || claim["operation_id"] != id
            || claim["request_body_sha256"] != request
            || claim["operation_input_sha256"] != planned["operation_input_sha256"]
            || claim["permit_sha256"] != permit["receipt_sha256"]
        {
            return Err(
                "selector claim or dispatch commitment differs from the signed request inventory"
                    .into(),
            );
        }
        let kept = if let Some(observed) = observations.iter().find(|row| row["operation_id"] == id)
        {
            let (result, _) = exact(
                &results.join(format!("{stage}.{id}.result.json")),
                text(observed, "result_receipt_sha256")?,
            )?;
            if result["request_body_sha256"] != request
                || result["archive_receipt_sha256"] != observed["archive_receipt_sha256"]
            {
                return Err(
                    "selector result does not bind the independently admitted request".into(),
                );
            }
            Some(archive(
                &root,
                &id,
                text(&result, "archive_receipt_sha256")?,
                request,
                context,
            )?)
        } else if let Some(pin) = operation["response_archive_sha256"].as_str() {
            Some(archive(&root, &id, pin, request, context)?)
        } else {
            None
        };
        attempts.push(Attempt {
            phase: "selector",
            id,
            request: request.into(),
            archive: kept,
        });
    }
    if term["provider_dispatch_count"] != attempts.len()
        || evidence["selector_dispatches"] != attempts.len()
    {
        return Err("selector dispatch counters differ from its one-shot markers".into());
    }
    Ok(attempts)
}

fn answer(
    context: &Context,
    evidence: &Value,
    authority: &Path,
    approval: &Approval,
) -> Result<Vec<Attempt>> {
    let stage = &context.reservation.stage_uuid;
    let leases = context.root("lease_root")?;
    let results = context.root("answer_results")?;
    let (term, _) = exact(
        &results.join(format!("{stage}.answer-terminal-inventory.json")),
        text(&evidence["execution"], "result_sha256")?,
    )?;
    let (permit, _) = exact(
        &authority.join("permit.receipt"),
        &approval.artifacts["permit.receipt"],
    )?;
    let stage_claim_path = leases.join(format!("{stage}.answer-stage.claim.json"));
    let (claim, _) = exact(&stage_claim_path, text(&term, "stage_claim_sha256")?)?;
    let rows = array(&term, "operations", CAPS[3])?;
    let ids = array(&permit["bindings"], "operation_ids", CAPS[3])?;
    let root = context.root("answer_archive")?.join(stage);
    if term["stage_uuid"] != *stage
        || term["source_revision"] != context.reservation.source_revision
        || claim["schema"] != "coverage-answer-one-shot-claim/1"
        || claim["stage_uuid"] != *stage
        || claim["permit_sha256"] != approval.artifacts["permit.receipt"]
        || claim["operation_manifest_sha256"] != permit["bindings"]["operation_manifest_sha256"]
        || rows.len() != ids.len()
    {
        return Err(
            "answer terminal does not bind its permit, ordered plan and one-shot stage claim"
                .into(),
        );
    }
    let mut attempts = Vec::new();
    for (row, planned_id) in rows.iter().zip(ids) {
        let id = operation_id(row, "operation_id")?;
        if *planned_id != id {
            return Err("answer terminal operation order differs from its signed permit".into());
        }
        let name = digest(
            json!(["answer-execution", stage, id])
                .to_string()
                .as_bytes(),
        );
        let marker = optional(
            &leases.join(format!("{name}.native-dispatch")),
            METADATA_LIMIT,
        )?;
        let Some(marker) = marker else {
            if row["archive_receipt_sha256"].is_string() {
                return Err("answer archive present without a dispatch claim".into());
            }
            continue;
        };
        let lease = custody::read(
            &leases.join(format!("{name}.lease.json")),
            Mode::Private,
            METADATA_LIMIT,
        )?;
        let lease_pin = digest(&lease);
        let lease: Value = read_json(&lease)?;
        let request = text(&lease, "request_sha256")?;
        if marker != lease_pin.as_bytes()
            || lease["operation_id"] != id
            || lease["scope"] != "answer-execution"
            || lease["stage_uuid"] != *stage
            || lease["permit_sha256"] != approval.artifacts["permit.receipt"]
            || lease["status"] != "consumed"
            || !array(&term, "operation_lease_receipt_sha256", CAPS[3])?
                .iter()
                .any(|pin| *pin == lease_pin)
        {
            return Err("answer dispatch claim or lease does not bind the permit".into());
        }
        let kept = row["archive_receipt_sha256"]
            .as_str()
            .map(|pin| archive(&root, &id, pin, request, context))
            .transpose()?;
        attempts.push(Attempt {
            phase: "answer",
            id,
            request: request.into(),
            archive: kept,
        });
    }
    if term["owned_http_calls"] != attempts.len()
        || evidence["execution"]["owned_http_calls"] != attempts.len()
    {
        return Err("answer dispatch counters differ from its one-shot markers".into());
    }
    Ok(attempts)
}

fn optional(path: &Path, limit: usize) -> Result<Option<Vec<u8>>> {
    match fs::symlink_metadata(path) {
        Ok(_) => custody::read(path, Mode::Private, limit).map(Some),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err("cannot inspect native one-shot evidence".into()),
    }
}

#[derive(Default)]
struct Accounting {
    settled: u64,
    failures: Vec<Value>,
    unknowns: Vec<Value>,
}

fn reconcile(attempts: &[Attempt], wire: &[WireRow]) -> Result<Accounting> {
    let mut seen = BTreeSet::new();
    let mut next = wire.iter().peekable();
    let mut accounting = Accounting::default();
    for attempt in attempts {
        if !seen.insert((attempt.phase, attempt.id.as_str())) {
            return Err("duplicate native dispatch identity".into());
        }
        let Some(peer) = next.next_if(|peer| peer.phase == attempt.phase && peer.id == attempt.id)
        else {
            if attempt
                .archive
                .as_ref()
                .is_some_and(|archive| archive.complete)
            {
                return Err(
                    "complete native delivery missing from independent ordered exposure".into(),
                );
            }
            accounting.unknowns.push(json!([attempt.phase, attempt.id]));
            continue;
        };
        if !attempt.request.is_empty()
            && (peer.request_sha256 != attempt.request || !valid_sha256(&attempt.request))
        {
            return Err("independent peer request differs from native request commitment".into());
        }
        let Some(archive) = &attempt.archive else {
            accounting.unknowns.push(json!([attempt.phase, attempt.id]));
            continue;
        };
        if !archive.complete {
            accounting.unknowns.push(json!([attempt.phase, attempt.id]));
            continue;
        }
        if peer.response_status != archive.status
            || peer.response_sha256.as_deref() != Some(archive.response.as_str())
        {
            return Err(
                "independent peer terminal does not match complete native response bytes".into(),
            );
        }
        let status = archive
            .status
            .ok_or("completed HTTP archive missing response status")?;
        accounting.settled += 1;
        if !(200..300).contains(&status) {
            accounting.failures.push(json!({"phase":attempt.phase,"operation_id":attempt.id,"http_status":status,"terminal_evidence":archive.terminal}));
        }
    }
    if next.next().is_some() {
        return Err("unmatched or out-of-order peer request".into());
    }
    Ok(accounting)
}

pub(super) fn verify(
    context: &Context,
    bundle: &Path,
    observed_pin: &str,
    observer: Pin,
    settlement: Pin,
) -> Result<Vec<u8>> {
    let observer_bytes = observer.read(32)?;
    if observer_bytes.len() != 32
        || observer.sha256 != context.reservation.observer_key_sha256
        || observer_bytes == context.key
    {
        return Err(
            "O08 settlement must use the separately pinned independent observer key".into(),
        );
    }
    let settlement_sha256 = settlement.sha256.clone();
    let settlement: Settlement = signed(&settlement, &observer_bytes)?;
    let raw = custody::pinned(
        &bundle.join("observation.json"),
        observed_pin,
        Mode::Private,
        METADATA_LIMIT,
    )?;
    let observed: Observation = read_json(&raw)?;
    let claim = context.claim()?;
    if settlement.schema != "slopsearx-o08-frozen-stage-settlement/1"
        || settlement.reservation_sha256 != context.reservation_sha256
        || settlement.observation_sha256 != observed_pin
        || settlement.stage_uuid != context.reservation.stage_uuid
        || settlement.source_revision != context.reservation.source_revision
        || observed.schema != OBSERVATION_SCHEMA
        || observed.operation != OPERATION
        || observed.reservation_sha256 != context.reservation_sha256
        || observed.claim_sha256 != digest(&claim)
        || observed.started_unix_ms < context.reservation.issued_unix_ms
        || observed.started_unix_ms >= context.reservation.deadline_unix_ms
        || observed.finished_unix_ms < observed.started_unix_ms
        || observed.monotonic_elapsed_ms
            > PROCESS_LIMIT.as_millis() as u64 + operation::REAP_TIMEOUT.as_millis() as u64
        || observed.approvals.len() > 6
    {
        return Err("settlement, observation, authority or runtime identity differs".into());
    }
    for name in context.claim_names()? {
        if custody::read(
            &context.root("lease_root")?.join(name),
            Mode::Private,
            METADATA_LIMIT,
        )? != claim
        {
            return Err("durable stage claim differs from the signed reservation".into());
        }
    }
    if custody::read(
        &bundle.join("reservation-claim.json"),
        Mode::Private,
        METADATA_LIMIT,
    )? != claim
    {
        return Err("retained consumption receipt does not match the durable stage claim".into());
    }
    let wire_raw = custody::pinned(
        &settlement.wire.path,
        &settlement.wire.sha256,
        Mode::PrivateBytes,
        WIRE_LIMIT,
    )?;
    let wire: Vec<WireRow> = if wire_raw.is_empty() {
        Vec::new()
    } else {
        read_json(&wire_raw)?
    };
    let phases = ["acquisition", "capture", "selector", "answer"];
    let mut peer_ids = BTreeSet::new();
    let mut previous = 0;
    for row in &wire {
        let index = phases
            .iter()
            .position(|phase| *phase == row.phase)
            .ok_or("unreserved peer phase")?;
        if index < previous
            || !peer_ids.insert((&row.phase, &row.id))
            || !valid_sha256(&row.request_sha256)
            || row.response_status.is_some() != row.response_sha256.is_some()
            || row
                .response_status
                .is_some_and(|status| !(100..=599).contains(&status))
            || row
                .response_sha256
                .as_ref()
                .is_some_and(|pin| !valid_sha256(pin))
        {
            return Err(
                "independent peer log has duplicate, disordered or malformed observations".into(),
            );
        }
        previous = index;
    }
    if wire.len() as u64 > REQUEST_CAP {
        return Err("independent peer witness exceeds the signed request cap".into());
    }
    let verify_at = operation::now_ms()?;
    if settlement.settled_unix_ms < observed.finished_unix_ms
        || settlement.settled_unix_ms > verify_at
    {
        return Err("settlement chronology does not follow the measured stage".into());
    }
    if !observed.complete {
        return unresolved_stage(
            context,
            observed_pin,
            &settlement_sha256,
            verify_at,
            wire.len(),
            "unsealed-stage",
        );
    }
    if observed.executable_sha256 != context.build.binary_sha256
        || observed.image_custody != operation::IMAGE_CUSTODY
        || !observed.reaped
        || observed.exit_code.is_none()
        || observed.finished_unix_ms > context.reservation.deadline_unix_ms
        || observed.monotonic_elapsed_ms > PROCESS_LIMIT.as_millis() as u64
    {
        return Err(
            "sealed observation does not measure the exact stage executable and time window".into(),
        );
    }
    let terminal_pin = observed
        .terminal_sha256
        .as_deref()
        .ok_or("sealed stage lacks terminal digest")?;
    let (report, terminal) = exact(&bundle.join("operator-terminal.json"), terminal_pin)?;
    let output = bundle.join("operator-output");
    for path in [
        output.join("operator-execution.json"),
        context.stage_root.join("operator-execution.json"),
    ] {
        if custody::pinned(&path, terminal_pin, Mode::Private, DOCUMENT_LIMIT)? != terminal {
            return Err("retained operator terminal differs from measured stdout".into());
        }
    }
    if report["schema"] != "coverage-native-operator-execution/1"
        || report["stage_uuid"] != context.reservation.stage_uuid
        || report["source_revision"] != context.reservation.source_revision
        || report["executable_sha256"] != observed.executable_sha256
        || report["config_sha256"] != context.reservation.configuration.sha256
        || report["stage_clock_sha256"] != context.reservation.stage_clock.sha256
        || report["authority_created"] != false
        || report["quality_credit"] != false
        || report["terminal_gate"] != "not-calculated"
    {
        return Err("O07 terminal does not describe the measured frozen stage".into());
    }
    let rows = array(&report, "phases", 7)?;
    if rows.len() != PHASES.len() {
        return Err("native stage phase inventory is incomplete".into());
    }
    // A sealed health-stop prefix proves its single health attempt and
    // unattempted scrapes. All other incomplete phases retain the entire cap.
    let health_stop = observed.exit_code != Some(0)
        && report["status"] == "inconclusive"
        && observed.approvals.len() == 3
        && rows.iter().map(|row| row["status"].as_str()).eq([
            Some("evidence-retained"),
            Some("evidence-retained"),
            Some("terminal-incomplete"),
            Some("not-invoked"),
            Some("not-invoked"),
            Some("not-invoked"),
            Some("not-invoked"),
        ]);
    if rows.iter().any(|row| row["status"] != "evidence-retained") && !health_stop {
        return unresolved_stage(
            context,
            observed_pin,
            &settlement_sha256,
            verify_at,
            wire.len(),
            "incomplete-native-phase",
        );
    }
    let mut approvals = observed.approvals.iter();
    let mut previous = None;
    let mut attempts = Vec::<Attempt>::new();
    for (index, row) in rows.iter().enumerate() {
        let phase = PHASES[index];
        let filename = format!("phase-{phase}.json");
        if row["phase"] != phase {
            return Err("stage terminal reordered its registered phases".into());
        }
        if health_stop && index > 2 {
            if row.as_object().is_none_or(|fields| fields.len() != 2) {
                return Err("uninvoked phase has fabricated terminal evidence".into());
            }
            continue;
        }
        if row["file"] != filename {
            return Err("stage terminal replaced its registered phase evidence".into());
        }
        let (evidence, _) = exact(&output.join(filename), text(row, "sha256")?)?;
        if index == 5 {
            continue;
        }
        let (approval, pin) = context.phase_approval(index, previous)?;
        let expected = approvals
            .next()
            .ok_or("measured phase authorization missing")?;
        let gate = custody::read(
            &bundle.join(format!("{phase}.approval.sha256")),
            Mode::Private,
            65,
        )?;
        if expected != &pin
            || gate != format!("{pin}\n").as_bytes()
            || evidence["authority_response_sha256"] != digest(&context.response(index, &approval)?)
        {
            return Err("native phase receipt differs from its measured authority delivery".into());
        }
        previous = Some(expected.as_str());
        let authority = bundle.join("authority").join(phase);
        let response = context.response(index, &approval)?;
        let response_pin = digest(&response);
        if custody::pinned(
            &authority.join("response.json"),
            &response_pin,
            Mode::Private,
            METADATA_LIMIT,
        )? != response
            || custody::read(&authority.join("response.sha256"), Mode::Private, 65)?
                != format!("{response_pin}\n").as_bytes()
        {
            return Err(
                "retained phase authority publication differs from the signed response".into(),
            );
        }
        for (name, pin) in &approval.artifacts {
            custody::pinned(&authority.join(name), pin, Mode::Private, DOCUMENT_LIMIT)?;
        }
        let found = match index {
            0 => acquisition(context, &evidence, &approval),
            2 => capture(context, &evidence, &approval),
            4 => selector(context, &evidence, &authority, &approval),
            6 => answer(context, &evidence, &authority, &approval),
            _ => Ok(Vec::new()),
        }
        .map_err(|error| format!("{phase} settlement: {error}"))?;
        if health_stop
            && index == 2
            && (found.len() != 1
                || found[0].id != "health"
                || found[0].archive.is_none()
                || evidence["capture"]["status"] != "terminal-incomplete")
        {
            return Err(
                "capture health stop does not prove exclusive ownership of its only dispatch"
                    .into(),
            );
        }
        let cap = match index {
            0 => CAPS[0],
            2 => CAPS[1],
            4 => CAPS[2],
            6 => CAPS[3],
            _ => 0,
        };
        if found.len() as u64 > cap {
            return Err("native phase exceeds its independently reserved dispatch limit".into());
        }
        attempts.extend(found);
    }
    if approvals.next().is_some() {
        return Err("extra measured approval lacks an exact native phase".into());
    }
    // Collectors may race delivery within an acquisition fan-out. Match the
    // full operation/engine commitments in that group and retain all later
    // phase ordering. A different group cannot be introduced by the peer.
    let acquisition_count = attempts
        .iter()
        .take_while(|row| row.phase == "acquisition")
        .count();
    if acquisition_count > 0 {
        order_acquisition(&mut attempts[..acquisition_count], &wire)?;
    }
    let accounting = reconcile(&attempts, &wire)?;
    let dispatched = attempts.len() as u64;
    let released = REQUEST_CAP
        .checked_sub(dispatched)
        .ok_or("stage request cap exceeded")?;
    let unresolved = dispatched
        .checked_sub(accounting.settled)
        .ok_or("invalid stage settlement count")?;
    if unresolved != accounting.unknowns.len() as u64 {
        return Err("stage settlement does not conserve dispatched work".into());
    }
    let cost_known = settlement.synthetic_nonbillable && unresolved == 0;
    let accepted = observed.exit_code == Some(0)
        && report["status"] == "awaiting-independent-verification"
        && dispatched > 0
        && accounting.failures.is_empty()
        && cost_known;
    let runtime_outcome = if accepted {
        "accepted"
    } else if unresolved > 0 {
        "outcome_unknown"
    } else if cost_known && !accounting.failures.is_empty() {
        "failure"
    } else {
        "inconclusive"
    };
    let actual_cost = if cost_known {
        json!({"status":"known","microusd":0})
    } else {
        json!({"status":"unknown","reason_code":"unresolved-dispatch-or-no-cost-proof"})
    };
    let artifact = json!({"sha256":context.build.binary_sha256,
        "size_bytes":context.build.binary_bytes,"path":context.reservation.executable});
    let mut source = context.source.clone();
    source["schema_version"] = json!("1.0.0");
    source["receipt_kind"] = json!("native_source");
    source["plan_id"] = json!(context.reservation.plan_id);
    source["binary"] = artifact.clone();
    source["toolchain"] = context.toolchain.clone();
    source["configuration_sha256"] = json!(context.reservation.configuration.sha256);
    validate_source_receipt(source.clone())?;
    let effective_keys = context
        .config
        .as_object()
        .ok_or("invalid effective stage configuration")?
        .keys()
        .collect::<Vec<_>>();
    let mut runtime = json!({
        "schema_version":"1.0.0","receipt_kind":"native_runtime",
        "plan_id":context.reservation.plan_id,"run_id":context.reservation.run_id,
        "binary":artifact,"source":context.source,"toolchain":context.toolchain,
        "configuration":{"sha256":context.reservation.configuration.sha256,"redacted":true,"effective_keys":effective_keys},
        "authority":{"issuer":context.reservation.issuer,"reservation_id":context.reservation.reservation_id,
            "authorization_sha256":context.reservation_sha256,"scope":[OPERATION],"status":"authorized"},
        "clock":{"source":"system","started_unix_ms":observed.started_unix_ms,"finished_unix_ms":observed.finished_unix_ms,
            "monotonic_elapsed_ms":observed.monotonic_elapsed_ms,"deadline_unix_ms":context.reservation.deadline_unix_ms},
        "reservation":{"max_requests":REQUEST_CAP,"max_cost_microusd":0,"deadline_unix_ms":context.reservation.deadline_unix_ms},
        "accounting":{"requests_reserved":REQUEST_CAP,"requests_dispatched":dispatched,
            "requests_settled":accounting.settled,"requests_unresolved":unresolved,"requests_released":released,
            "cost_microusd_reserved":0,"actual_cost":actual_cost},
        "outcome":runtime_outcome,
    });
    if runtime_outcome == "failure" {
        runtime["failure"] = json!({"reason_code":"frozen-stage-provider-http-failure",
            "terminal_evidence":accounting.failures[0]["terminal_evidence"]});
    }
    validate_runtime_receipt(runtime.clone())?;
    let runtime_raw = json_line(&runtime)?;
    let decision = operation::now_ms()?;
    if decision < verify_at {
        return Err("verification clock moved backwards before qualification".into());
    }
    let qualification = json!({
        "schema_version":"1.0.0","plan_id":context.reservation.plan_id,
        "runtime_receipt_sha256":digest(&runtime_raw),"source_sha256":context.source["tree_sha256"],
        "checks":[
            {"check_id":"authenticated-frozen-stage-and-issuer","status":"passed","evidence_sha256":context.reservation_sha256},
            {"check_id":"conserved-frozen-stage-and-peer-attempts","status":"passed","evidence_sha256":settlement_sha256},
            {"check_id":"complete-stage-with-known-cost","status":if accepted {"passed"} else if runtime_outcome=="failure" {"failed"} else {"unknown"},
                "evidence_sha256":terminal_pin},
        ],
        "outcome":runtime_outcome,"reason_codes":if accepted {vec![]} else {vec![runtime_outcome]},
        "decision_timestamp_unix_ms":decision,
    });
    validate_qualification_binding(qualification.clone(), &runtime_raw)?;
    json_line(&json!({
        "schema":"slopsearx-o08-frozen-stage-verification/1","outcome":runtime_outcome,"runtime_outcome":runtime_outcome,
        "source_revision":context.reservation.source_revision,"stage_uuid":context.reservation.stage_uuid,
        "source":source,"runtime":runtime,"qualification":qualification,"build_sha256":context.reservation.locked_build.sha256,
        "configuration_sha256":context.reservation.configuration.sha256,"executed_image_sha256":observed.executable_sha256,
        "reservation_sha256":context.reservation_sha256,"observation_sha256":observed_pin,
        "settlement_sha256":settlement_sha256,"wire_sha256":settlement.wire.sha256,
        "decision_timestamp_unix_ms":decision,"settled_unix_ms":settlement.settled_unix_ms,
        "requests":{"reserved":REQUEST_CAP,"dispatched":dispatched,"released":released,"settled":accounting.settled,"unresolved":unresolved},
        "failures":accounting.failures,"unresolved_operations":accounting.unknowns,"production_authority":false,
        "actual_cost":actual_cost,
    }))
}

fn unresolved_stage(
    context: &Context,
    observation: &str,
    settlement: &str,
    decision: u64,
    observed: usize,
    reason: &str,
) -> Result<Vec<u8>> {
    json_line(&json!({
        "schema":"slopsearx-o08-frozen-stage-verification/1","outcome":"inconclusive","runtime_outcome":"outcome_unknown",
        "source_revision":context.reservation.source_revision,"stage_uuid":context.reservation.stage_uuid,
        "settlement_sha256":settlement,"observation_sha256":observation,"reservation_sha256":context.reservation_sha256,
        "decision_timestamp_unix_ms":decision,"known_dispatched_lower_bound":observed,
        "reserved_requests":REQUEST_CAP,"released_requests":0,"unreleased_unreconciled_requests":REQUEST_CAP,
        "actual_cost":{"status":"unknown","reason_code":reason},"production_authority":false,
    }))
}

fn order_acquisition(attempts: &mut [Attempt], wire: &[WireRow]) -> Result<()> {
    let group = |id: &str| id.split_once('/').map(|(group, _)| group.to_owned());
    let mut phases = BTreeMap::new();
    for (position, attempt) in attempts.iter().enumerate() {
        let group = group(&attempt.id).ok_or("invalid native acquisition operation")?;
        phases.entry(group).or_insert(position);
    }
    let mut positions = BTreeMap::new();
    let mut previous = 0;
    for (index, row) in wire
        .iter()
        .take_while(|row| row.phase == "acquisition")
        .enumerate()
    {
        let group = group(&row.id).ok_or("invalid independent acquisition operation")?;
        let position = phases
            .get(&group)
            .ok_or("unexpected independent acquisition operation")?;
        if *position < previous {
            return Err("independent acquisition reordered serial task groups".into());
        }
        previous = *position;
        positions.insert(row.id.clone(), index);
    }
    let mut per_engine = BTreeMap::new();
    for attempt in attempts.iter() {
        let Some(position) = positions.get(&attempt.id) else {
            continue;
        };
        let (key, _) = attempt
            .id
            .rsplit_once('/')
            .ok_or("invalid native acquisition request key")?;
        if per_engine
            .insert(key, *position)
            .is_some_and(|previous| previous >= *position)
        {
            return Err(
                "independent witness reordered physical calls within one engine fan-out".into(),
            );
        }
    }
    attempts.sort_by_key(|attempt| positions.get(&attempt.id).copied().unwrap_or(usize::MAX));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirmed_failure_and_missing_acknowledgment_keep_distinct_accounting() {
        let request = digest(b"request");
        let response = digest(b"response");
        let attempts = [
            Attempt {
                phase: "answer",
                id: "a".into(),
                request: request.clone(),
                archive: Some(Archive {
                    complete: true,
                    status: Some(503),
                    response: response.clone(),
                    terminal: json!({"path":"/receipts/a/receipt.json","sha256":digest(b"terminal"),"size_bytes":8}),
                }),
            },
            Attempt {
                phase: "answer",
                id: "b".into(),
                request: request.clone(),
                archive: None,
            },
        ];
        let mut wire = [
            WireRow {
                phase: "answer".into(),
                id: "a".into(),
                request_sha256: request.clone(),
                response_status: Some(503),
                response_sha256: Some(response),
            },
            WireRow {
                phase: "answer".into(),
                id: "b".into(),
                request_sha256: request,
                response_status: None,
                response_sha256: None,
            },
        ];
        let accounting = reconcile(&attempts, &wire).unwrap();
        assert_eq!(accounting.settled, 1);
        assert_eq!(accounting.failures[0]["http_status"], 503);
        assert_eq!(accounting.unknowns, vec![json!(["answer", "b"])]);
        assert_eq!(
            reconcile(&attempts, &wire[..1]).unwrap().unknowns,
            accounting.unknowns
        );
        wire[1].id = "unrecognized".into();
        assert!(reconcile(&attempts, &wire).is_err());
        assert!(reconcile(&attempts, &[]).is_err());
    }
}
