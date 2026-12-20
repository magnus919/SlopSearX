//! Read the terminal and provisional result receipts emitted by the registered selector.
use super::*;
use crate::{
    capture_schedule::validate_unique_json_keys,
    frozen_pipeline::canonical_line,
    private_artifacts::{private_directory, read_pinned_file},
};
use serde_json::json;
use std::{fs, io::ErrorKind};

pub(crate) struct RetainedSelector<'a> {
    pub(crate) result_root: &'a Path,
    pub(crate) archive_root: &'a Path,
    pub(crate) terminal_sha256: &'a str,
    pub(crate) registration_sha256: &'a str,
}

fn canonical_receipt(raw: &[u8]) -> Result<Value, String> {
    validate_unique_json_keys(raw).map_err(|_| "selector receipt contains duplicate keys")?;
    let value: Value = serde_json::from_slice(raw).map_err(|_| "selector receipt invalid")?;
    if canonical_line(&value)? != raw {
        return Err("selector receipt is not canonical".into());
    }
    Ok(value)
}

pub(crate) async fn replay_retained(
    inputs: &Value,
    manifest: &Value,
    active_registration: Value,
    retained: RetainedSelector<'_>,
) -> Result<Value, String> {
    let registration: Registration = serde_json::from_value(active_registration)
        .map_err(|_| "retained selector registration invalid")?;
    let operations = schedule(inputs, manifest, &registration)?;
    let snapshot_pin = inputs["snapshot_index_sha256"]
        .as_str()
        .ok_or("selector snapshot pin missing")?;
    let stage = &registration.stage_uuid;
    private_directory(retained.result_root)?;
    private_directory(retained.archive_root)?;
    private_directory(&retained.archive_root.join(stage))?;
    let terminal_raw = read_pinned_file(
        &retained
            .result_root
            .join(format!("{stage}.terminal-inventory.json")),
        retained.terminal_sha256,
        4_000_000,
        true,
    )?;
    let terminal = canonical_receipt(&terminal_raw)?;
    let expected_rows: Vec<_> = operations
        .iter()
        .map(|op| {
            json!({
                "operation_id": op.id, "state": "complete-success",
            })
        })
        .collect();
    if terminal["schema"] != "coverage-jev-terminal-inventory/1"
        || terminal["stage_uuid"] != *stage
        || terminal["registration_sha256"] != retained.registration_sha256
        || terminal["source_revision"] != registration.source_revision
        || terminal["source_closure_sha256"] != registration.pins.qualified_source_closure
        || terminal["protocol_sha256"] != registration.pins.protocol
        || terminal["status"] != "all-registered-calls-complete"
        || terminal["all_calls_complete"] != true
        || terminal["operations"] != json!(expected_rows)
    {
        return Err(
            "retained selector terminal is incomplete or does not bind the registration".into(),
        );
    }
    let observations = terminal["resource_observations"]
        .as_array()
        .filter(|rows| rows.len() == operations.len())
        .ok_or("retained selector observation inventory mismatch")?;
    let expected_slots = operations.iter().map(|op| op.id.as_str()).collect();
    response_archive::verify_stage_slots(retained.archive_root, stage, &expected_slots)?;
    let mut orders = BTreeMap::new();
    let mut stability = BTreeMap::<String, BTreeMap<&str, BTreeMap<&str, Vec<String>>>>::new();
    let mut navigation = BTreeMap::new();
    let mut usage_rows = Vec::with_capacity(operations.len());
    let (mut total_input, mut total_output) = (0, 0);
    for (index, (op, observation)) in operations.iter().zip(observations).enumerate() {
        private_directory(&retained.archive_root.join(stage).join(&op.id))?;
        let result_pin = observation["result_receipt_sha256"]
            .as_str()
            .ok_or("retained selector result pin missing")?;
        let raw = read_pinned_file(
            &retained
                .result_root
                .join(format!("{stage}.{}.result.json", op.id)),
            result_pin,
            65_536,
            true,
        )?;
        let result = canonical_receipt(&raw)?;
        match fs::symlink_metadata(
            retained
                .result_root
                .join(format!("{stage}.{}.correction.json", op.id)),
        ) {
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            _ => {
                return Err(
                    "retained selector result corrected or correction state unavailable".into(),
                );
            }
        }
        let archive_pin = result["archive_receipt_sha256"]
            .as_str()
            .filter(|pin| is_digest(pin))
            .ok_or("retained selector archive pin missing")?;
        let key = op
            .acquisition
            .and_then(|row| row["operation_id"].as_str())
            .unwrap_or(&op.id);
        let replay = replay_operation(
            inputs,
            snapshot_pin,
            op,
            key,
            retained.archive_root,
            archive_pin,
        )
        .await?;
        let (input, output) = validate_result(
            &registration,
            retained.registration_sha256,
            (op, index + 1),
            observation,
            &result,
            &replay,
        )?;
        if !record_order(op, &replay, &mut orders)? {
            return Err("retained selector replay did not succeed".into());
        }
        if let Some(row) = op.acquisition {
            match row["kind"].as_str() {
                Some("research") => {
                    let incumbent = row["selector_input"]["incumbent_order"]
                        .as_array()
                        .ok_or("missing research incumbent order")?;
                    let order = full_order(incumbent, &replay.selection.ordered_ids, op.arm)?;
                    let arm = match op.arm {
                        Arm::W0 => "w0",
                        Arm::Coverage => "candidate",
                    };
                    let variants = stability
                        .entry(key.to_owned())
                        .or_default()
                        .entry(arm)
                        .or_default();
                    if variants.insert(op.variant, order).is_some() {
                        return Err("duplicate retained selector variant".into());
                    }
                }
                Some("navigation") => {
                    let first = replay
                        .selection
                        .ordered_ids
                        .first()
                        .ok_or("retained navigation selector returned an empty order")?;
                    if navigation.insert(key.to_owned(), first.clone()).is_some() {
                        return Err("duplicate retained selector navigation operation".into());
                    }
                }
                _ => return Err("retained selector operation kind invalid".into()),
            }
        }
        usage_rows.push(json!({
            "operation_id": op.id,
            "input_tokens": input,
            "output_tokens": output,
            "archive_receipt_sha256": archive_pin,
        }));
        total_input += input;
        total_output += output;
    }
    if terminal["input_tokens"] != total_input
        || terminal["output_tokens"] != total_output
        || total_input > 3_000_000
        || total_output > 256_000
    {
        return Err("retained selector terminal usage mismatch".into());
    }
    // A base-only case is not a stability case.
    stability.retain(|_, arms| arms.values().any(|variants| variants.len() > 1));
    if stability.len() != STABILITY_CASES.len()
        || stability.values().any(|arms| {
            arms.len() != 2
                || arms
                    .values()
                    .any(|variants| variants.keys().copied().ne(["base", "repeat", "rotate"]))
        })
    {
        return Err("retained selector stability case inventory mismatch".into());
    }
    Ok(json!({
        "research_orders": orders,
        "stability_orders": stability,
        "navigation_top_card": navigation,
        "operation_rows": expected_rows,
        "usage_rows": usage_rows,
    }))
}

fn validate_result(
    registration: &Registration,
    registration_pin: &str,
    (op, sequence): (&Operation<'_>, usize),
    observation: &Value,
    result: &Value,
    replay: &OperationReplay,
) -> Result<(u64, u64), String> {
    let raw = &replay.raw;
    let (status, parser, source_pin, usage) = match op.arm {
        Arm::Coverage => (
            "selected",
            "coverage",
            &registration.pins.coverage_source,
            &raw["audit"]["usage"],
        ),
        Arm::W0 => (
            "complete-original-v1",
            "original-v1",
            &registration.pins.production_rerank_source,
            &raw["usage"],
        ),
    };
    let provenance = &result["execution_provenance"];
    if result["schema"] != "coverage-jev-operation-result/1"
        || result["provisional"] != true
        || result["stage_uuid"] != registration.stage_uuid
        || result["source_revision"] != registration.source_revision
        || result["protocol_sha256"] != registration.pins.protocol
        || result["source_closure_sha256"] != registration.pins.qualified_source_closure
        || result["operation_id"] != op.id
        || result["status"] != status
        || result.get("terminal_reason") != Some(&Value::Null)
        || result["timed_out"] != false
        || result["provider_dispatch"] != true
        || result["provider_dispatch_count"] != 1
        || result["parser_mode"] != parser
        || provenance["schema"] != "coverage-selector-execution-provenance/1"
        || provenance["registration_sha256"] != registration_pin
        || provenance["transport_kind"] != "native-registered"
        || provenance["stage_uuid"] != registration.stage_uuid
        || provenance["source_revision"] != registration.source_revision
        || provenance["operation_id"] != op.id
        || provenance["parser_mode"] != parser
        || provenance["source_sha256"] != *source_pin
        || provenance["operation_input_sha256"] != raw["operation_input_sha256"]
        || provenance["request_body_sha256"] != raw["request_sha256"]
        || result["operation_input_sha256"] != raw["operation_input_sha256"]
        || result["request_body_sha256"] != raw["request_sha256"]
        || result["request_bytes"] != replay.request["request_bytes"]
        || result["response_sha256"] != raw["response_sha256"]
        || result["response_bytes"] != raw["response_bytes"]
        || result["archive_receipt_sha256"] != raw["archive_receipt_sha256"]
        || result["ordered_ids"] != raw["ordered_ids"]
        || observation["operation_id"] != op.id
        || observation["status"] != "observed"
        || observation["serialization_scope"] != "same-study-ledger-lock"
        || observation["elapsed_ms_through_final_receipt_fsync"]
            .as_u64()
            .is_none()
    {
        return Err(format!(
            "retained selector result binding mismatch: {}",
            op.id
        ));
    }
    let order_verified = match op.arm {
        Arm::Coverage => result["ranking_status"] == "selected",
        Arm::W0 => {
            result["native_status"] == "applied"
                && result["native_ordered_ids"] == raw["ordered_ids"]
                && result["native_strict_json_compatible"] == raw["current_strict_json_compatible"]
                && result["native_strict_json_reason"] == raw["current_strict_json_reason"]
        }
    };
    if !order_verified {
        return Err(format!(
            "retained selector replay order or status mismatch: {}",
            op.id
        ));
    }
    let input = token_count(&usage["input_tokens"], 128_000)
        .ok_or("retained selector input usage unknown or over limit")?;
    let output = token_count(&usage["output_tokens"], 32_000)
        .ok_or("retained selector output usage unknown or over limit")?;
    if result["usage_state"] != "known"
        || result["serialized_operation_sequence"] != sequence
        || result["max_concurrent_operations_observed"] != 1
        || [
            "archive_receipt_sha256",
            "provider_dispatch_count",
            "request_bytes",
            "response_bytes",
            "usage_state",
            "input_tokens_observed",
            "output_tokens_observed",
            "serialized_operation_sequence",
            "max_concurrent_operations_observed",
        ]
        .into_iter()
        .any(|key| observation[key] != result[key])
        || result["input_tokens_observed"] != input
        || result["output_tokens_observed"] != output
    {
        return Err(format!(
            "retained selector observations do not match replay: {}",
            op.id
        ));
    }
    Ok((input, output))
}

pub(super) fn token_count(value: &Value, maximum: u64) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| {
            let text = value.as_str()?;
            let count = text.parse::<u64>().ok()?;
            (text == count.to_string()).then_some(count)
        })
        .filter(|count| *count <= maximum)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{frozen_pipeline::canonical_line, frozen_pools::write_once};
    use std::os::unix::fs::DirBuilderExt;

    mod selection_fixture {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/coverage_selector_success.rs"
        ));
    }

    pub(crate) async fn seal_fixture(
        inputs: &Value,
        manifest: &Value,
        active: &Value,
        active_pin: &str,
        results: &Path,
        archive: &Path,
    ) -> Value {
        let registration: Registration = serde_json::from_value(active.clone()).unwrap();
        let scheduled = schedule(inputs, manifest, &registration).unwrap();
        let snapshot_pin = inputs["snapshot_index_sha256"].as_str().unwrap();
        let stage = &registration.stage_uuid;
        let stage_root = archive.join(stage);
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&stage_root)
            .unwrap();
        // Production shares this root across stages.
        fs::DirBuilder::new()
            .mode(0o700)
            .create(archive.join("other-stage"))
            .unwrap();
        let mut rows = Vec::new();
        let mut observations = Vec::new();
        for (index, op) in scheduled.iter().enumerate() {
            let id = op
                .acquisition
                .and_then(|row| row["operation_id"].as_str())
                .unwrap_or(&op.id);
            let w0 = op.arm == Arm::W0;
            let request = if w0 {
                w0_request::prepare_inputs_for_replay(inputs, snapshot_pin, id, op.variant)
                    .unwrap()
                    .receipt
            } else {
                coverage_request::prepare_inputs(inputs, snapshot_pin, id, op.variant)
                    .unwrap()
                    .0
            };
            let body = selection_fixture::selector_success_response(&request, w0);
            let slot = stage_root.join(&op.id);
            fs::DirBuilder::new().mode(0o700).create(&slot).unwrap();
            let receipt = canonical_line(&json!({
                "schema":"intent-ranking-response-archive/1", "stage_uuid":stage,
                "operation_id":op.id, "request_body_sha256":request["request_sha256"],
                "source_revision":registration.source_revision, "complete":true,
                "status":"complete", "http_status":200, "response_body_sha256":digest(&body),
                "response_body_bytes":body.len(),
            }))
            .unwrap();
            let archive_pin = digest(&receipt);
            write_once(&slot.join("receipt.json"), &receipt).unwrap();
            write_once(&slot.join("response.bin"), &body).unwrap();
            let replay = replay_operation(inputs, snapshot_pin, op, id, archive, &archive_pin)
                .await
                .unwrap()
                .raw;
            let parser = if w0 { "original-v1" } else { "coverage" };
            let source_pin = if w0 {
                &registration.pins.production_rerank_source
            } else {
                &registration.pins.coverage_source
            };
            let result = json!({
                "schema":"coverage-jev-operation-result/1", "stage_uuid":stage,
                "source_revision":registration.source_revision, "protocol_sha256":registration.pins.protocol,
                "source_closure_sha256":registration.pins.qualified_source_closure,
                "operation_id":op.id, "provisional":true,
                "status":if w0 {"complete-original-v1"} else {"selected"},
                "terminal_reason":null, "timed_out":false, "parser_mode":parser,
                "provider_dispatch":true, "provider_dispatch_count":1,
                "execution_provenance":{
                    "schema":"coverage-selector-execution-provenance/1",
                    "registration_sha256":active_pin, "stage_uuid":stage, "source_revision":registration.source_revision,
                    "operation_id":op.id, "parser_mode":parser, "source_sha256":source_pin, "transport_kind":"native-registered",
                    "operation_input_sha256":request["operation_input_sha256"], "request_body_sha256":request["request_sha256"],
                },
                "operation_input_sha256":request["operation_input_sha256"], "request_body_sha256":request["request_sha256"],
                "request_bytes":request["request_bytes"], "response_bytes":body.len(), "response_sha256":digest(&body),
                "archive_receipt_sha256":archive_pin, "ordered_ids":replay["ordered_ids"],
                "native_ordered_ids": if w0 {replay["ordered_ids"].clone()} else {Value::Null},
                "native_status": if w0 {replay["status"].clone()} else {Value::Null},
                "native_strict_json_compatible":replay["current_strict_json_compatible"],
                "native_strict_json_reason":replay["current_strict_json_reason"],
                "ranking_status": if w0 {Value::Null} else {json!("selected")},
                "usage_state":"known", "input_tokens_observed":12, "output_tokens_observed":3,
                "serialized_operation_sequence":index+1, "max_concurrent_operations_observed":1,
            });
            let result_raw = canonical_line(&result).unwrap();
            write_once(
                &results.join(format!("{stage}.{}.result.json", op.id)),
                &result_raw,
            )
            .unwrap();
            let mut observation = json!({
                "operation_id":op.id, "status":"observed", "serialization_scope":"same-study-ledger-lock",
                "elapsed_ms_through_final_receipt_fsync":0, "result_receipt_sha256":digest(&result_raw),
            });
            for name in [
                "archive_receipt_sha256",
                "provider_dispatch_count",
                "request_bytes",
                "response_bytes",
                "usage_state",
                "input_tokens_observed",
                "output_tokens_observed",
                "serialized_operation_sequence",
                "max_concurrent_operations_observed",
            ] {
                observation[name] = result[name].clone();
            }
            rows.push(json!({"operation_id":op.id,"state":"complete-success"}));
            observations.push(observation);
        }
        let terminal = json!({
            "schema":"coverage-jev-terminal-inventory/1", "stage_uuid":stage,
            "source_revision":registration.source_revision, "registration_sha256":active_pin,
            "protocol_sha256":registration.pins.protocol, "source_closure_sha256":registration.pins.qualified_source_closure,
            "status":"all-registered-calls-complete", "all_calls_complete":true, "operations":rows,
            "input_tokens":12 * rows.len(), "output_tokens":3 * rows.len(), "resource_observations":observations,
        });
        let raw = canonical_line(&terminal).unwrap();
        write_once(
            &results.join(format!("{stage}.terminal-inventory.json")),
            &raw,
        )
        .unwrap();
        terminal
    }

    #[test]
    fn retained_usage_accepts_the_producers_exact_integer_and_decimal_string_forms() {
        assert_eq!(token_count(&json!("12"), 12), Some(12));
        assert_eq!(token_count(&json!(12), 12), Some(12));
        for value in [
            json!(null),
            json!("012"),
            json!("+12"),
            json!(12.0),
            json!(13),
        ] {
            assert_eq!(token_count(&value, 12), None);
        }
    }
}
