//! Verify the original flat Python frozen-pool format and project native-order cards.
use super::{Archive, Inputs, Value, digest, is_digest, json, matches_fields};
use crate::{
    frozen_collection_selector::{RegisteredSelectorMaterial, capture_bindings, project},
    frozen_pipeline::Pipeline,
    frozen_pools::availability_row,
    intent_replay::canonical,
    selector_inputs::{project_cards, project_research},
};
use jiff::Timestamp;
use std::collections::BTreeSet;

const SOURCE_FIELDS: &[&str] = &[
    "stage_uuid",
    "source_revision",
    "source_closure_sha256",
    "protocol_sha256",
    "cohorts_sha256",
    "acquisition_plan_sha256",
];
const CANDIDATE_FIELDS: &[&str] = &["candidate_identity_sha256", "candidate_endpoint_sha256"];
const CLOCK_FIELDS: &[&str] = &[
    "collection_started_monotonic",
    "collection_completed_monotonic",
    "stage_deadline_monotonic",
    "collection_started_utc",
    "collection_completed_utc",
];

pub(super) struct Verified {
    pub(super) pipeline: Value,
    pub(super) manifest_pin: String,
    pub(super) index_pin: String,
    pub(super) research_ids: Vec<Value>,
    pub(super) navigation_ids: Vec<Value>,
    pub(super) search_calls: u64,
    pub(super) selector: Option<RegisteredSelectorMaterial>,
}

fn rows<'a>(value: &'a Value, key: &str, length: usize) -> Result<&'a [Value], String> {
    value[key]
        .as_array()
        .filter(|rows| rows.len() == length)
        .map(Vec::as_slice)
        .ok_or_else(|| format!("saved collection {key} membership mismatch"))
}

fn valid_clock(summary: &Value) -> bool {
    let time = |key: &str| {
        summary[key]
            .as_str()
            .filter(|raw| raw.ends_with('Z'))?
            .parse::<Timestamp>()
            .ok()
    };
    let (
        Some(start),
        Some(end),
        Some(deadline),
        Some(utc_start),
        Some(utc_end),
        Some(utc_deadline),
    ) = (
        summary["collection_started_monotonic"].as_f64(),
        summary["collection_completed_monotonic"].as_f64(),
        summary["stage_deadline_monotonic"].as_f64(),
        time("collection_started_utc"),
        time("collection_completed_utc"),
        time("stage_deadline_utc"),
    )
    else {
        return false;
    };
    let elapsed = (utc_end.as_microsecond() - utc_start.as_microsecond()) as f64 / 1_000_000.0;
    0.0 <= start
        && start <= end
        && end < deadline
        && utc_start <= utc_end
        && utc_end < utc_deadline
        && (elapsed - (end - start)).abs() <= 2.0
}

fn valid_id(id: &Value) -> bool {
    id.as_str().is_some_and(|id| {
        let mut bytes = id.bytes();
        id.len() <= 64
            && bytes
                .next()
                .is_some_and(|byte| byte.is_ascii_alphanumeric())
            && bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    })
}

fn allowed_engine(engine: &Value) -> bool {
    matches!(
        engine.as_str(),
        Some("arxiv" | "github" | "openalex" | "wikipedia")
    )
}

fn verify_availability(operation: &Value, retained: &Value) -> Result<(), String> {
    let projected = availability_row(operation)?;
    if retained["operation_id"] != projected["operation_id"]
        || retained["engines"] != projected["engines"]
    {
        return Err("saved engine availability differs from original outcomes".into());
    }
    let engines = operation["engines"]
        .as_array()
        .ok_or("saved operation engine inventory missing")?;
    let recorded = projected["engines"]
        .as_array()
        .ok_or("saved outcome engine inventory missing")?;
    let mut seen = BTreeSet::new();
    for row in recorded {
        if !allowed_engine(&row["engine"])
            || !seen.insert(row["engine"].as_str())
            || !matches!(
                row["status"].as_str(),
                Some("ok" | "rate_limited" | "blocked" | "error" | "timeout" | "unavailable")
            )
        {
            return Err("invalid saved engine outcome".into());
        }
    }
    if seen != engines.iter().map(Value::as_str).collect() {
        return Err("saved operation engine membership mismatch".into());
    }
    Ok(())
}

fn verify_request_count(
    archive: &Archive<'_>,
    ledger: &Value,
    stage: &str,
    expected: u64,
) -> Result<(), String> {
    let entries = ledger["entries"]
        .as_array()
        .filter(|entries| (1..=53).contains(&entries.len()))
        .ok_or("saved collection request ledger inventory invalid")?;
    if ledger["schema"] != "coverage-frozen-request-ledger-index/1" || ledger["stage_uuid"] != stage
    {
        return Err("saved collection request ledger stage mismatch".into());
    }
    let mut dispatched = 0;
    for (position, entry) in entries.iter().enumerate() {
        let sequence = position + 1;
        if entry["sequence"] != sequence {
            return Err("saved collection request ledger sequence mismatch".into());
        }
        let response_name = format!("http-{sequence:04}-response.bin");
        let response =
            archive.read(&response_name, crate::acquisition_guard::RESPONSE_LIMIT + 1)?;
        if entry["raw_response_file"] != response_name
            || entry["raw_response_sha256"] != digest(&response)
            || entry["raw_response_bytes"] != response.len()
        {
            return Err("saved collection raw response archive binding mismatch".into());
        }
        for prefix in ["start", "final"] {
            let name = format!("http-{sequence:04}-{prefix}.json");
            let raw = archive.read(&name, 65_536)?;
            let document = super::strict_json(&raw, true)?;
            if entry[format!("{prefix}_file")] != name
                || entry[format!("{prefix}_sha256")] != digest(&raw)
                || entry[format!("{prefix}_bytes")] != raw.len()
                || document["schema"] != "coverage-acquisition-http-receipt/1"
                || document["sequence"] != sequence
                || document["operation_id"] != entry["operation_id"]
                || document["engine"] != entry["engine"]
            {
                return Err("saved collection request ledger archive binding mismatch".into());
            }
            if prefix == "final" {
                if document["complete"] == true
                    && (document["response_sha256"] != entry["raw_response_sha256"]
                        || document["response_bytes"] != entry["raw_response_bytes"])
                {
                    return Err(
                        "saved collection final receipt conflicts with its response archive".into(),
                    );
                }
                dispatched += u64::from(
                    document["dispatched"]
                        .as_bool()
                        .ok_or("saved collection request ledger missing dispatch outcome")?,
                );
            }
        }
    }
    if dispatched != expected {
        return Err("saved collection physical call count conflicts with request ledger".into());
    }
    Ok(())
}

pub(super) fn verify(
    archive: &Archive<'_>,
    inputs: &Inputs,
    cohorts: &Value,
    current_schedule: Option<&Value>,
) -> Result<Verified, String> {
    let stage = &inputs.stage;
    let origin = &inputs.origin;
    if archive.files.keys().any(|name| name.contains('/')) {
        return Err("saved collection inventory must be flat".into());
    }
    let inventory: Vec<_> = archive
        .files
        .values()
        .map(|row| json!({"bytes": row.bytes, "name": row.name, "sha256": row.sha256}))
        .collect();
    if digest(&canonical(&json!(inventory))?) != origin.collection_receipt_inventory_sha256 {
        return Err("saved collection inventory pin mismatch".into());
    }
    let (evidence, evidence_pin) = archive.json("frozen-pool-evidence.json")?;
    let (receipt, receipt_pin) = archive.json("collector-receipt.json")?;
    let (manifest, manifest_pin) = archive.json("acquisition-manifest.json")?;
    let (index, index_pin) = archive.json("frozen-pool-index.json")?;
    let (availability, availability_pin) = archive.json("engine-availability.json")?;
    let (summary, summary_pin) = archive.json("collection-summary.json")?;
    let (admission, admission_pin) = archive.json("admission.json")?;
    let (_, control_pin) = archive.json("transport-control.json")?;
    let (ledger, ledger_pin) = archive.json("request-ledger-index.json")?;
    let registered = json!({
        "stage_uuid":origin.stage_uuid, "source_revision":origin.source_revision,
        "source_closure_sha256":origin.source_closure_sha256, "protocol_sha256":origin.protocol_sha256,
        "cohorts_sha256":stage.cohorts_sha256, "acquisition_plan_sha256":origin.acquisition_plan_sha256,
        "candidate_identity_sha256":stage.candidate_identity_sha256,
        "candidate_endpoint_sha256":stage.candidate_endpoint_sha256,
    });
    if evidence_pin != origin.frozen_pool_evidence_sha256
        || receipt_pin != origin.collector_receipt_sha256
        || availability_pin != origin.availability_sha256
        || evidence["schema"] != "coverage-frozen-pool-evidence/1"
        || receipt["schema"] != "coverage-frozen-pool-collection-receipt/1"
        || receipt["scope"] != "registered-frozen-pool-collection"
        || receipt["status"] != "complete"
        || index["schema"] != "coverage-frozen-pool-index/1"
        || index["status"] != "complete"
        || [&evidence, &receipt, &index].into_iter().any(|doc| {
            doc["stage_kind"] != "development"
                || doc["pool_manifest_sha256"] != manifest_pin
                || doc["availability_sha256"] != availability_pin
                || !matches_fields(doc, &registered, SOURCE_FIELDS)
                || !matches_fields(doc, &registered, CANDIDATE_FIELDS)
        })
        || [&evidence, &receipt]
            .into_iter()
            .any(|doc| doc["pool_snapshot_index_sha256"] != index_pin)
        || evidence["collector_receipt_sha256"] != receipt_pin
        || evidence["quality_credit"] != false
        || receipt["admission_sha256"] != admission_pin
        || receipt["transport_control_sha256"] != control_pin
        || receipt["request_ledger_index_sha256"] != ledger_pin
        || receipt["collection_summary_sha256"] != summary_pin
        || index["stage"] != "development"
        || manifest["stage"] != "development"
        || !matches_fields(&manifest, &registered, SOURCE_FIELDS)
        || !matches_fields(&receipt, &evidence, CLOCK_FIELDS)
        || !matches_fields(&summary, &evidence, CLOCK_FIELDS)
        || !valid_clock(&summary)
        || summary["schema"] != "coverage-frozen-collection-summary/1"
        || summary["status"] != "complete"
        || summary["quality_credit"] != false
        || summary["fatal_uninvoked_slots"] != json!([])
        || summary["stage_uuid"] != origin.stage_uuid
        || summary["stage_manifest_sha256"] != manifest_pin
        || summary["pool_input_mode"] != "frozen-pool/1"
        || summary["transfer_bytes"].as_u64().is_none()
        || admission["schema"] != "coverage-frozen-collection-admission/1"
        || admission["pool_input_mode"] != "frozen-pool/1"
        || admission["stage"] != "development"
        || admission["stage_manifest_sha256"] != manifest_pin
        || !matches_fields(&admission, &registered, SOURCE_FIELDS)
        || !matches_fields(&admission, &registered, CANDIDATE_FIELDS)
        || !matches_fields(&admission, &manifest, &["input_manifest_sha256"])
        || ![
            "stage_clock_sha256",
            "clock_origin_sha256",
            "permit_sha256",
            "lease_sha256",
        ]
        .into_iter()
        .all(|key| admission[key].as_str().is_some_and(is_digest))
        || availability["schema"] != "coverage-engine-availability/1"
        || availability["stage_uuid"] != origin.stage_uuid
    {
        return Err("saved collection terminal receipt or registration binding mismatch".into());
    }
    let search_calls = summary["physical_request_count"]
        .as_u64()
        .filter(|count| *count <= 53)
        .ok_or("saved collection physical call count exceeds its registered bound")?;
    let snapshot_schema = match (
        manifest.get("schema").and_then(Value::as_str),
        manifest.get("execution_profile"),
    ) {
        (Some("coverage-live-acquisition-manifest/2"), Some(profile))
            if profile == "coverage-acquisition-profile/2" =>
        {
            "coverage-native-pool-snapshot/2"
        }
        (Some("coverage-live-acquisition-manifest/1"), None) => "coverage-native-pool-snapshot/1",
        _ => return Err("unknown saved collection acquisition profile".into()),
    };
    let research = rows(cohorts, "research_cases", 8)?;
    let navigation = rows(cohorts, "navigation_targets", 5)?;
    if manifest["research_cases"] != cohorts["research_cases"]
        || manifest["navigation_targets"] != cohorts["navigation_targets"]
    {
        return Err("saved collection and current cohorts differ".into());
    }
    let operations = rows(&index, "operations", 13)?;
    let availability_rows = rows(&availability, "operations", 13)?;
    let statuses = rows(&summary, "operation_statuses", 13)?;
    let eligibility = rows(&summary, "pool_eligibility", 13)?;
    let schedule = current_schedule
        .map(|schedule| rows(schedule, "operations", operations.len()))
        .transpose()?;
    if schedule.is_some() {
        verify_request_count(archive, &ledger, &origin.stage_uuid, search_calls)?;
    }
    let mut selector = schedule.map(|_| RegisteredSelectorMaterial::default());
    let mut used_ids = BTreeSet::new();
    let mut used_names = BTreeSet::new();
    let mut pipeline = Pipeline::default();
    for (position, plan) in research.iter().chain(navigation).enumerate() {
        let research_operation = position < research.len();
        let (id, kind) = if research_operation {
            (&plan["task_id"], "research")
        } else {
            (&plan["target_id"], "navigation")
        };
        let row = &operations[position];
        let name = row["file"]
            .as_str()
            .filter(|name| !name.is_empty() && !name.contains('/'))
            .ok_or("saved snapshot path invalid")?;
        if !valid_id(id)
            || !used_ids.insert(id.as_str())
            || !used_names.insert(name)
            || row["operation_id"] != *id
            || row["kind"] != kind
            || row["pool_status"] != "complete"
            || !matches!(
                row["acquisition_status"].as_str(),
                Some("complete" | "inconclusive")
            )
        {
            return Err("saved collection operation order or identity mismatch".into());
        }
        let raw = archive.read(name, super::JSON_LIMIT)?;
        let pool = super::strict_json(&raw, true)?;
        let operation = &pool["operation"];
        let response = &operation["canonical_response"];
        let count = response["results"]
            .as_array()
            .map(Vec::len)
            .filter(|count| (1..=80).contains(count))
            .ok_or("saved pool result count invalid")?;
        if row["sha256"] != digest(&raw)
            || row["bytes"] != raw.len()
            || pool["schema"] != snapshot_schema
            || pool["stage_manifest_sha256"] != manifest_pin
            || !matches_fields(&pool, &registered, SOURCE_FIELDS)
            || pool["task_plan"] != *plan
            || row["card_count"] != count
            || operation["pool_count"] != count
            || operation["operation_id"] != *id
            || operation["kind"] != kind
            || operation["status"] != row["acquisition_status"]
            || operation["query"] != plan["search_query"]
            || response["query"] != plan["search_query"]
            || statuses[position]["operation_id"] != *id
            || statuses[position]["status"] != operation["status"]
            || statuses[position]["failure_reasons"] != operation["failure_reasons"]
            || eligibility[position] != json!({"operation_id":id,"pool_status":"complete"})
        {
            return Err("saved collection snapshot or summary binding mismatch".into());
        }
        verify_availability(operation, &availability_rows[position])?;
        if let (Some(schedule), Some(selector)) = (schedule, &mut selector) {
            let scheduled = &schedule[position];
            if !matches_fields(
                operation,
                scheduled,
                &["operation_id", "kind", "query", "engines"],
            ) {
                return Err("saved collection differs from the current registered schedule".into());
            }
            // Older snapshots only exposed this scope in the retained response.
            // The original snapshot pin still identifies the exact archive.
            let mut projected_pool = pool.clone();
            if operation.get("scope").is_none() {
                projected_pool["operation"]["scope"] = response["scope"].clone();
            }
            let input = project(&projected_pool, row, scheduled)?;
            selector.push(&projected_pool, scheduled, &input, &row["sha256"])?;
        }
        if research_operation {
            let engines = &plan["pool_plan"]["engines"];
            let band = &plan["pool_plan"]["band"];
            let count_valid = match band.as_str() {
                Some("research_le_40") => {
                    count <= 40 && engines.as_array().is_some_and(|engines| engines.len() == 2)
                }
                Some("research_41_80") => {
                    count >= 41 && engines.as_array().is_some_and(|engines| engines.len() == 4)
                }
                _ => false,
            };
            if !count_valid
                || operation["band"] != *band
                || operation["engines"] != *engines
                || !plan["intent"]
                    .as_str()
                    .is_some_and(|intent| !intent.trim().is_empty())
            {
                return Err("saved research operation does not match registered pool plan".into());
            }
            let results = response["results"]
                .as_array()
                .ok_or("saved results missing")?;
            let cards = project_cards(results)?;
            let order: Vec<_> = cards.iter().map(|card| &card.id).collect();
            if response["scope"]["selected_engines"] != *engines
                || response["ranking_explanation"] != "tier_then_cross_engine_presence"
                || pool["native_order"] != json!(order)
            {
                return Err("saved research ranking or scope mismatch".into());
            }
            let mut projection = json!({
                "query":plan["search_query"], "candidates":cards, "incumbent_order":order,
                "capture_bindings":capture_bindings(&pool)?,
            });
            project_research(plan, &mut projection)?;
            pipeline.add(plan, &pool, &projection)?;
        }
    }
    Ok(Verified {
        pipeline: pipeline.finish_saved(&manifest, &evidence)?,
        manifest_pin,
        index_pin,
        search_calls,
        selector,
        research_ids: research
            .iter()
            .map(|plan| plan["task_id"].clone())
            .collect(),
        navigation_ids: navigation
            .iter()
            .map(|plan| plan["target_id"].clone())
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frozen_pools::{tests::scratch, write_once};
    use std::os::unix::fs::DirBuilderExt;

    #[test]
    fn composed_saved_request_count_refuses_conflicting_counts_and_missing_archives() {
        let root = scratch();
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&root.0)
            .unwrap();
        let start = json!({"schema":"coverage-acquisition-http-receipt/1",
            "sequence":1,"operation_id":"D01","engine":"arxiv"});
        let mut final_receipt = start.clone();
        final_receipt["dispatched"] = json!(true);
        final_receipt["complete"] = json!(true);
        final_receipt["response_sha256"] = json!(digest(b"fixture"));
        final_receipt["response_bytes"] = json!(7);
        let mut files = Vec::new();
        let mut entry = json!({"sequence":1,"operation_id":"D01","engine":"arxiv"});
        for (name, role, raw) in [
            (
                "http-0001-start.json",
                "start",
                super::super::canonical_line(&start).unwrap(),
            ),
            (
                "http-0001-final.json",
                "final",
                super::super::canonical_line(&final_receipt).unwrap(),
            ),
            (
                "http-0001-response.bin",
                "raw_response",
                b"fixture".to_vec(),
            ),
        ] {
            write_once(&root.0.join(name), &raw).unwrap();
            let pin = digest(&raw);
            entry[format!("{role}_file")] = json!(name);
            entry[format!("{role}_sha256")] = json!(pin);
            entry[format!("{role}_bytes")] = json!(raw.len());
            files.push(super::super::FileRow {
                bytes: raw.len() as u64,
                name: name.into(),
                sha256: pin,
                tree: "collection",
            });
        }
        let mut ledger = json!({"schema":"coverage-frozen-request-ledger-index/1",
            "stage_uuid":"origin", "entries":[entry]});
        let archive = Archive::new(&root.0, &files, "collection");
        assert!(verify_request_count(&archive, &ledger, "origin", 1).is_ok());
        assert_eq!(
            verify_request_count(&archive, &ledger, "origin", 0).unwrap_err(),
            "saved collection physical call count conflicts with request ledger"
        );
        ledger["stage_uuid"] = json!("different-origin");
        assert!(verify_request_count(&archive, &ledger, "origin", 1).is_err());
        ledger["stage_uuid"] = json!("origin");
        std::fs::remove_file(root.0.join("http-0001-response.bin")).unwrap();
        assert!(verify_request_count(&archive, &ledger, "origin", 1).is_err());
    }
}
