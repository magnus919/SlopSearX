//! Freeze native search results in the operator's registered pool format.

use super::{
    acquisition_guard::StageTimeBudget,
    frozen_request_ledger::{canonical_document, write_capture_file},
    transport::digest,
};
use nix::dir::Dir;
use serde_json::{Value, json};
use std::collections::BTreeSet;

const SOURCE_FIELDS: &[&str] = &[
    "stage",
    "stage_uuid",
    "source_revision",
    "source_closure_sha256",
    "protocol_sha256",
    "cohorts_sha256",
    "acquisition_plan_sha256",
];

pub(super) struct PoolInventory {
    #[cfg(test)]
    pub(super) pool_index_sha256: String,
    #[cfg(test)]
    pub(super) availability_sha256: String,
    pub(super) status: &'static str,
    pub(super) operation_statuses: Vec<Value>,
    pub(super) pool_eligibility: Vec<Value>,
    pub(super) fatal_uninvoked_slots: Vec<Value>,
}

fn eligible(operation: &Value, response: &Value, outcomes: &[Value], count: usize) -> bool {
    if response["query"] != operation["query"]
        || response["scope"]["selected_engines"] != operation["engines"]
    {
        return false;
    }
    let Some(engines) = operation["engines"].as_array() else {
        return false;
    };
    let selected = engines
        .iter()
        .filter_map(Value::as_str)
        .collect::<BTreeSet<_>>();
    let seen = outcomes
        .iter()
        .filter_map(|row| row["engine"].as_str())
        .collect::<BTreeSet<_>>();
    if seen != selected || seen.len() != outcomes.len() || selected.len() != engines.len() {
        return false;
    }
    match operation["kind"].as_str() {
        Some("research") => match operation["band"].as_str() {
            Some("research_le_40") => (1..=40).contains(&count),
            Some("research_41_80") => (41..=80).contains(&count),
            _ => false,
        },
        Some("navigation") => {
            count > 0
                && operation["target_url"].as_str().is_some()
                && operation["target_found_at_rank1"] == true
        }
        _ => false,
    }
}

fn write_document(
    dir: &Dir,
    name: &str,
    value: &Value,
    finalization: &StageTimeBudget,
) -> Result<(String, usize), String> {
    finalization()?;
    let raw = canonical_document(value)?;
    write_capture_file(dir, name, &raw)?;
    finalization()?;
    Ok((digest(&raw), raw.len()))
}

pub(super) fn publish(
    dir: &Dir,
    manifest: &Value,
    manifest_pin: &str,
    admission: &Value,
    operations: &[Value],
    finalization: &StageTimeBudget,
) -> Result<PoolInventory, String> {
    let tasks = manifest["research_cases"]
        .as_array()
        .filter(|rows| rows.len() == 8)
        .ok_or("native pool research inventory mismatch")?;
    let targets = manifest["navigation_targets"]
        .as_array()
        .filter(|rows| rows.len() == 5)
        .ok_or("native pool navigation inventory mismatch")?;
    if operations.len() != tasks.len() + targets.len() {
        return Err("native pool operation inventory mismatch".into());
    }
    let plans = tasks
        .iter()
        .map(|plan| (plan, "research", "task_id"))
        .chain(targets.iter().map(|plan| (plan, "navigation", "target_id")));
    let mut pool_rows = Vec::with_capacity(operations.len());
    let mut availability = Vec::with_capacity(operations.len());
    let mut operation_statuses = Vec::with_capacity(operations.len());
    let mut pool_eligibility = Vec::with_capacity(operations.len());
    let mut fatal_uninvoked_slots = Vec::new();
    for (operation, (plan, kind, id_key)) in operations.iter().zip(plans) {
        let id = plan[id_key]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or("native pool operation ID missing")?;
        if operation["operation_id"] != id
            || operation["kind"] != kind
            || operation["query"] != plan["search_query"]
        {
            return Err("native pool operation does not match the registered plan".into());
        }
        let status = if operation["invocation"] == "not_invoked" {
            fatal_uninvoked_slots.push(json!(id));
            "not_invoked_after_fatal_failure"
        } else {
            operation["status"]
                .as_str()
                .filter(|status| matches!(*status, "complete" | "inconclusive"))
                .ok_or("invalid native acquisition operation status")?
        };
        let response = &operation["canonical_response"];
        let (count, outcomes) = if response.is_null() {
            if !operation["pool_count"].is_null() || status == "complete" {
                return Err("native pool response missing".into());
            }
            (0, &[][..])
        } else {
            let count = response["results"]
                .as_array()
                .ok_or("native pool results missing")?
                .len();
            if operation["pool_count"] != count || status == "not_invoked_after_fatal_failure" {
                return Err("native pool response count or invocation mismatch".into());
            }
            let outcomes = response["engine_outcomes"]
                .as_array()
                .ok_or("native pool engine outcomes missing")?;
            (count, outcomes.as_slice())
        };
        let eligible = !response.is_null() && eligible(operation, response, outcomes, count);
        let pool_status = if eligible { "complete" } else { "inconclusive" };
        let engine_rows = outcomes.iter().map(|row| {
            json!({"engine": row["engine"], "status": row["status"], "result_count": row["result_count"]})
        }).collect::<Vec<_>>();
        let cooldowns: Vec<_> = operation["prior_engine_cooldowns"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|row| {
                json!({
                    "engine": row["engine"], "request_sequence": row["request_sequence"],
                    "observed_status": row["observed_status"],
                })
            })
            .collect();
        let native_order = (0..count)
            .map(|index| format!("c{index}"))
            .collect::<Vec<_>>();
        let mut snapshot = json!({
            "schema": "coverage-native-pool-snapshot/2",
            "input_manifest_sha256": manifest["input_manifest_sha256"],
            "stage_manifest_sha256": manifest_pin,
            "task_plan": plan,
            "execution_profile": manifest["execution_profile"],
            "native_order": native_order,
            "operation": {
                "operation_id": id, "kind": kind, "status": status,
                "query": operation["query"], "engines": operation["engines"],
                "pool_count": operation["pool_count"], "band": operation["band"],
                "band_valid": operation["band_valid"], "target_url": operation["target_url"],
                "target_found_at_rank1": operation["target_found_at_rank1"], "scope": response["scope"],
                "canonical_response": response, "failure_reasons": operation["failure_reasons"],
                "exception_type": Value::Null, "cooldown_source_references": cooldowns,
            },
        });
        for &field in SOURCE_FIELDS {
            snapshot[field] = manifest[field].clone();
        }
        let filename = format!("pool-{}.json", digest(id.as_bytes()));
        let (pin, bytes) = write_document(dir, &filename, &snapshot, finalization)?;
        pool_rows.push(json!({
            "operation_id": id, "kind": kind, "acquisition_status": status, "pool_status": pool_status,
            "file": filename, "sha256": pin, "bytes": bytes, "card_count": count,
        }));
        availability.push(json!({"operation_id": id, "engines": engine_rows}));
        operation_statuses.push(json!({
            "operation_id": id, "status": status, "failure_reasons": operation["failure_reasons"],
        }));
        pool_eligibility.push(json!({"operation_id": id, "pool_status": pool_status}));
    }

    let status = if pool_rows
        .iter()
        .all(|entry| entry["pool_status"] == "complete")
    {
        "complete"
    } else {
        "inconclusive"
    };
    let (availability_sha256, _) = write_document(
        dir,
        "engine-availability.json",
        &json!({
            "schema": "coverage-engine-availability/1",
            "stage_uuid": manifest["stage_uuid"],
            "operations": availability,
        }),
        finalization,
    )?;
    let mut index = json!({
        "schema": "coverage-frozen-pool-index/1",
        "status": status, "stage_kind": manifest["stage"],
        "candidate_identity_sha256": admission["candidate_identity_sha256"],
        "candidate_endpoint_sha256": admission["candidate_endpoint_sha256"],
        "pool_manifest_sha256": manifest_pin,
        "availability_sha256": availability_sha256,
        "operations": pool_rows,
    });
    for &field in SOURCE_FIELDS {
        index[field] = manifest[field].clone();
    }
    let (_pool_index_sha256, _) =
        write_document(dir, "frozen-pool-index.json", &index, finalization)?;
    Ok(PoolInventory {
        #[cfg(test)]
        pool_index_sha256: _pool_index_sha256,
        #[cfg(test)]
        availability_sha256,
        status,
        operation_statuses,
        pool_eligibility,
        fatal_uninvoked_slots,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_eligible_natural_results_from_a_partial_operation() {
        let operation = json!({
            "kind": "research", "band": "research_le_40", "query": "q",
            "engines": ["arxiv", "wikipedia"], "status": "inconclusive",
        });
        let response = json!({"query": "q", "scope": {"selected_engines": ["arxiv", "wikipedia"]}});
        let outcomes = [
            json!({"engine": "arxiv", "status": "rate_limited", "result_count": 0}),
            json!({"engine": "wikipedia", "status": "ok", "result_count": 4}),
        ];
        assert!(eligible(&operation, &response, &outcomes, 4));
        assert!(!eligible(&operation, &response, &outcomes, 41));
        assert!(!eligible(&operation, &response, &outcomes[..1], 4));
        let reordered =
            json!({"query": "q", "scope": {"selected_engines": ["wikipedia", "arxiv"]}});
        assert!(!eligible(&operation, &reordered, &outcomes, 4));
    }
}
