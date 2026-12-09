//! Replay the frozen V1 control response without provider access.
use super::{frozen_pools::document, response_archive::read_archive, w0_request};
use serde_json::{Value, json};
use ssx_infra::rerank::replay_frozen_w0_response;
use std::{io::Write, path::Path};

pub(super) async fn cli(
    snapshots: &Path,
    pin: &str,
    id: &str,
    variant: &str,
    archive: &Path,
    receipt_pin: &str,
) -> Result<(), String> {
    let request = w0_request::prepare(snapshots, pin, id, variant)?;
    let output = replay(&request, variant, archive, receipt_pin).await?;
    std::io::stdout()
        .lock()
        .write_all(&document(&output)?)
        .map_err(|error| error.to_string())
}

pub(super) async fn replay(
    request: &Value,
    variant: &str,
    archive: &Path,
    receipt_pin: &str,
) -> Result<Value, String> {
    let (receipt, body) =
        read_archive(archive, receipt_pin, request).map_err(|error| format!("W0 {error}"))?;
    let candidates = request["candidate_source_ids"]
        .as_array()
        .ok_or("missing verified W0 source identities")?;
    let replay = replay_frozen_w0_response(&body, candidates.len()).await;
    let ordered_ids = replay.ordered_indices.as_ref().map(|indices| {
        indices
            .iter()
            .map(|index| format!("c{index}"))
            .collect::<Vec<_>>()
    });
    let ordered_source_ids = replay.ordered_indices.as_ref().map_or_else(
        || candidates.clone(),
        |indices| {
            indices
                .iter()
                .map(|&index| candidates[index].clone())
                .collect()
        },
    );
    Ok(json!({
        "schema": "slopsearx-coverage-w0-response-replay/1",
        "stage_uuid": receipt.stage_uuid,
        "source_revision": receipt.source_revision,
        "frozen_v1_source_sha256": request["frozen_v1_source_sha256"],
        "snapshot_index_sha256": request["snapshot_index_sha256"],
        "snapshot_sha256": request["snapshot_sha256"],
        "neutral_fixture_sha256": request["neutral_fixture_sha256"],
        "operation_id": receipt.operation_id,
        "acquisition_operation_id": request["acquisition_operation_id"],
        "variant": variant,
        "operation_input_sha256": request["operation_input_sha256"],
        "request_sha256": receipt.request_body_sha256,
        "archive_receipt_sha256": receipt_pin,
        "response_sha256": receipt.response_body_sha256,
        "response_bytes": body.len(),
        "status": if ordered_ids.is_some() { "applied" } else { "fallback" },
        "ordered_ids": ordered_ids,
        "ordered_source_ids": ordered_source_ids,
        "current_strict_json_compatible": replay.strict_reason == "strict_current_parser_accepts",
        "current_strict_json_reason": replay.strict_reason,
        "usage": replay.usage.map(|(input, output)| json!({
            "input_tokens": input,
            "output_tokens": output,
        })),
        "provider_requests": 0,
        "fresh_execution_authorized": false,
        "quality_credit": false,
    }))
}
