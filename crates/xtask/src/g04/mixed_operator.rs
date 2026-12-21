//! Receipt checks for the single exact mixed-state operator process case.
use super::super::saved_events::{sha, valid_checkpoint};
use crate::Result;
use serde_json::{Value, json};
use std::collections::BTreeSet;

const TEST: &str = "operator_case::mixed::mixed_checkpoint_operator_preserves_dispositions";

pub(super) fn receipt(stdout: &str, research: &Value) -> Result<Value> {
    let mut lines = stdout
        .lines()
        .filter_map(|line| line.strip_prefix("G04_MIXED_OPERATOR "));
    let raw = lines.next().ok_or("missing G04 mixed operator receipt")?;
    if lines.next().is_some()
        || stdout
            .lines()
            .filter(|line| *line == format!("test {TEST} ... ok"))
            .count()
            != 1
    {
        return Err("G04 mixed operator execution inventory differs".into());
    }
    let result: Value = serde_json::from_str(raw).map_err(|error| error.to_string())?;
    validate(&result, &research["operator_sha256"])?;
    let mut tampered = result.clone();
    tampered["reverse"]["observations"]["mixed"]["pending_mutations"] = json!(0);
    if validate(&tampered, &research["operator_sha256"]).is_ok() {
        return Err("G04 mixed validator accepted a lost native pending guard".into());
    }
    let mut tampered = result.clone();
    tampered["source"]["observations"]["mixed"]["kinds"]["retrieval_receipt"] = json!(0);
    if validate(&tampered, &research["operator_sha256"]).is_ok() {
        return Err("G04 mixed validator accepted missing retained evidence".into());
    }
    let mut tampered = result.clone();
    tampered["reverse"]["observations"]["mixed"]["retained_receipts_without_snapshot"] = json!(0);
    if validate(&tampered, &research["operator_sha256"]).is_ok() {
        return Err("G04 mixed validator accepted lost historical receipt accounting".into());
    }
    let mut tampered = result.clone();
    tampered["generation_roles"]["reverse"] = tampered["generation_roles"]["native"].clone();
    if validate(&tampered, &research["operator_sha256"]).is_ok() {
        return Err("G04 mixed validator accepted reuse of an earlier Valkey generation".into());
    }
    let mut tampered = result.clone();
    tampered["writer_contest"]["competing_process_denied_after_kill"] = json!(false);
    if validate(&tampered, &research["operator_sha256"]).is_ok() {
        return Err(
            "G04 mixed validator accepted a second writer while the old lease lived".into(),
        );
    }
    for (field, value) in [
        ("output_absent_after_kill", json!(false)),
        ("source_rdb_after_sha256", json!("0".repeat(64))),
        ("private_projection", json!(null)),
    ] {
        let mut tampered = result.clone();
        tampered["prepublication_interruption"][field] = value;
        if validate(&tampered, &research["operator_sha256"]).is_ok() {
            return Err(format!(
                "G04 mixed validator accepted altered prepublication {field}"
            ));
        }
    }
    Ok(json!({"role":"g04-executed-offline-mixed-operator","test":TEST,"receipt":result}))
}

fn generation_roster(result: &Value) -> bool {
    let Some(roles) = result["generation_roles"].as_object() else {
        return false;
    };
    let expected = [
        "old",
        "native",
        "native_after_restart",
        "reverse",
        "reverse_after_restart",
    ];
    let mut seen = BTreeSet::new();
    roles.len() == expected.len()
        && expected.into_iter().all(|name| {
            roles.get(name).and_then(Value::as_str).is_some_and(|id| {
                id.len() == 40
                    && id
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                    && seen.insert(id)
            })
        })
}

fn receipt_projections(result: &Value) -> bool {
    let Some(rows) = result["retrieval_score_projections"].as_array() else {
        return false;
    };
    rows.len() == 2
        && rows.iter().zip(["down", "up"]).all(|(row, direction)| {
            let exact = row["exact_score"]
                .as_str()
                .and_then(|score| score.parse::<f64>().ok());
            let reported = row["stored_submitted_at"].as_f64();
            row["direction"] == direction
                && exact.zip(reported).is_some_and(|(exact, reported)| {
                    exact.is_finite()
                        && reported.is_finite()
                        && if direction == "down" {
                            reported < exact
                        } else {
                            reported > exact
                        }
                })
        })
}

fn resolved_old_writer(value: &Value) -> bool {
    value["receipt"]["status"] == "retained_saved_pause_outcomes_resolved"
        && value["receipt"]["scope"] == "mixed-state-v1"
        && value["receipt"]["authority"] == "offline_nonpromoting"
        && value["receipt"]["observations"]["mixed"]["kinds"]["saved_control_receipt"] == 1
        && value["receipt"]["observations"]["mixed"]["pending_mutations"] == 0
        && value["old_native_channel_refused"] == true
        && value["expected_revision"]
            .as_u64()
            .and_then(|revision| revision.checked_add(1))
            == value["resolved_revision"].as_u64()
        && value["resolved_revision"]
            .as_u64()
            .is_some_and(|revision| revision > 1)
        && sha(&value["receipt"]["sha256"])
        && sha(&value["witness_sha256"])
        && value["witness_sha256"] == value["receipt"]["witness_sha256"]
        && sha(&value["definition_sha256"])
        && sha(&value["command_receipt_sha256"])
        && value["guard_expiry_ms"]
            .as_i64()
            .zip(value["command_receipt_expiry_ms"].as_i64())
            .is_some_and(|(guard, command)| command > guard && guard > 0)
        && valid_checkpoint(&json!({
            "checkpoint_sha256": value["checkpoint_sha256"],
            "checkpoint_hex": value["checkpoint_hex"],
        }))
}

fn validate(result: &Value, operator_sha256: &Value) -> Result<()> {
    let reader = &result["legacy_reader_input"];
    let checkpoint = json!({
        "checkpoint_hex":reader["checkpoint_hex"],
        "checkpoint_sha256":result["rollback_checkpoint_sha256"],
    });
    let [source, forward, latest, reverse] =
        ["source", "forward", "latest", "reverse"].map(|key| &result[key]);
    let side = |stage: &Value| stage["observations"]["mixed"].clone();
    let source_side = side(source);
    let latest_side = side(latest);
    let historical = &result["retained_after_physical_expiry_reader_input"];
    let interrupted = &result["prepublication_interruption"];
    let projected = &interrupted["private_projection"];
    let stages = [source, forward, latest, reverse];
    if result["schema"] != "g04-mixed-operator/1"
        || result["scope"] != "private-mixed-state-checkpoint"
        || &result["operator_sha256"] != operator_sha256
        || result["external_provider_calls"] != 0
        || result["production_promotion"] != false
        || result["identity_retired_count"] != 6
        || result["unknown_charged_attempts"] != 1
        || result["unknown_observation"] != 1
        || result["fresh_generation_count"] != 5
        || result["stale_channels_refused"] != 3
        || !generation_roster(result)
        || result["disconnections"] != json!({"old":true,"native":true,"reverse":true})
        || result["writer_contest"]["first_process_reserved"] != true
        || result["writer_contest"]["owner_terminated_by_signal"] != 9
        || result["writer_contest"]["competing_process_denied_before_kill"] != true
        || result["writer_contest"]["competing_process_denied_after_kill"] != true
        || result["writer_contest"]["live_lease_absolute_expiry_ms"]
            .as_i64()
            .is_none_or(|ms| ms <= 0)
        || interrupted["operator_signal"] != 9
        || interrupted["output_absent_before_kill"] != true
        || interrupted["output_absent_after_kill"] != true
        || interrupted["input_capsule_sha256"] != latest["sha256"]
        || interrupted["input_capsule_after_sha256"] != latest["sha256"]
        || !sha(&interrupted["source_rdb_sha256"])
        || interrupted["source_rdb_sha256"] != interrupted["source_rdb_after_sha256"]
        || projected["status"] != "inspected"
        || projected["authority"] != "offline_nonpromoting"
        || projected["scope"] != "mixed-state-v1"
        || !sha(&projected["sha256"])
        || projected["sha256"] == interrupted["source_rdb_sha256"]
        || projected["observations"] != reverse["observations"]
        || !resolved_old_writer(&result["old_writer_readiness"])
        || !receipt_projections(result)
        || result["rollback_native_mutation_replay"] != true
        || !valid_checkpoint(&checkpoint)
        || !stages
            .into_iter()
            .zip(["exported", "reconciled", "exported", "reconciled"])
            .all(|(stage, status)| {
                stage["authority"] == "offline_nonpromoting"
                    && stage["scope"] == "mixed-state-v1"
                    && stage["status"] == status
                    && sha(&stage["sha256"])
                    && sha(&stage["observations"]["inventory_sha256"])
                    && sha(&stage["observations"]["mixed"]["observation_sha256"])
            })
        || ![forward, reverse].iter().all(|stage| {
            stage["aliases_added"] == 1 && stage["acknowledgement_aliases_projected"] == 1
        })
        || source_side != side(forward)
        || latest_side != side(reverse)
        || source_side["pending_mutations"] != 1
        || latest_side["pending_mutations"] != 2
        || source_side["retained_receipts_without_snapshot"] != 1
        || latest_side["retained_receipts_without_snapshot"] != 1
        || historical["result_id"] == result["retrieval_reader_input"]["result_id"]
        || historical["original_snapshot_absolute_expiry_ms"]
            .as_i64()
            .is_none_or(|expiry| {
                expiry <= 0
                    || historical["physical_deadlines"]
                        .as_object()
                        .is_none_or(|deadlines| {
                            deadlines.len() != 4
                                || deadlines.values().any(|deadline| {
                                    deadline.as_i64().is_none_or(|deadline| deadline <= expiry)
                                })
                        })
            })
        || source_side["kinds"]
            != json!({
                "retrieval_horizon":2,"retrieval_index":2,"retrieval_receipt":3,"retrieval_idempotency":3,
                "canonical_cache":1,"answer_cache":1,"suggestion_cache":1,"cooldown":1,
                "portal_mutation":2,"portal_audit":1,"query_audit":1,"engine_stats":1
            })
        || latest_side["kinds"]
            != json!({
                "retrieval_horizon":2,"retrieval_index":2,"retrieval_receipt":3,"retrieval_idempotency":3,
                "canonical_cache":1,"answer_cache":1,"suggestion_cache":1,"cooldown":1,
                "portal_mutation":2,"native_portal_mutation":2,"portal_audit":1,"query_audit":2,"engine_stats":2
            })
        || !["forward_us", "rollback_us"].into_iter().all(|key| {
            result[key]
                .as_u64()
                .is_some_and(|us| (1..=60_000_000).contains(&us))
        })
        || result["controls"]
            != json!([
                "source_identity_refused",
                "identity_drain_compare_failed_atomically",
                "live_quota_refused",
                "active_research_refused",
                "active_staged_refused",
                "stale_lineage_refused",
                "prepublication_interruption_retry",
                "lost_response_retry",
                "wrong_retrieval_tenant_refused",
                "shortened_retrieval_deadline_refused",
                "missing_retrieval_alias_refused",
                "logical_clock_forward_and_back",
                "mixed_tombstone_blocks_legacy_writer",
                "receipt_cjson_rounds_down",
                "receipt_cjson_rounds_up",
                "unexpected_receipt_score_refused",
                "missing_mixed_saved_source_refused",
                "retained_receipt_after_physical_snapshot_expiry",
                "malformed_retrieval_snapshot_refused",
                "foreign_retrieval_snapshot_refused",
                "invalid_retrieval_ordinal_refused"
            ])
    {
        return Err(
            "G04 mixed operator receipt differs from the required checkpoint rehearsal".into(),
        );
    }
    Ok(())
}
