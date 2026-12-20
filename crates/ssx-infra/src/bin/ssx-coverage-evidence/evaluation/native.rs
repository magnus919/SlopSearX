//! Compare separately signed assessments to the measured profile-2 operation's retained bytes.
use super::{Result, canonical, canonical_document, digest};
use crate::{
    coverage_evidence_contract::valid_sha256,
    linux::{Pin, acquisition::signed},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

const GRADERS: [&str; 4] = ["A", "B", "R1", "R2"];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Submission {
    schema: String,
    assessor: String,
    phase: String,
    stage_uuid: String,
    packet_stage_uuid: String,
    source_revision: String,
    source_closure_sha256: String,
    capture_inventory_sha256: String,
    reference_closure_sha256: Option<String>,
    answer_terminal_sha256: Option<String>,
    outputs: Pin,
}

pub(super) struct GradeKeys(BTreeMap<String, Vec<u8>>);

impl GradeKeys {
    pub(super) fn read(pin: &Pin, issuer: &[u8]) -> Result<Self> {
        let value = canonical_document(&pin.read(4_096)?)?;
        let keys = object(&value["keys"], "grader key inventory")?;
        if value["schema"] != "slopsearx-o08-independent-grader-keys/1"
            || keys.len() != GRADERS.len()
        {
            return Err("independent grader key inventory invalid".into());
        }
        let mut seen = BTreeSet::new();
        let mut decoded = BTreeMap::new();
        for role in GRADERS {
            let key = STANDARD
                .decode(text(&value["keys"][role])?)
                .map_err(|_| "grader public key encoding invalid")?;
            if key.len() != 32 || key.as_slice() == issuer || !seen.insert(key.clone()) {
                return Err(
                    "evaluation and grading require distinct independently pinned keys".into(),
                );
            }
            decoded.insert(role.to_owned(), key);
        }
        Ok(Self(decoded))
    }
}

fn text(value: &Value) -> Result<&str> {
    value
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "native evaluation text identity invalid".into())
}

fn object<'a>(value: &'a Value, field: &str) -> Result<&'a Map<String, Value>> {
    value
        .as_object()
        .ok_or_else(|| format!("native evaluation {field} invalid"))
}

fn array<'a>(value: &'a Value, field: &str) -> Result<&'a [Value]> {
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| format!("native evaluation {field} invalid"))
}

fn identities<'a>(rows: &'a [Value], field: &str) -> Result<Vec<&'a str>> {
    rows.iter()
        .map(|row| text(if field.is_empty() { row } else { &row[field] }))
        .collect()
}

struct Closures<'a> {
    projection: &'a Value,
    reference: &'a Pin,
    answer: &'a Pin,
    keys: &'a GradeKeys,
}

fn closure(
    pins: &Closures<'_>,
    phase: &str,
    receipt: &Pin,
    roles: &[&str],
) -> Result<(Value, BTreeMap<String, Value>)> {
    let document = canonical_document(&receipt.read(256_000)?)?;
    let submissions = array(&document["submissions"], "grade submission inventory")?;
    if document["schema"] != "coverage-grade-closure-receipt/1"
        || document["stage_uuid"] != pins.projection["packet_stage_uuid"]
        || document["phase"] != phase
        || document["status"] != "complete"
        || document["semantic_grade"].as_bool() != Some(false)
        || document["quality_credit"].as_bool() != Some(false)
        || submissions.len() != roles.len()
    {
        return Err("native grade closure phase, stage or assessor inventory invalid".into());
    }
    let mut outputs = BTreeMap::new();
    for (entry, role) in submissions.iter().zip(roles) {
        if entry["assessor"] != *role || object(entry, "submission entry")?.len() != 2 {
            return Err("native grade closure assessor order or identity invalid".into());
        }
        let signature: Pin = serde_json::from_value(entry["signed_submission"].clone())
            .map_err(|_| "native grade submission pin invalid")?;
        let submission: Submission = signed(&signature, &pins.keys.0[*role])?;
        let answer_phase = phase == "answer";
        if submission.schema != "slopsearx-o08-retained-grade-submission/1"
            || submission.assessor != *role
            || submission.phase != phase
            || submission.stage_uuid != pins.projection["stage_uuid"]
            || submission.packet_stage_uuid != pins.projection["packet_stage_uuid"]
            || submission.source_revision != pins.projection["source_revision"]
            || submission.source_closure_sha256 != pins.projection["source_closure_sha256"]
            || submission.capture_inventory_sha256 != pins.projection["capture_inventory_sha256"]
            || submission.reference_closure_sha256.as_deref()
                != answer_phase.then_some(pins.reference.sha256.as_str())
            || submission.answer_terminal_sha256.as_deref()
                != if answer_phase {
                    pins.projection["answer_terminal_sha256"].as_str()
                } else {
                    None
                }
        {
            return Err("signed grade submission does not bind the retained native stage".into());
        }
        let mut output = canonical_document(&submission.outputs.read(2_000_000)?)?;
        if output["schema"] != "slopsearx-o08-retained-grade-outputs/1"
            || output["assessor"] != *role
            || output["phase"] != phase
            || object(&output, "grade output envelope")?.len() != 4
            || !output["rows"].is_array()
        {
            return Err("returned grade output does not identify its assessor and phase".into());
        }
        outputs.insert((*role).to_owned(), output["rows"].take());
    }
    Ok((document, outputs))
}

fn checked_reference(tasks: &[Value], closed: &BTreeMap<String, Value>) -> Result<(Value, Value)> {
    let mut cards = Map::new();
    let mut sources = Map::new();
    let mut by_role = BTreeMap::new();
    for role in GRADERS {
        let rows = array(&closed[role], "reference assessment task inventory")?;
        if rows.len() != tasks.len() {
            return Err("reference assessment task inventory incomplete".into());
        }
        by_role.insert(role, rows);
    }
    for (index, task) in tasks.iter().enumerate() {
        let task_id = text(&task["task_id"])?;
        let registered_facets = identities(array(&task["facets"], "registered facets")?, "id")?;
        let scope = &task["snapshot_sha256"];
        let expected_cards = identities(array(&task["card_ids"], "native references")?, "")?;
        for role in ["A", "B"] {
            let row = &by_role[role][index];
            let grades = array(&row["grades"], "card grades")?;
            if row["task_id"] != task_id
                || row["snapshot_sha256"] != *scope
                || identities(grades, "card_id")? != expected_cards
            {
                return Err("reference assessment differs from ordered native pool".into());
            }
            for grade in grades {
                let facets = identities(array(&grade["facets"], "card grade facets")?, "")?;
                if grade["lead"].as_u64().is_none_or(|lead| lead > 3)
                    || facets
                        .iter()
                        .any(|facet| !registered_facets.contains(facet))
                    || facets.iter().collect::<BTreeSet<_>>().len() != facets.len()
                {
                    return Err("reference grade has invalid relevance or facet evidence".into());
                }
            }
            cards.entry(task_id).or_insert_with(|| json!({}))[role] = json!(grades);
        }
        let source_by_card = object(&task["source_id_by_card_id"], "native source mapping")?;
        let expected_sources = expected_cards
            .iter()
            .map(|id| {
                let value = source_by_card
                    .get(*id)
                    .ok_or("native source mapping incomplete")?;
                text(value)
            })
            .collect::<Result<Vec<_>>>()?;
        let catalog = object(&task["catalog"], "regenerated catalog")?;
        for role in ["R1", "R2"] {
            let row = &by_role[role][index];
            let grades = array(&row["grades"], "source grades")?;
            if row["task_id"] != task_id
                || row["snapshot_sha256"] != *scope
                || identities(grades, "source_id")? != expected_sources
            {
                return Err("source assessment differs from ordered native source scope".into());
            }
            for (grade, id) in grades.iter().zip(&expected_sources) {
                let evidence = catalog
                    .values()
                    .filter(|entry| entry["source_id"] == *id)
                    .map(|entry| text(&entry["original_evidence_id"]))
                    .collect::<Result<Vec<_>>>()?;
                if identities(array(&grade["evidence_ids"], "source grade evidence")?, "")?
                    != evidence
                    || grade["status"]
                        != if evidence.is_empty() {
                            "unavailable"
                        } else {
                            "assessed"
                        }
                {
                    return Err("source assessment does not bind complete captured evidence".into());
                }
            }
            sources.entry(task_id).or_insert_with(|| json!({}))[role] = json!(grades);
        }
    }
    Ok((
        json!({"cards":cards,"sources":sources}),
        Value::Object(sources),
    ))
}

fn validate_answer(
    output: &Value,
    native: &Value,
    task: &Value,
    source_grades: &Value,
) -> Result<()> {
    let grade_task = array(&output["tasks"], "answer grade task")?;
    let [grade_task] = grade_task else {
        return Err("answer grade must have one task".into());
    };
    let [arm] = array(&grade_task["arms"], "answer grade arm")? else {
        return Err("answer grade must have one arm".into());
    };
    let facets = array(&arm["facet_assessments"], "answer grade facets")?;
    let registered = identities(
        array(&task["critical_checks"], "registered answer checks")?,
        "id",
    )?;
    let expected_source_grade = digest(&canonical(source_grades)?);
    if grade_task["task_id"] != native["task_id"]
        || arm["arm_id"] != native["operation_id"]
        || output["source_grades_sha256"] != expected_source_grade
        || identities(facets, "facet_id")? != registered
    {
        return Err(
            "answer grade task, arm, source assessment or facet order differs from native material"
                .into(),
        );
    }
    let catalog = object(&task["catalog"], "regenerated answer catalog")?;
    let codes = identities(
        array(&native["delivered_evidence_ids"], "delivered evidence")?,
        "",
    )?;
    let evidence = codes
        .iter()
        .map(|code| {
            let entry = catalog
                .get(*code)
                .ok_or("native delivered evidence is not in the catalog")?;
            Ok((
                text(&entry["original_evidence_id"])?,
                text(&entry["source_id"])?,
            ))
        })
        .collect::<Result<BTreeMap<_, _>>>()?;
    let allowed_sources = identities(
        array(&native["delivered_source_ids"], "delivered sources")?,
        "",
    )?;
    for facet in facets {
        let dispositions = array(
            &facet["evidence_dispositions"],
            "answer evidence dispositions",
        )?;
        if identities(dispositions, "source_id")? != allowed_sources {
            return Err("answer grade lacks the exact delivered source inventory".into());
        }
        for disposition in dispositions {
            let source = text(&disposition["source_id"])?;
            let ids = identities(
                array(&disposition["evidence_ids"], "answer disposition evidence")?,
                "",
            )?;
            if ids.iter().collect::<BTreeSet<_>>().len() != ids.len()
                || ids.iter().any(|id| evidence.get(id) != Some(&source))
            {
                return Err("answer grade cites a source outside its native arm".into());
            }
        }
        for claim in array(&facet["claims"], "answer claims")? {
            if identities(array(&claim["evidence_ids"], "answer claim evidence")?, "")?
                .iter()
                .any(|id| !evidence.contains_key(id))
            {
                return Err("answer grade cites evidence outside its native arm".into());
            }
        }
    }
    Ok(())
}

fn checked_answers(
    projection: &Value,
    tasks: &[Value],
    closed: &BTreeMap<String, Value>,
    sources: &Value,
    reference_pin: &str,
) -> Result<Value> {
    let mut answers = Map::new();
    let native = array(&projection["answers"], "retained answer operations")?;
    if native.len() != tasks.len() * 2 {
        return Err("retained answer inventory incomplete".into());
    }
    for role in ["R1", "R2"] {
        let submitted = array(&closed[role], "answer assessment inventory")?;
        if submitted.len() != native.len() {
            return Err("answer assessment inventory incomplete".into());
        }
        for (index, (submission, native)) in submitted.iter().zip(native).enumerate() {
            let task_id = text(&native["task_id"])?;
            let arm = text(&native["arm"])?;
            for key in [
                "task_id",
                "arm",
                "operation_id",
                "answer_sha256",
                "response_sha256",
                "archive_receipt_sha256",
                "wire_request_sha256",
                "input_sha256",
                "catalog_sha256",
            ] {
                if submission.get(key) != native.get(key) || native.get(key).is_none() {
                    return Err(
                        "answer assessment does not bind the exact retained operation".into(),
                    );
                }
            }
            let output = &submission["grade"];
            validate_answer(output, native, &tasks[index / 2], &sources[task_id][role])?;
            answers.entry(task_id).or_insert_with(|| json!({}))[arm][role] = output.clone();
        }
    }
    Ok(json!({"answers":answers,"preassessment_receipt_sha256":reference_pin}))
}

pub(super) fn verify(
    projection: &Value,
    input: &Value,
    reference: &Pin,
    answer: &Pin,
    keys: &GradeKeys,
) -> Result<()> {
    let pins = Closures {
        projection,
        reference,
        answer,
        keys,
    };
    let tasks = array(&projection["tasks"], "retained research tasks")?;
    let (reference_receipt, closed_reference) =
        closure(&pins, "preassessment", pins.reference, &GRADERS)?;
    let (reference_output, sources) = checked_reference(tasks, &closed_reference)?;
    let (answer_receipt, closed_answer) = closure(&pins, "answer", pins.answer, &["R1", "R2"])?;
    let answer_output = checked_answers(
        projection,
        tasks,
        &closed_answer,
        &sources,
        &reference.sha256,
    )?;
    if reference_receipt["closed_outputs_sha256"] != digest(&canonical(&reference_output)?)
        || reference_receipt["closed_source_outputs_sha256"] != digest(&canonical(&sources)?)
        || answer_receipt["closed_outputs_sha256"] != digest(&canonical(&answer_output)?)
        || answer_receipt["closed_source_outputs_sha256"]
            != reference_receipt["closed_source_outputs_sha256"]
        || input["reference_outputs"] != reference_output
        || input["answer_outputs"] != answer_output
    {
        return Err(
            "native grade closure does not bind the exact verified assessor outputs".into(),
        );
    }
    let proposed = array(&input["tasks"], "proposed tasks")?;
    let mut catalogs = Map::new();
    if proposed.len() != tasks.len() {
        return Err("proposed scoring task inventory differs from replay".into());
    }
    for (actual, proposed) in tasks.iter().zip(proposed) {
        let task_id = text(&actual["task_id"])?;
        let facets = identities(array(&actual["facets"], "retained facets")?, "id")?;
        if proposed["task_id"] != task_id
            || proposed["card_ids"] != actual["card_ids"]
            || proposed["facet_ids"] != json!(facets)
        {
            return Err("proposed scoring task, cards or facets differ from replay".into());
        }
        catalogs.insert(task_id.to_owned(), actual["catalog"].clone());
    }
    let selector = &projection["selector"];
    let usage = array(&selector["usage_rows"], "retained selector usage")?
        .iter()
        .map(|row| {
            json!({"operation_id":row["operation_id"],"input_tokens":row["input_tokens"],
            "output_tokens":row["output_tokens"],"status":"reported"})
        })
        .collect::<Vec<_>>();
    let observations = object(&projection["navigation"], "navigation evidence")?;
    let ranks: Map<String, Value> = observations
        .iter()
        .map(|(id, row)| (id.clone(), row["w0_rank_one"].clone()))
        .collect();
    let navigation: Map<String, Value> = observations.iter().map(|(id, row)| {
        (id.clone(), json!({"acquired_urls":row["acquired_urls"],"candidate_top1_url":row["candidate_top1_url"]}))
    }).collect();
    if input["task_catalogs"] != json!(catalogs)
        || input["selector"]
            != json!({"stage_uuid":projection["stage_uuid"],
            "reference_grade_receipt_sha256":reference.sha256,
            "terminal_inventory_sha256":projection["selector_terminal_sha256"],
            "research_orders":selector["research_orders"],"operation_rows":selector["operation_rows"],
            "navigation_rank_one":ranks,"usage_status":"known"})
        || input["stability_orders"] != selector["stability_orders"]
        || input["navigation_observations"] != json!(navigation)
        || input["resource_evidence"] != json!({"selector_usage":usage})
    {
        return Err("proposed evaluation differs from independently replayed selector, navigation or resource evidence".into());
    }
    Ok(())
}

pub(super) fn valid_pin(pin: &Pin) -> bool {
    valid_sha256(&pin.sha256)
}
