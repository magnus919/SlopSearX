//! Prepare paired answer requests from sealed source contexts without provider calls.
use super::{read_bounded, transport::digest};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    path::Path,
};

const MAX_INPUT_BYTES: usize = 32 * 1024 * 1024;
const MAX_ANSWER_BYTES: usize = 384_000;
const MAX_TASKS: usize = 8;
const MAX_CARDS: usize = 80;
const MAX_CONTEXT_CHARS: usize = 8_000;
const PASSAGE_CHARS: usize = 600;
const OPENING_PREFIX: usize = 10;
const MAX_DELIVERED_SOURCES: usize = 5;
const ARMS: [&str; 2] = ["w0", "candidate"];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Task {
    task_index: usize,
    task_id: String,
    task_question: String,
    purpose: String,
    critical_checks: Vec<Check>,
    card_ids: Vec<String>,
    source_id_by_card_id: BTreeMap<String, String>,
    captures: BTreeMap<String, Capture>,
    expected_capture_inventory_sha256: String,
    orders: BTreeMap<String, Vec<String>>,
}

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Check {
    id: String,
    description: String,
}

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Capture {
    state: String,
    context: Value,
    context_sha256: Value,
}

pub(super) fn identifier(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn nonblank(value: &str) -> bool {
    value
        .chars()
        .any(|c| !c.is_whitespace() && !matches!(c, '\u{1c}'..='\u{1f}'))
}

fn bytes<T: serde::Serialize>(value: &T) -> Result<Vec<u8>, String> {
    serde_json::to_vec(value).map_err(|error| error.to_string())
}

fn answer_schema(check_ids: &[&str]) -> Value {
    json!({
        "type": "object", "additionalProperties": false, "required": ["facets"],
        "properties": {
            "facets": {
                "type": "array", "items": {
                    "type": "object", "additionalProperties": false,
                    "required": ["facet_id", "conclusion", "claims"],
                    "properties": {
                        "facet_id": {"enum": check_ids},
                        "conclusion": {"type": "string"},
                        "claims": {
                            "type": "array", "items": {
                                "type": "object", "additionalProperties": false, "required": ["text", "evidence_ids"],
                                "properties": {
                                    "text": {"type": "string"},
                                    "evidence_ids": {"type": "array", "items": {"type": "string"}, "uniqueItems": true}
                                }
                            }
                        }
                    }
                }
            }
        }
    })
}

fn prepare_task(task: Task) -> Result<Value, String> {
    if !identifier(&task.task_id) || !nonblank(&task.task_question) || !nonblank(&task.purpose) {
        return Err("invalid answer task identity or text".into());
    }
    let cards: BTreeSet<_> = task.card_ids.iter().collect();
    if cards.len() != task.card_ids.len()
        || !(1..=MAX_CARDS).contains(&cards.len())
        || cards.iter().any(|id| !identifier(id))
        || cards != task.source_id_by_card_id.keys().collect()
    {
        return Err("invalid answer card inventory or source map".into());
    }
    let sources: BTreeSet<_> = task.source_id_by_card_id.values().collect();
    if sources != task.captures.keys().collect() || sources.iter().any(|id| !identifier(id)) {
        return Err("invalid answer capture coverage".into());
    }
    // Serializing as a Value uses the canonical object order, including nested rows.
    let capture_sha = digest(&bytes(&json!(task.captures))?);
    if capture_sha != task.expected_capture_inventory_sha256 {
        return Err("answer capture digest mismatch".into());
    }
    if task.orders.len() != ARMS.len()
        || ARMS.iter().any(|arm| {
            task.orders.get(*arm).is_none_or(|order| {
                order.len() != cards.len() || order.iter().collect::<BTreeSet<_>>() != cards
            })
        })
    {
        return Err("invalid paired answer order".into());
    }
    let check_ids: Vec<_> = task
        .critical_checks
        .iter()
        .map(|check| check.id.as_str())
        .collect();
    if check_ids.is_empty()
        || check_ids.iter().collect::<BTreeSet<_>>().len() != check_ids.len()
        || task
            .critical_checks
            .iter()
            .any(|check| !identifier(&check.id) || !nonblank(&check.description))
    {
        return Err("invalid answer check inventory".into());
    }

    let mut catalog = BTreeMap::new();
    let mut passages = BTreeMap::new();
    for (source_id, capture) in &task.captures {
        if capture.state.is_empty() {
            return Err("invalid capture state".into());
        }
        if capture.state != "success" {
            if !capture.context.is_null() || !capture.context_sha256.is_null() {
                return Err("unavailable capture cannot carry context".into());
            }
            continue;
        }
        let text = capture
            .context
            .as_str()
            .ok_or("missing successful context")?;
        let text_sha = digest(text.as_bytes());
        if capture.context_sha256 != text_sha {
            return Err("answer context digest mismatch".into());
        }
        let chars: Vec<_> = text.chars().take(MAX_CONTEXT_CHARS + 1).collect();
        if chars.len() > MAX_CONTEXT_CHARS {
            return Err("answer context exceeds character bound".into());
        }
        let mut source_passages = Vec::new();
        for (index, chunk) in chars.chunks(PASSAGE_CHARS).enumerate() {
            let code = format!("D{}E{:04}", task.task_index, catalog.len() + 1);
            let start = index * PASSAGE_CHARS;
            let end = start + chunk.len();
            let passage: String = chunk.iter().collect();
            let identity = format!("{source_id}\0{text_sha}\0{start}\0{end}");
            catalog.insert(
                code.clone(),
                json!({
                    "source_id": source_id, "original_evidence_id": digest(identity.as_bytes()),
                    "context_sha256": text_sha, "start": start, "end": end, "text": passage,
                    "passage_sha256": digest(passage.as_bytes()),
                }),
            );
            source_passages.push(json!({"evidence_id": code, "text": passage}));
        }
        passages.insert(source_id, source_passages);
    }

    let schema = answer_schema(&check_ids);
    let task_input = json!({
        "task_id": task.task_id, "kind": "research", "query": task.task_question,
        "purpose": task.purpose, "critical_checks": task.critical_checks,
    });
    let mut answers = Vec::with_capacity(ARMS.len());
    for arm in ARMS {
        let order = &task.orders[arm];
        let prefix = &order[..order.len().min(OPENING_PREFIX)];
        let mut seen = BTreeSet::new();
        let mut outcomes = Vec::new();
        let mut delivered_sources = Vec::new();
        let mut delivered_source_ids = Vec::new();
        let mut delivered_evidence_ids = Vec::new();
        for card in prefix {
            let source = &task.source_id_by_card_id[card];
            let state = if seen.insert(source) {
                task.captures[source].state.as_str()
            } else {
                "duplicate"
            };
            let delivered = state == "success" && delivered_sources.len() < MAX_DELIVERED_SOURCES;
            outcomes.push(json!({"card_id": card, "state": state, "delivered": delivered}));
            if delivered {
                let source_passages = &passages[source];
                delivered_source_ids.push(source);
                delivered_evidence_ids
                    .extend(source_passages.iter().map(|row| &row["evidence_id"]));
                delivered_sources.push(json!({"source_id": source, "passages": source_passages}));
            }
        }
        let body = json!({
            "task": task_input, "cards": prefix, "opening_outcomes": outcomes,
            "delivered_sources": delivered_sources, "output_schema": schema,
        });
        let raw = bytes(&body)?;
        if raw.len() > MAX_ANSWER_BYTES {
            return Err("paired answer input exceeds byte bound".into());
        }
        answers.push(json!({
            "arm": arm, "body": body, "body_sha256": digest(&raw),
            "delivered_source_ids": delivered_source_ids,
            "delivered_evidence_ids": delivered_evidence_ids,
        }));
    }
    Ok(json!({
        "task_id": task.task_id, "capture_inventory_sha256": capture_sha,
        "catalog_sha256": digest(&bytes(&catalog)?), "catalog": catalog, "answers": answers,
    }))
}

pub(super) fn cli(input: &Path, input_sha256: &str) -> Result<(), String> {
    let raw = read_bounded(input, MAX_INPUT_BYTES)?;
    if digest(&raw) != input_sha256 {
        return Err("paired answer input digest mismatch".into());
    }
    let value: Value =
        serde_json::from_slice(&raw).map_err(|_| "invalid paired answer input JSON")?;
    if bytes(&value)? != raw {
        return Err("paired answer input JSON is not canonical".into());
    }
    let tasks: Vec<Task> =
        serde_json::from_value(value).map_err(|_| "invalid paired answer input")?;
    let mut seen = BTreeSet::new();
    if !(1..=MAX_TASKS).contains(&tasks.len())
        || tasks
            .iter()
            .enumerate()
            .any(|(index, task)| task.task_index != index + 1 || !seen.insert(&task.task_id))
    {
        return Err("invalid paired answer task inventory".into());
    }
    let pairs = tasks
        .into_iter()
        .map(prepare_task)
        .collect::<Result<Vec<_>, _>>()?;
    let output = json!({
        "schema": "slopsearx-coverage-answer-pairs/1", "input_sha256": input_sha256,
        "provider_requests": 0, "pairs": pairs,
    });
    let mut stdout = std::io::stdout().lock();
    serde_json::to_writer(&mut stdout, &output).map_err(|error| error.to_string())?;
    stdout.write_all(b"\n").map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task() -> Task {
        let cards: Vec<_> = (0..12).map(|index| format!("c{index}")).collect();
        let mut sources = BTreeMap::new();
        let mut captures = BTreeMap::new();
        for (index, card) in cards.iter().enumerate() {
            if index == 1 {
                sources.insert(card.clone(), "s0".to_owned());
                continue;
            }
            let source = format!("s{index}");
            let text = if index == 0 {
                "α".repeat(599) + "🦀\u{1f}"
            } else {
                format!("Public evidence {index}. {}", "α".repeat(605))
            };
            let checksum = digest(text.as_bytes());
            captures.insert(
                source.clone(),
                if index == 2 {
                    json!({"state": "barrier_detected", "context": null, "context_sha256": null})
                } else {
                    json!({"state": "success", "context": text, "context_sha256": checksum})
                },
            );
            sources.insert(card.clone(), source);
        }
        let reverse: Vec<_> = cards.iter().rev().collect();
        serde_json::from_value(json!({
            "task_index": 1,
            "task_id": "D-R01",
            "task_question": "What does the public evidence establish?",
            "purpose": "Compare supported limitations.",
            "critical_checks": [{"id": "f1", "description": "State supported limits."}],
            "card_ids": cards,
            "source_id_by_card_id": sources,
            "captures": captures,
            "expected_capture_inventory_sha256": digest(&bytes(&captures).unwrap()),
            "orders": {"w0": cards, "candidate": reverse},
        }))
        .unwrap()
    }

    #[test]
    fn native_answer_pairs_match_python_bytes_for_unicode_aliases_and_failures() {
        let pair = prepare_task(task()).unwrap();
        // These digests come from the independent Python reference on the same inputs.
        assert_eq!(
            pair["catalog_sha256"],
            "434caf4a6c755be690a146096cafb1d20746c2398ec337b011cfaae534b89027"
        );
        let w0 = &pair["answers"][0];
        let candidate = &pair["answers"][1];
        assert_eq!(
            w0["body_sha256"],
            "7928ef17642e5818e876c37205101dc5175e9d0fe2cc371ca9315b66a51ef152"
        );
        assert_eq!(
            candidate["body_sha256"],
            "2e44061bdaf172ed26ccb9b64f35c86ed9e9f1b455bc96e302202599bd71a7db"
        );
        assert_eq!(
            w0["delivered_source_ids"],
            json!(["s0", "s3", "s4", "s5", "s6"])
        );
        assert_eq!(
            candidate["delivered_source_ids"],
            json!(["s11", "s10", "s9", "s8", "s7"])
        );
        assert_eq!(w0["body"]["opening_outcomes"][1]["state"], "duplicate");
        assert_eq!(
            w0["body"]["opening_outcomes"][2]["state"],
            "barrier_detected"
        );
        assert!(w0["body"].get("arm").is_none());
    }

    #[test]
    fn native_answer_pairs_refuse_stale_capture_pins_and_changed_membership() {
        let mut input = task();
        input.expected_capture_inventory_sha256 = "0".repeat(64);
        assert!(
            prepare_task(input)
                .unwrap_err()
                .contains("capture digest mismatch")
        );
        let mut input = task();
        input.orders.get_mut("w0").unwrap()[0] = "c1".to_owned();
        assert!(
            prepare_task(input)
                .unwrap_err()
                .contains("invalid paired answer order")
        );
    }
}
