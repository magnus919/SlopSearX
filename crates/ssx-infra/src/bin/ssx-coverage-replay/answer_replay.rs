//! Offline structural replay of a digest-pinned paired-answer archive.
use super::{
    acquisition::valid_uuid,
    answer_pairs::identifier,
    coverage_response::UniqueMap,
    read_bounded,
    response_archive::read_archive,
    transport::{digest, is_digest},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json, value::RawValue};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    path::Path,
};

const MAX_INPUT: usize = 16 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    stage_uuid: String,
    source_revision: String,
    operation_id: String,
    request_sha256: String,
    archive_receipt_sha256: String,
    assignment: Option<Assignment>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Assignment {
    critical_check_ids: Vec<String>,
    delivered_source_ids: BTreeSet<String>,
    delivered_evidence_ids: BTreeSet<String>,
    catalog_json: String,
    catalog_sha256: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    facets: Vec<Facet>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Facet {
    claims: Vec<Claim>,
    conclusion: String,
    facet_id: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Claim {
    evidence_ids: Vec<String>,
    text: String,
}

#[derive(Deserialize)]
struct Passage {
    source_id: String,
    context_sha256: String,
    original_evidence_id: String,
    start: usize,
    end: usize,
}

fn inspect(raw: &RawValue, depth: usize) -> Result<(), serde_json::Error> {
    if depth > 128 {
        return Err(serde::de::Error::custom("answer JSON nesting limit"));
    }
    let text = raw.get();
    match text.as_bytes()[0] {
        b'{' => {
            let fields: UniqueMap<&RawValue> = serde_json::from_str(text)?;
            for value in fields.0.values() {
                inspect(value, depth + 1)?;
            }
        }
        b'[' => {
            let values: Vec<&RawValue> = serde_json::from_str(text)?;
            for value in values {
                inspect(value, depth + 1)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn json_strict(raw: &[u8]) -> Result<&RawValue, serde_json::Error> {
    let value: &RawValue = serde_json::from_slice(raw)?;
    inspect(value, 0)?;
    Ok(value)
}

fn word_count(text: &str) -> usize {
    text.split(|c: char| c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}'))
        .filter(|part| !part.is_empty())
        .count()
}

fn canonical<T: Serialize>(value: &T) -> Result<String, &'static str> {
    let text = serde_json::to_string(value).map_err(|_| "answer cannot be serialized")?;
    let raw = ssx_json::canonical_json_text(&text, ssx_json::JsonProfile::Utf8Compact)
        .map_err(|_| "answer canonical JSON invalid")?;
    String::from_utf8(raw).map_err(|_| "answer bytes are not UTF-8")
}

fn restore(
    raw: &RawValue,
    assignment: &Assignment,
) -> Result<(String, String, usize), &'static str> {
    let mut answer: Answer = serde_json::from_str(raw.get()).map_err(|_| "answer shape invalid")?;
    if !answer
        .facets
        .iter()
        .map(|facet| &facet.facet_id)
        .eq(&assignment.critical_check_ids)
    {
        return Err("answer facet coverage mismatch");
    }
    let structural_sha256 = digest(canonical(&answer)?.as_bytes());
    if digest(assignment.catalog_json.as_bytes()) != assignment.catalog_sha256 {
        return Err("answer catalog pin mismatch");
    }
    let catalog =
        json_strict(assignment.catalog_json.as_bytes()).map_err(|_| "answer catalog invalid")?;
    let catalog: BTreeMap<String, &RawValue> =
        serde_json::from_str(catalog.get()).map_err(|_| "answer catalog shape invalid")?;
    let mut words = 0;
    for facet in &mut answer.facets {
        let count = word_count(&facet.conclusion);
        if count == 0 {
            return Err("answer conclusion blank");
        }
        words += count;
        for claim in &mut facet.claims {
            let count = word_count(&claim.text);
            if count == 0 {
                return Err("answer claim blank");
            }
            words += count;
            let mut seen = BTreeSet::new();
            for code in &claim.evidence_ids {
                if !seen.insert(code) {
                    return Err("answer citation duplicated");
                }
            }
            for code in &mut claim.evidence_ids {
                if !assignment.delivered_evidence_ids.contains(code) {
                    return Err("answer citation undelivered");
                }
                let value = catalog.get(code).ok_or("answer catalog citation missing")?;
                let entry: Passage = serde_json::from_str(value.get())
                    .map_err(|_| "answer catalog passage invalid")?;
                if !assignment.delivered_source_ids.contains(&entry.source_id) {
                    return Err("answer catalog source mismatch");
                }
                let preimage = format!(
                    "{}\0{}\0{}\0{}",
                    entry.source_id, entry.context_sha256, entry.start, entry.end
                );
                if digest(preimage.as_bytes()) != entry.original_evidence_id {
                    return Err("answer catalog identity mismatch");
                }
                *code = entry.original_evidence_id.clone();
            }
        }
    }
    if words > 800 {
        return Err("answer word cap exceeded");
    }
    Ok((canonical(&answer)?, structural_sha256, words))
}

fn usage(raw: Option<&&RawValue>) -> (&'static str, BTreeMap<&'static str, String>) {
    let Some(raw) = raw.filter(|value| value.get() != "null") else {
        return ("unavailable", BTreeMap::new());
    };
    let Ok(fields) = serde_json::from_str::<UniqueMap<&RawValue>>(raw.get()) else {
        return ("invalid", BTreeMap::new());
    };
    let mut counts = BTreeMap::new();
    for name in ["prompt_tokens", "completion_tokens", "total_tokens"] {
        if let Some(value) = fields.0.get(name) {
            let text = value.get();
            let digits = if text == "-0" { "0" } else { text };
            if digits.len() > 4_300 || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
                return ("invalid", BTreeMap::new());
            }
            counts.insert(name, digits.to_owned());
        }
    }
    (
        if counts.is_empty() {
            "unavailable"
        } else {
            "reported"
        },
        counts,
    )
}

fn content(envelope: &UniqueMap<&RawValue>) -> Option<String> {
    let choices: Vec<UniqueMap<&RawValue>> =
        serde_json::from_str(envelope.0.get("choices")?.get()).ok()?;
    let [choice] = choices.as_slice() else {
        return None;
    };
    let message: UniqueMap<&RawValue> =
        serde_json::from_str(choice.0.get("message")?.get()).ok()?;
    serde_json::from_str(message.0.get("content")?.get()).ok()
}

fn observe(body: &[u8], assignment: Option<&Assignment>) -> Value {
    let mut result = json!({
        "status": "invalid-answer-output",
        "usage_status": "unavailable",
        "provider_usage": {},
        "answer_json": null,
        "structural_receipt_sha256": null,
        "words": null,
    });
    let Ok(raw) = json_strict(body) else {
        return result;
    };
    let Ok(envelope) = serde_json::from_str::<UniqueMap<&RawValue>>(raw.get()) else {
        return result;
    };
    let (usage_status, counts) = usage(envelope.0.get("usage"));
    result["usage_status"] = usage_status.into();
    result["provider_usage"] = json!(counts);
    let Some(content) = content(&envelope) else {
        return result;
    };
    let Ok(raw) = json_strict(content.as_bytes()) else {
        return result;
    };
    if let Some(assignment) = assignment {
        if let Ok((answer, structural_pin, words)) = restore(raw, assignment) {
            result["status"] = "answer-structurally-valid".into();
            result["answer_json"] = answer.into();
            result["structural_receipt_sha256"] = structural_pin.into();
            result["words"] = words.into();
        }
    } else if serde_json::from_str::<Value>(raw.get()).is_ok_and(|value| {
        value.as_object().is_some_and(|fields| fields.len() == 1)
            && (value["ready"] == true || value["ready"].as_f64() == Some(1.0))
    }) {
        result["status"] = "readiness-complete".into();
    }
    result
}

fn replay(raw: &[u8], input_pin: &str, archive: &Path) -> Result<Value, String> {
    if digest(raw) != input_pin {
        return Err("answer replay input digest mismatch".into());
    }
    let input: Input = serde_json::from_slice(raw).map_err(|_| "answer replay input invalid")?;
    if !valid_uuid(&input.stage_uuid)
        || input.operation_id.len() > 64
        || !identifier(&input.operation_id)
        || input.source_revision.len() != 40
        || !input
            .source_revision
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        || !is_digest(&input.archive_receipt_sha256)
        || !is_digest(&input.request_sha256)
        || matches!(input.operation_id.as_str(), "readiness-1" | "readiness-2")
            != input.assignment.is_none()
        || (input.assignment.is_some() && !input.operation_id.starts_with("answer-"))
    {
        return Err("answer replay operation binding invalid".into());
    }
    let request = json!({
        "stage_uuid":input.stage_uuid, "operation_id":input.operation_id,
        "source_revision":input.source_revision, "request_sha256":input.request_sha256,
    });
    let (receipt, body) = read_archive(archive, &input.archive_receipt_sha256, &request)?;
    Ok(json!({
        "schema": "slopsearx-coverage-answer-replay/1",
        "input_sha256": input_pin,
        "archive_receipt_sha256": input.archive_receipt_sha256,
        "response_sha256": receipt.response_body_sha256,
        "response_bytes": body.len(),
        "operation_id": receipt.operation_id,
        "stage_uuid": receipt.stage_uuid,
        "source_revision": receipt.source_revision,
        "request_sha256": receipt.request_body_sha256,
        "provider_requests": 0,
        "observations": observe(&body, input.assignment.as_ref()),
    }))
}

/// Replay only bytes read back through the pinned archive boundary.
#[cfg(all(unix, any(target_os = "linux", test)))]
pub(super) fn replay_registered(
    root: &Path,
    pin: &str,
    bindings: &super::answer_wire::Bindings,
    operation: &str,
    request_pin: &str,
    task: Option<&Value>,
    arm: Option<&Value>,
) -> Result<Value, String> {
    replay_registered_archive(root, pin, bindings, operation, request_pin, task, arm)
        .map(|(result, _)| result)
}

#[cfg(all(unix, any(target_os = "linux", test)))]
pub(super) fn replay_registered_archive(
    root: &Path,
    pin: &str,
    bindings: &super::answer_wire::Bindings,
    operation: &str,
    request_pin: &str,
    task: Option<&Value>,
    arm: Option<&Value>,
) -> Result<(Value, super::response_archive::Receipt), String> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let request = json!({"stage_uuid":bindings.stage_uuid,"operation_id":operation,
        "source_revision":bindings.source_revision,"request_sha256":request_pin});
    let (receipt, body) = read_archive(root, pin, &request)?;
    let assignment = match (task, arm) {
        (Some(task), Some(arm)) => {
            let catalog = STANDARD
                .decode(task["catalog_base64"].as_str().ok_or("catalog missing")?)
                .map_err(|_| "invalid catalog encoding")?;
            let ids = |value: &Value| -> Result<BTreeSet<String>, String> {
                value
                    .as_array()
                    .ok_or("invalid answer inventory")?
                    .iter()
                    .map(|v| {
                        v.as_str()
                            .map(str::to_owned)
                            .ok_or_else(|| "invalid answer identity".into())
                    })
                    .collect()
            };
            Some(Assignment {
                critical_check_ids: task["critical_checks"]
                    .as_array()
                    .ok_or("checks missing")?
                    .iter()
                    .map(|v| {
                        v["id"]
                            .as_str()
                            .map(str::to_owned)
                            .ok_or("check identity missing".into())
                    })
                    .collect::<Result<Vec<_>, String>>()?,
                delivered_source_ids: ids(&arm["delivered_source_ids"])?,
                delivered_evidence_ids: ids(&arm["delivered_evidence_ids"])?,
                catalog_json: String::from_utf8(catalog).map_err(|_| "catalog UTF-8 invalid")?,
                catalog_sha256: task["catalog_sha256"]
                    .as_str()
                    .ok_or("catalog pin missing")?
                    .to_owned(),
            })
        }
        (None, None) => None,
        _ => return Err("answer assignment mismatch".into()),
    };
    Ok((observe(&body, assignment.as_ref()), receipt))
}

pub(super) fn cli(input: &Path, pin: &str, archive: &Path) -> Result<(), String> {
    let raw = read_bounded(input, MAX_INPUT)?;
    let result = replay(&raw, pin, archive)?;
    let mut stdout = std::io::stdout().lock();
    serde_json::to_writer(&mut stdout, &result).map_err(|error| error.to_string())?;
    stdout.write_all(b"\n").map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn envelope(value: &Value) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "choices": [{"message": {"content":value.to_string()}}],
            "usage": {"prompt_tokens":12},
        }))
        .unwrap()
    }

    #[test]
    fn answer_replay_restores_only_delivered_citations_and_counts_words() {
        let context_sha = "a".repeat(64);
        let restored_id = digest(format!("source-1\0{context_sha}\0{}\0{}", 0, 3).as_bytes());
        let catalog = json!({"D1E0001":{
            "source_id": "source-1",
            "context_sha256": context_sha,
            "start": 0,
            "end": 3,
            "original_evidence_id": restored_id,
        }})
        .to_string();
        let assignment = Assignment {
            critical_check_ids: vec!["A".into()],
            delivered_source_ids: BTreeSet::from(["source-1".into()]),
            delivered_evidence_ids: BTreeSet::from(["D1E0001".into()]),
            catalog_sha256: digest(catalog.as_bytes()),
            catalog_json: catalog,
        };
        let answer = json!({"facets":[{"facet_id":"A","conclusion":"one\u{1c}two","claims":[
            {"text":"three four","evidence_ids":["D1E0001"]}
        ]}]});
        let result = observe(&envelope(&answer), Some(&assignment));
        assert_eq!(result["status"], "answer-structurally-valid");
        assert_eq!(result["words"], 4);
        assert_eq!(result["provider_usage"]["prompt_tokens"], "12");
        assert_eq!(
            result["structural_receipt_sha256"],
            digest(answer.to_string().as_bytes())
        );
        let restored: Value =
            serde_json::from_str(result["answer_json"].as_str().unwrap()).unwrap();
        assert_eq!(restored["facets"][0]["conclusion"], "one\u{1c}two");
        assert_eq!(
            restored["facets"][0]["claims"][0]["evidence_ids"],
            json!([restored_id])
        );

        let mut invalid = answer.clone();
        invalid["facets"][0]["claims"][0]["evidence_ids"] = json!(["D2E0001"]);
        assert_eq!(
            observe(&envelope(&invalid), Some(&assignment))["status"],
            "invalid-answer-output"
        );
        invalid = answer;
        invalid["facets"][0]["conclusion"] = "word ".repeat(800).into();
        assert_eq!(
            observe(&envelope(&invalid), Some(&assignment))["status"],
            "invalid-answer-output"
        );
    }

    #[test]
    fn answer_replay_classifies_readiness_and_nested_duplicate_keys() {
        let success = observe(&envelope(&json!({"ready":true})), None);
        assert_eq!(success["status"], "readiness-complete");
        assert_eq!(success["usage_status"], "reported");
        let invalid = observe(br#"{"choices":[{"message":{"content":"{\"ready\":true}","x":1,"x":2}}],"usage":{"prompt_tokens":12}}"#, None);
        assert_eq!(invalid["status"], "invalid-answer-output");
        assert_eq!(invalid["usage_status"], "unavailable");
        let missing = observe(
            br#"{"choices":[],"usage":{"prompt_tokens":123456789012345678901234567890}}"#,
            None,
        );
        assert_eq!(missing["status"], "invalid-answer-output");
        assert_eq!(
            missing["provider_usage"]["prompt_tokens"],
            "123456789012345678901234567890"
        );
    }
}
