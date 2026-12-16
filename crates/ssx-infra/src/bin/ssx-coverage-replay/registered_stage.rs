//! Derive the native operator's pre-gate evidence from sealed offline inputs.
use super::{frozen_pipeline, frozen_pools, read_bounded, transport::digest};
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::Path};

pub(super) fn replay_projection(
    manifest: &Value,
    selector_inputs: &Value,
    snapshots: &Path,
    candidate_identity_pin: &str,
    candidate_endpoint_pin: &str,
) -> Result<Value, String> {
    let operations = selector_inputs["operations"]
        .as_array()
        .ok_or("registered stage selector operations missing")?;
    let mut sources = Vec::new();
    let mut tasks = Vec::new();
    for (index, operation) in operations.iter().enumerate() {
        if operation["kind"] != "research" {
            continue;
        }
        let raw = read_bounded(
            &snapshots.join(frozen_pools::operation_filename(index)),
            frozen_pools::MAX_SNAPSHOT_BYTES,
        )?;
        if operation["snapshot_sha256"] != digest(&raw) {
            return Err("registered stage replay pool pin mismatch".into());
        }
        let pool: Value =
            serde_json::from_slice(&raw).map_err(|_| "invalid registered stage replay pool")?;
        let results = pool["operation"]["canonical_response"]["results"]
            .as_array()
            .ok_or("registered stage replay results missing")?;
        let input = &operation["selector_input"];
        let order = input["incumbent_order"]
            .as_array()
            .filter(|order| order.len() == results.len())
            .ok_or("registered stage replay card order mismatch")?;
        let task_id = &operation["operation_id"];
        let mut card_sources = serde_json::Map::new();
        let mut task_sources = BTreeSet::new();
        for (rank, (card, result)) in order.iter().zip(results).enumerate() {
            let card = card
                .as_str()
                .ok_or("registered stage replay card ID missing")?;
            let url = result["url"]
                .as_str()
                .ok_or("registered stage replay URL missing")?;
            let canonical =
                frozen_pipeline::capture_url(url).ok_or("invalid registered stage capture URL")?;
            let id = format!("s-{}", digest(canonical.as_bytes()));
            if !task_sources.insert(id.clone()) {
                return Err("duplicate canonical URL within a registered stage pool".into());
            }
            sources.push(json!({
                "task_id":task_id, "source_id":id, "result_index":rank + 1, "url":url,
                "title":result["title"], "engine":result["engine"],
            }));
            card_sources.insert(card.to_owned(), json!(id));
        }
        tasks.push(json!({
            "task_id":task_id, "query":input["query"], "purpose":input["purpose"],
            "native_order":order, "source_id_by_card_id":card_sources,
        }));
    }
    if tasks.len() != 8 || !(8..=640).contains(&sources.len()) {
        return Err("registered stage replay task or source inventory mismatch".into());
    }
    Ok(json!({
        "basis":"verified-frozen-replay-pools",
        "tasks":tasks,
        "capture_manifest":{
            "schema":"coverage-source-capture-manifest/1",
            "stage":manifest["stage"], "stage_uuid":manifest["stage_uuid"],
            "source_revision":manifest["source_revision"], "protocol_sha256":manifest["protocol_sha256"],
            "cohorts_sha256":manifest["cohorts_sha256"],
            "candidate_identity_sha256":candidate_identity_pin,
            "candidate_endpoint_sha256":candidate_endpoint_pin, "sources":sources,
        },
    }))
}

pub(super) fn pair_input(
    cohort: &[Value],
    projection: &Value,
    contexts: &Value,
    selector: &Value,
) -> Result<Value, String> {
    let tasks = projection["tasks"]
        .as_array()
        .filter(|tasks| tasks.len() == cohort.len())
        .ok_or("registered stage projected task inventory mismatch")?;
    let mut pairs = Vec::with_capacity(tasks.len());
    for (index, (task, registered)) in tasks.iter().zip(cohort).enumerate() {
        let id = task["task_id"]
            .as_str()
            .ok_or("registered stage task ID missing")?;
        if registered["task_id"] != id
            || registered["task_question"] != task["query"]
            || registered["purpose"] != task["purpose"]
        {
            return Err("registered stage projected task order or text mismatch".into());
        }
        let captures = contexts["tasks"]
            .get(id)
            .ok_or("registered stage task capture missing")?;
        let orders = selector["research_orders"]
            .get(id)
            .ok_or("registered stage task orders missing")?;
        // The selector receipt may contain other observations. The pair contract
        // consumes the two full-pool permutations only.
        let pair_orders = json!({"w0":orders["w0"], "candidate":orders["candidate"]});
        pairs.push(frozen_pipeline::compose_pair_input(
            index,
            task,
            &registered["critical_checks"],
            &pair_orders,
            captures,
        )?);
    }
    Ok(json!(pairs))
}

pub(super) fn retained_capture_inventory(
    raw: &[u8],
    stage: &str,
    manifest_pin: &str,
) -> Result<(Value, Vec<u8>), String> {
    super::capture_schedule::validate_unique_json_keys(raw)
        .map_err(|_| "invalid retained capture input JSON")?;
    let input: Value =
        serde_json::from_slice(raw).map_err(|_| "invalid retained capture input JSON")?;
    let inventory = input["inventory_json"]
        .as_str()
        .filter(|inventory| inventory.len() <= 4_000_000)
        .ok_or("retained capture inventory missing or over bound")?;
    if input["stage_uuid"] != stage || input["inventory_sha256"] != digest(inventory.as_bytes()) {
        return Err("retained capture inventory binding mismatch".into());
    }
    super::capture_schedule::validate_unique_json_keys(inventory.as_bytes())
        .map_err(|_| "invalid retained capture inventory JSON")?;
    let document: Value =
        serde_json::from_str(inventory).map_err(|_| "invalid retained capture inventory JSON")?;
    if document["schema"] != "coverage-source-capture-inventory/1"
        || document["stage_uuid"] != stage
        || document["source_manifest_sha256"] != manifest_pin
        || !matches!(
            document["status"].as_str(),
            Some("complete" | "complete-with-source-failures" | "terminal-incomplete")
        )
    {
        return Err("retained capture inventory binding mismatch".into());
    }
    Ok((document, inventory.as_bytes().to_vec()))
}

#[derive(serde::Serialize)]
struct PhaseArtifact {
    path: String,
    sha256: String,
}

#[derive(serde::Serialize)]
struct Phase<'a> {
    name: &'a str,
    state: &'a str,
    evidence: Option<PhaseArtifact>,
}

pub(super) fn publish_phases(root: &Path, result: &mut Value) -> Result<Value, String> {
    let mut phases = Vec::new();
    for name in [
        "acquisition",
        "selector_inputs",
        "selector_replay",
        "capture_schedule",
        "capture_replay",
        "capture_contexts",
        "answer_pairs",
        "answer_requests",
        "answer_replays",
    ] {
        let data = result
            .as_object_mut()
            .and_then(|fields| fields.remove(name))
            .unwrap_or_default();
        let absent = data["status"]
            .as_str()
            .filter(|status| status.starts_with("not-run-after-"));
        let empty = data.is_null() || data.as_array().is_some_and(Vec::is_empty);
        let phase = if let Some(state) = absent {
            Phase {
                name,
                state,
                evidence: None,
            }
        } else if empty {
            Phase {
                name,
                state: "not-run",
                evidence: None,
            }
        } else {
            let path = format!("phase-{}.json", name.replace('_', "-"));
            let raw = frozen_pools::document(&data)?;
            frozen_pools::write_once(&root.join(&path), &raw)?;
            Phase {
                name,
                state: "evidence-retained",
                evidence: Some(PhaseArtifact {
                    path,
                    sha256: digest(&raw),
                }),
            }
        };
        phases.push(
            serde_json::to_value(phase).map_err(|_| "invalid registered stage phase evidence")?,
        );
    }
    // The digest-bound offline phase evidence may be consumed by #941.
    // Independent qualification, grade issuance, accounting and terminal gates
    // remain explicit outstanding inputs.
    result["terminal_handoff"] = json!({
        "schema":"slopsearx-coverage-stage-pregate-handoff/1",
        "status":"offline-evidence-only-awaiting-independent-verification",
        "authority_created":false,
        "provider_requests_in_this_process":0,
        "live_stage_timing":"not-observed-in-offline-execution",
        "live_stage_resource_accounting":"awaiting-independent-accounting",
        "source_reference_grades":"not-provided",
        "answer_quality_grades":"not-provided",
        "terminal_gate":"not-calculated",
    });
    Ok(json!(phases))
}

/// Match the producer hash bound used by the registered answer and collection paths.
pub(super) fn executable_sha256() -> Result<String, String> {
    use sha2::{Digest, Sha256};
    use std::{fs::File, io::Read};

    #[cfg(target_os = "linux")]
    let file = File::open("/proc/self/exe").map_err(|_| "running executable unavailable")?;
    #[cfg(not(target_os = "linux"))]
    let file = File::open(std::env::current_exe().map_err(|_| "running executable unavailable")?)
        .map_err(|_| "running executable unavailable")?;

    const LIMIT: u64 = 256 * 1024 * 1024;
    let metadata = file
        .metadata()
        .map_err(|_| "running executable metadata unavailable")?;
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > LIMIT {
        return Err("running executable exceeds its bound".into());
    }
    let mut reader = file.take(LIMIT + 1);
    let mut hash = Sha256::new();
    let mut buffer = [0; 16 * 1024];
    loop {
        let count = reader
            .read(&mut buffer)
            .map_err(|_| "running executable unreadable")?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
    }
    if LIMIT + 1 - reader.limit() != metadata.len() {
        return Err("running executable size changed".into());
    }
    Ok(hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}
