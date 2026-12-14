//! Offline compilation of the study's original V1 rank-only control.
use super::{
    frozen_pools::document,
    selector_inputs::{self, NEUTRAL_FIXTURE_SHA256, ProjectedCard, STABILITY_CASES},
    transport::digest,
};
use serde_json::{Value, json};
use ssx_application::rerank::Candidate;
use ssx_infra::rerank::JevReranker;
use ssx_json::{JsonProfile, canonical_json_text};
use std::{io::Write, path::Path};

const W0_CANDIDATES: usize = 40;
pub(super) const FROZEN_V1_SHA256: &str =
    "93ea486848ccdc7778a0ce49973773402d84fbb2ca1b9a64eaabf5f37da6e078";
pub(super) const NEUTRAL_ID: &str = "neutral-w0-first40";

pub(super) struct PreparedW0Request {
    pub(super) receipt: Value,
    pub(super) input_bytes: Vec<u8>,
    pub(super) source_pool_ids: Vec<String>,
}

fn neutral_input() -> Result<Value, String> {
    let input = selector_inputs::neutral_fixture(NEUTRAL_ID)?;
    if input["candidates"].as_array().map(Vec::len) != Some(W0_CANDIDATES) {
        return Err("invalid W0 neutral operation".into());
    }
    Ok(input)
}

fn operation<'a>(
    inputs: &'a Value,
    id: &str,
    variant: &str,
) -> Result<(&'a Value, String), String> {
    let operations = inputs["operations"]
        .as_array()
        .ok_or("missing verified operations")?;
    let row = operations
        .iter()
        .find(|row| row["operation_id"] == id)
        .ok_or("unknown frozen W0 request operation")?;
    if !selector_inputs::complete_pool(row) {
        return Err("W0 request requires a complete frozen operation".into());
    }
    let kind = &row["kind"];
    let ordinal = operations
        .iter()
        .filter(|row| &row["kind"] == kind)
        .position(|row| row["operation_id"] == id)
        .ok_or("frozen W0 operation missing from its family")?
        + 1;
    let selector_id = match (kind.as_str(), variant) {
        (Some("research"), "base") => format!("research-{ordinal:02}-base-w0"),
        (Some("research"), "repeat" | "rotate") if STABILITY_CASES.contains(&ordinal) => {
            format!("research-{ordinal:02}-{variant}-w0")
        }
        (Some("navigation"), "base") => format!("navigation-{ordinal:02}-w0"),
        _ => return Err("W0 variant is not registered for this operation".into()),
    };
    Ok((row, selector_id))
}

fn compile(query: &str, cards: &[ProjectedCard]) -> Result<Vec<u8>, String> {
    let candidates: Vec<_> = cards
        .iter()
        .map(|card| Candidate {
            id: card.id.clone(),
            title: card.title.clone(),
            url: card.url.clone(),
            snippet: card.snippet.clone(),
        })
        .collect();
    JevReranker::request_body(query, &candidates)
        .ok_or_else(|| "W0 request exceeds the frozen compiler limits".into())
}

pub(super) fn cli(root: &Path, pin: &str, id: &str, variant: &str) -> Result<(), String> {
    let output = prepare(root, pin, id, variant)?;
    std::io::stdout()
        .lock()
        .write_all(&document(&output)?)
        .map_err(|error| error.to_string())
}

pub(super) fn prepare(root: &Path, pin: &str, id: &str, variant: &str) -> Result<Value, String> {
    let inputs = selector_inputs::prepare(root, pin)?;
    prepare_inputs(&inputs, pin, id, variant)
}

pub(super) fn prepare_for_replay(
    root: &Path,
    pin: &str,
    id: &str,
    variant: &str,
) -> Result<PreparedW0Request, String> {
    let inputs = selector_inputs::prepare(root, pin)?;
    prepare_inputs_for_replay(&inputs, pin, id, variant)
}

pub(super) fn prepare_inputs(
    inputs: &Value,
    pin: &str,
    id: &str,
    variant: &str,
) -> Result<Value, String> {
    let (receipt, _) = prepare_inputs_with_material(inputs, pin, id, variant)?;
    Ok(receipt)
}

pub(super) fn prepare_inputs_with_material(
    inputs: &Value,
    pin: &str,
    id: &str,
    variant: &str,
) -> Result<(Value, Vec<u8>), String> {
    let prepared = prepare_inputs_for_replay(inputs, pin, id, variant)?;
    Ok((prepared.receipt, prepared.input_bytes))
}

pub(super) fn prepare_inputs_for_replay(
    inputs: &Value,
    pin: &str,
    id: &str,
    variant: &str,
) -> Result<PreparedW0Request, String> {
    let neutral;
    let (input, selector_id, snapshot_sha256, neutral_fixture_sha256) = if id == NEUTRAL_ID {
        if variant != "base" {
            return Err("W0 variant is not registered for the neutral operation".into());
        }
        neutral = neutral_input()?;
        (
            &neutral,
            id.to_owned(),
            Value::Null,
            json!(NEUTRAL_FIXTURE_SHA256),
        )
    } else {
        let (row, selector_id) = operation(inputs, id, variant)?;
        (
            &row["selector_input"],
            selector_id,
            row["snapshot_sha256"].clone(),
            Value::Null,
        )
    };
    let query = input["query"].as_str().ok_or("missing verified W0 query")?;
    let mut cards: Vec<ProjectedCard> =
        serde_json::from_value(input["candidates"].clone()).map_err(|_| "invalid W0 cards")?;
    let source_pool_ids: Vec<_> = cards.iter().map(|card| card.id.clone()).collect();
    cards.truncate(W0_CANDIDATES);
    if cards.len() < 2 {
        return Err("W0 request requires at least two frozen cards".into());
    }
    if variant == "rotate" {
        cards.rotate_left(1);
    }
    let source_ids: Vec<_> = cards.iter().map(|card| card.id.clone()).collect();
    for (index, card) in cards.iter_mut().enumerate() {
        card.id = format!("c{index}");
    }
    let body = compile(query, &cards)?;
    let wire = json!({
        "schema": "coverage-jev-operation-input/1",
        "query": query,
        "candidates": cards,
    });
    let mut input_bytes = canonical_json_text(&wire.to_string(), JsonProfile::Utf8Compact)
        .map_err(|error| error.to_string())?;
    input_bytes.push(b'\n');
    let receipt = json!({
        "schema": "slopsearx-coverage-w0-request/1",
        "stage_uuid": inputs["stage_uuid"],
        "source_revision": inputs["source_revision"],
        "frozen_v1_source_sha256": FROZEN_V1_SHA256,
        "snapshot_index_sha256": pin,
        "snapshot_sha256": snapshot_sha256,
        "neutral_fixture_sha256": neutral_fixture_sha256,
        "operation_id": selector_id,
        "acquisition_operation_id": (id != NEUTRAL_ID).then_some(id),
        "variant": variant,
        "candidate_source_ids": source_ids,
        "operation_input_sha256": digest(&input_bytes),
        "request_sha256": digest(&body),
        "request_bytes": body.len(),
        "request_json": String::from_utf8(body).map_err(|_| "invalid W0 request UTF-8")?,
        "provider_requests": 0,
        "fresh_execution_authorized": false,
        "quality_credit": false,
    });
    Ok(PreparedW0Request {
        receipt,
        input_bytes,
        source_pool_ids,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn w0_request_matches_frozen_v1_bytes_for_neutral_and_unicode_cards() {
        let value = neutral_input().unwrap();
        let cards: Vec<ProjectedCard> =
            serde_json::from_value(value["candidates"].clone()).unwrap();
        let body = compile(value["query"].as_str().unwrap(), &cards).unwrap();
        assert_eq!(body.len(), 50_132);
        assert_eq!(
            digest(&body),
            "42c156cb53d96de6e6803223dd02869c5d0009a41acd8b61685e5dc53131a3ad"
        );

        let cards: Vec<ProjectedCard> = serde_json::from_value(json!([
            {"id":"c0","title":"Café 🍋","url":"https://example.invalid/e","snippet":"line\nquote\""},
            {"id":"c1","title":"second","url":"","snippet":"cœur"},
        ])).unwrap();
        let body = compile("naïve query", &cards).unwrap();
        assert_eq!(body.len(), 2433);
        assert_eq!(
            digest(&body),
            "bc98e9d0811e87b69bd83d16d3a4847c3a73f89129778d367167f0f4cd2b2a75"
        );
    }

    #[test]
    fn private_source_pool_does_not_change_the_existing_request_receipt() {
        let inputs = json!({});
        let (receipt, input_bytes) =
            prepare_inputs_with_material(&inputs, "snapshot-pin", NEUTRAL_ID, "base").unwrap();
        let prepared =
            prepare_inputs_for_replay(&inputs, "snapshot-pin", NEUTRAL_ID, "base").unwrap();

        assert_eq!(prepared.receipt, receipt);
        assert_eq!(prepared.input_bytes, input_bytes);
        assert_eq!(prepared.source_pool_ids.len(), W0_CANDIDATES);
        assert_eq!(prepared.source_pool_ids[0], "c0");
        assert!(prepared.receipt.get("source_pool_ids").is_none());
    }
}
