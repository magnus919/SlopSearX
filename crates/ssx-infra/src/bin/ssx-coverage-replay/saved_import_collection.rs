//! Verify the original flat Python frozen-pool format and project native-order cards.
use super::{Archive, Inputs, Value, digest, is_digest, json, matches_fields};
use crate::{
    frozen_collection_selector::capture_bindings,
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

pub(super) fn verify(
    archive: &Archive<'_>,
    inputs: &Inputs,
    cohorts: &Value,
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
    let (_, ledger_pin) = archive.json("request-ledger-index.json")?;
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
