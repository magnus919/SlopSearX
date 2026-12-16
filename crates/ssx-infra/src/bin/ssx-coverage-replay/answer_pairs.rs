//! Prepare paired answer requests from sealed source contexts without provider calls.
use super::{read_bounded, transport::digest};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    path::Path,
};

pub(super) const MAX_INPUT_BYTES: usize = 32 * 1024 * 1024;
pub(super) const MAX_ANSWER_BYTES: usize = 384_000;
pub(super) const MAX_OUTPUT_TOKENS: usize = 8192;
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

fn prepare_pairs(raw: &[u8]) -> Result<Vec<Value>, String> {
    let value: Value =
        serde_json::from_slice(raw).map_err(|_| "invalid paired answer input JSON")?;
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
    tasks.into_iter().map(prepare_task).collect()
}

/// Rebuild the complete task artifact from separately pinned sealed-context inputs.
pub(super) fn prepare_material(raw: &[u8], stage: &str) -> Result<Vec<u8>, String> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    if !super::acquisition::valid_uuid(stage) {
        return Err("answer material stage UUID invalid".into());
    }
    let pairs = prepare_pairs(raw)?;
    if pairs.len() != MAX_TASKS {
        return Err("answer material requires eight tasks".into());
    }
    let mut tasks = Vec::with_capacity(pairs.len());
    for pair in pairs {
        let answers = pair["answers"]
            .as_array()
            .ok_or("answer pair arms missing")?;
        let mut rows = Vec::with_capacity(answers.len());
        for answer in answers {
            let body = bytes(&answer["body"])?;
            rows.push(json!({
                "arm":answer["arm"], "body_base64":STANDARD.encode(&body),
                "body_sha256":answer["body_sha256"],
                "delivered_source_ids":answer["delivered_source_ids"],
                "delivered_evidence_ids":answer["delivered_evidence_ids"]
            }));
        }
        let catalog = bytes(&pair["catalog"])?;
        let body: Value = serde_json::from_slice(
            &STANDARD
                .decode(
                    rows[0]["body_base64"]
                        .as_str()
                        .ok_or("answer body missing")?,
                )
                .map_err(|_| "answer body encoding invalid")?,
        )
        .map_err(|_| "answer body invalid")?;
        let task = &body["task"];
        tasks.push(json!({
            "task_id":task["task_id"], "kind":task["kind"], "query":task["query"],
            "purpose":task["purpose"], "critical_checks":task["critical_checks"],
            "answers":rows, "catalog_base64":STANDARD.encode(&catalog),
            "catalog_sha256":pair["catalog_sha256"]
        }));
    }
    super::intent_replay::canonical(&json!({
        "schema":"coverage-answer-task-material/1", "stage_uuid":stage, "tasks":tasks
    }))
}

pub(super) fn material_cli(input: &Path, pin: &str, stage: &str) -> Result<(), String> {
    let raw = read_bounded(input, MAX_INPUT_BYTES)?;
    if digest(&raw) != pin {
        return Err("paired answer input digest mismatch".into());
    }
    let material = prepare_material(&raw, stage)?;
    let mut stdout = std::io::stdout().lock();
    stdout
        .write_all(&material)
        .map_err(|error| error.to_string())?;
    stdout.write_all(b"\n").map_err(|error| error.to_string())
}

pub(super) fn cli(input: &Path, input_sha256: &str) -> Result<(), String> {
    let raw = read_bounded(input, MAX_INPUT_BYTES)?;
    if digest(&raw) != input_sha256 {
        return Err("paired answer input digest mismatch".into());
    }
    let pairs = prepare_pairs(&raw)?;
    let output = json!({
        "schema": "slopsearx-coverage-answer-pairs/1", "input_sha256": input_sha256,
        "provider_requests": 0, "pairs": pairs,
    });
    let mut stdout = std::io::stdout().lock();
    serde_json::to_writer(&mut stdout, &output).map_err(|error| error.to_string())?;
    stdout.write_all(b"\n").map_err(|error| error.to_string())
}

const ANSWER_PROMPT_SHA256: &str =
    "6b32ce442150ee69531ed5f440619b616ed08187d89dac7d756acadedbace425";
const ANSWER_PROMPT: &str =
    include_str!("../../../../../docs/experiments/evidence/EXP-100/answerer-prompt.txt");

pub(super) fn request_schedule_input(pairs: &Value) -> Result<Value, String> {
    if digest(ANSWER_PROMPT.as_bytes()) != ANSWER_PROMPT_SHA256
        || pairs["schema"] != "slopsearx-coverage-answer-pairs/1"
        || pairs["provider_requests"] != 0
    {
        return Err("answer request pair input binding invalid".into());
    }
    let pair_rows = pairs["pairs"]
        .as_array()
        .filter(|rows| rows.len() == MAX_TASKS)
        .ok_or("answer request pair inventory invalid")?;
    let mut seen_tasks = BTreeSet::new();
    let mut tasks = Vec::with_capacity(pair_rows.len());
    for pair in pair_rows {
        let task_id = pair["task_id"]
            .as_str()
            .ok_or("answer request pair task identity invalid")?;
        if !identifier(task_id) || !seen_tasks.insert(task_id) {
            return Err("answer request pair task identity invalid".into());
        }
        let answers = pair["answers"]
            .as_array()
            .filter(|answers| answers.len() == ARMS.len())
            .ok_or("answer request pair arms invalid")?;
        let mut task = None;
        let mut compiled_answers = Vec::with_capacity(ARMS.len());
        for (answer, expected_arm) in answers.iter().zip(ARMS) {
            if answer["arm"] != expected_arm {
                return Err("answer request pair arms invalid".into());
            }
            let body = &answer["body"];
            let body_task = body
                .get("task")
                .and_then(Value::as_object)
                .ok_or("answer request pair task input invalid")?;
            if body_task.get("task_id").and_then(Value::as_str) != Some(task_id)
                || task
                    .as_ref()
                    .is_some_and(|previous| previous != &body["task"])
            {
                return Err("answer request pair task binding invalid".into());
            }
            let body_json = serde_json::to_string(body)
                .map_err(|_| "answer request pair body serialization failed")?;
            if answer["body_sha256"].as_str() != Some(digest(body_json.as_bytes()).as_str()) {
                return Err("answer request pair body digest mismatch".into());
            }
            task.get_or_insert_with(|| body["task"].clone());
            compiled_answers.push(json!({
                "arm": expected_arm,
                "body_json": body_json,
                "body_sha256": answer["body_sha256"],
            }));
        }
        tasks.push(json!({
            "task": task.ok_or("answer request pair task missing")?,
            "answers": compiled_answers,
        }));
    }
    Ok(json!({"prompt": ANSWER_PROMPT, "tasks": tasks}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RequestSchedule {
    prompt: String,
    tasks: Vec<RequestTask>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RequestTask {
    task: Value,
    answers: [RequestAnswer; 2],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RequestAnswer {
    arm: String,
    body_json: String,
    body_sha256: String,
}

fn wire_body(system: &str, user: &str) -> Result<String, String> {
    serde_json::to_string(&json!({
        "model": "free",
        "messages": [{"role": "system", "content": system}, {"role": "user", "content": user}],
        "max_tokens": MAX_OUTPUT_TOKENS,
        "temperature": 0,
        "response_format": {"type": "json_object"},
    }))
    .map_err(|_| "answer request serialization failed".into())
}

fn wire_operation(operation_id: &str, request: String) -> Result<Value, String> {
    if !identifier(operation_id) || operation_id.len() > 64 || request.len() > MAX_ANSWER_BYTES {
        return Err("answer request operation ID or byte bound invalid".into());
    }
    Ok(json!({
        "operation_id": operation_id,
        "request_sha256": digest(request.as_bytes()),
        "request_json": request,
    }))
}

fn compile_request_operations(input: &RequestSchedule) -> Result<Vec<Value>, String> {
    if digest(input.prompt.as_bytes()) != ANSWER_PROMPT_SHA256 || input.tasks.len() != MAX_TASKS {
        return Err("answer request prompt pin or task count invalid".into());
    }
    let readiness = wire_body(
        r#"Return exactly the JSON object {"ready":true}."#,
        "This is a synthetic endpoint readiness check, not study evidence.",
    )?;
    let mut operations = vec![
        wire_operation("readiness-1", readiness.clone())?,
        wire_operation("readiness-2", readiness)?,
    ];
    let mut seen = BTreeSet::new();
    for entry in &input.tasks {
        let metadata = entry
            .task
            .as_object()
            .ok_or("answer request task invalid")?;
        let task_id = metadata
            .get("task_id")
            .and_then(Value::as_str)
            .ok_or("answer request task ID invalid")?;
        if metadata.len() != 5
            || !["kind", "query", "purpose", "critical_checks"]
                .into_iter()
                .all(|key| metadata.contains_key(key))
            || !identifier(task_id)
            || !seen.insert(task_id.to_owned())
        {
            return Err("answer request task metadata invalid".into());
        }
        for (expected_arm, answer) in ARMS.into_iter().zip(&entry.answers) {
            if answer.arm != expected_arm
                || answer.body_json.len() > MAX_ANSWER_BYTES
                || digest(answer.body_json.as_bytes()) != answer.body_sha256
            {
                return Err("answer request arm or input digest invalid".into());
            }
            let body: Value = serde_json::from_str(&answer.body_json)
                .map_err(|_| "answer request input JSON invalid")?;
            if bytes(&body)? != answer.body_json.as_bytes() {
                return Err("answer request input JSON is not canonical".into());
            }
            let mut body = body
                .as_object()
                .cloned()
                .ok_or("answer request input invalid")?;
            if body.len() != 5 || body.remove("task").as_ref() != Some(&entry.task) {
                return Err("answer request task binding invalid".into());
            }
            let mut user = metadata.clone();
            for (source, output) in [
                ("cards", "cards"),
                ("opening_outcomes", "outcomes"),
                ("delivered_sources", "sources"),
                ("output_schema", "schema"),
            ] {
                user.insert(
                    output.into(),
                    body.remove(source)
                        .ok_or("answer request input shape invalid")?,
                );
            }
            let user = serde_json::to_string(&user).map_err(|_| "answer user payload invalid")?;
            let request = wire_body(&input.prompt, &user)?;
            operations.push(wire_operation(
                &format!("answer-{task_id}-{expected_arm}"),
                request,
            )?);
        }
    }
    Ok(operations)
}

/// Recompile wire bodies from the independently pinned task material.
#[cfg(any(target_os = "linux", test))]
pub(super) fn compile_registered_material(raw: &[u8]) -> Result<Vec<Value>, String> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let material: Value = serde_json::from_slice(raw).map_err(|_| "invalid answer material")?;
    let tasks = material["tasks"].as_array().ok_or("missing answer tasks")?;
    let mut schedule = Vec::new();
    for task in tasks {
        let metadata = json!({
            "task_id":task["task_id"], "kind":task["kind"], "query":task["query"],
            "purpose":task["purpose"], "critical_checks":task["critical_checks"]
        });
        let answers = task["answers"].as_array().ok_or("missing answer arms")?;
        let mut arms = Vec::new();
        for answer in answers {
            let body = STANDARD
                .decode(answer["body_base64"].as_str().ok_or("missing body")?)
                .map_err(|_| "invalid answer body encoding")?;
            let body_json = String::from_utf8(body).map_err(|_| "invalid answer body UTF-8")?;
            arms.push(RequestAnswer {
                arm: answer["arm"].as_str().ok_or("missing arm")?.to_owned(),
                body_json,
                body_sha256: answer["body_sha256"]
                    .as_str()
                    .ok_or("missing body pin")?
                    .to_owned(),
            });
        }
        schedule.push(RequestTask {
            task: metadata,
            answers: arms.try_into().map_err(|_| "invalid answer arms")?,
        });
    }
    compile_request_operations(&RequestSchedule {
        prompt: ANSWER_PROMPT.to_owned(),
        tasks: schedule,
    })
}

pub(super) fn request_cli(input: &Path, input_sha256: &str) -> Result<(), String> {
    let raw = read_bounded(input, MAX_INPUT_BYTES)?;
    if digest(&raw) != input_sha256 {
        return Err("answer request input digest mismatch".into());
    }
    let input: RequestSchedule =
        serde_json::from_slice(&raw).map_err(|_| "answer request input JSON invalid")?;
    let operations = compile_request_operations(&input)?;
    let output = json!({
        "schema": "slopsearx-coverage-answer-request-schedule/1",
        "input_sha256": input_sha256,
        "provider_requests": 0,
        "operations": operations,
    });
    let mut stdout = std::io::stdout().lock();
    serde_json::to_writer(&mut stdout, &output).map_err(|error| error.to_string())?;
    stdout.write_all(b"\n").map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_answer_request_schedule_preserves_python_wire_bytes() {
        let prompt =
            include_str!("../../../../../docs/experiments/evidence/EXP-100/answerer-prompt.txt");
        let tasks = (1..=8).map(|index| {
            let task = json!({
                "task_id": format!("R{index}"), "kind": "research", "query": "naïve 🦀",
                "purpose": "evidence", "critical_checks": [{"check_id": "F01", "description": "What?"}],
            });
            let body = json!({
                "task": task, "cards": ["c0"], "opening_outcomes": [],
                "delivered_sources": [{"passage": "a\nβ"}], "output_schema": {"ready": false},
            });
            let body_json = body.to_string();
            let answers = ARMS.map(|arm| RequestAnswer {
                arm: arm.into(),
                body_sha256: digest(body_json.as_bytes()),
                body_json: body_json.clone(),
            });
            RequestTask { task, answers }
        }).collect();
        let mut schedule = RequestSchedule {
            prompt: prompt.into(),
            tasks,
        };
        let operations =
            compile_request_operations(&schedule).expect("compile valid registered requests");
        let mut expected = vec!["readiness-1".to_owned(), "readiness-2".to_owned()];
        expected.extend(
            (1..=8).flat_map(|index| ARMS.map(move |arm| format!("answer-R{index}-{arm}"))),
        );
        assert_eq!(
            operations
                .iter()
                .map(|row| row["operation_id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(
            operations[0]["request_sha256"],
            "5559b7fb68cae191abb0865e379441d939ee5b3436c184a88ada7c7620e506d3"
        );
        assert_eq!(operations[0]["request_json"], operations[1]["request_json"]);
        assert_eq!(
            operations[2]["request_sha256"],
            "d103b80e90611e8b79454f216df7502739ede241daa868655abb00aaa6a47a12"
        );
        assert_eq!(operations[2]["request_json"], operations[3]["request_json"]);
        schedule.tasks[7].answers.swap(0, 1);
        assert!(compile_request_operations(&schedule).is_err());
        schedule.tasks[7].answers.swap(0, 1);
        schedule.tasks[7].answers[1].body_json.push(' ');
        assert!(compile_request_operations(&schedule).is_err());
    }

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
