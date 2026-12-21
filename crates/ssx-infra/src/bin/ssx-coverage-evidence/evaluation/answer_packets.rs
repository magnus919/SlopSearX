//! Build one-arm blinded answer packets from sealed references and retained answers.

use super::{Result, assessment_schema, canonical, canonical_document, decode, digest, host};
use crate::{custody, linux::Pin};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

const SCHEMA: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../docs/experiments/evidence/EXP-077/answer-assessment.schema.json"
));
const PROMPT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../docs/experiments/evidence/EXP-077/answer-assessor-prompt.txt"
));

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum OutputMode {
    #[default]
    ProviderCompact,
    RetainedRestored,
}

impl OutputMode {
    fn citation(
        self,
        citation: &str,
        catalog: &Value,
        delivered_codes: &BTreeSet<String>,
    ) -> Result<String> {
        match self {
            Self::ProviderCompact if delivered_codes.contains(citation) => {
                Ok(text(&catalog[citation]["original_evidence_id"])?.to_owned())
            }
            Self::RetainedRestored
                if delivered_codes
                    .iter()
                    .any(|code| catalog[code]["original_evidence_id"] == citation) =>
            {
                Ok(citation.to_owned())
            }
            _ => Err("answer cites evidence outside the delivered inventory".into()),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    task_id: String,
    arm: String,
    input: Pin,
    output: Pin,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AnswerPins {
    schema: String,
    reference_manifest: Pin,
    private_binding: Pin,
    prepared_index: Pin,
    closure_index: Pin,
    closure_receipt: Pin,
    closed_source_outputs: Pin,
    pipeline: Pin,
    #[serde(default)]
    output_mode: OutputMode,
    answers: Vec<Answer>,
}

fn text(value: &Value) -> Result<&str> {
    value
        .as_str()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| "answer packet text missing".into())
}

fn list(value: &Value) -> Result<&[Value]> {
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| "answer packet inventory missing".into())
}

fn digest_line(value: &Value) -> Result<String> {
    let mut raw = canonical(value)?;
    raw.push(b'\n');
    Ok(digest(&raw))
}

fn exact_fields(value: &Value, fields: &[&str]) -> bool {
    value.as_object().is_some_and(|value| {
        value.len() == fields.len() && fields.iter().all(|field| value.contains_key(*field))
    })
}

fn answerer_schema(checks: &[Value]) -> Value {
    json!({"type":"object","additionalProperties":false,"required":["facets"],
    "properties":{"facets":{"type":"array","items":{"type":"object","additionalProperties":false,
        "required":["facet_id","conclusion","claims"],"properties":{
            "facet_id":{"enum":checks.iter().map(|check| &check["id"]).collect::<Vec<_>>()},
            "conclusion":{"type":"string"},"claims":{"type":"array","items":{"type":"object",
                "additionalProperties":false,"required":["text","evidence_ids"],"properties":{
                    "text":{"type":"string"},"evidence_ids":{"type":"array","items":{"type":"string"},"uniqueItems":true}
                }
            }}
        }
    }}}})
}

fn grader_schema(
    task: &str,
    packet_id: &str,
    assessor: &str,
    blind_arm: &str,
    checks: &[Value],
    inventory: &[Value],
) -> Result<Value> {
    let mut schema = decode(SCHEMA)?;
    schema["properties"]["packet_id"] = json!({"const":packet_id});
    schema["properties"]["assessor_id"] = json!({"const":assessor});
    let tasks = &mut schema["properties"]["tasks"];
    tasks["minItems"] = json!(1);
    tasks["maxItems"] = json!(1);
    let definitions = &mut schema["$defs"];
    definitions["answerTask"]["properties"]["task_id"] = json!({"const":task});
    let arms = &mut definitions["answerTask"]["properties"]["arms"];
    arms["minItems"] = json!(1);
    arms["maxItems"] = json!(1);
    definitions["answerArm"]["properties"]["arm_id"] = json!({"const":blind_arm});
    let assessments = &mut definitions["answerArm"]["properties"]["facet_assessments"];
    assessments["minItems"] = json!(checks.len());
    assessments["maxItems"] = json!(checks.len());
    definitions["answerFacet"]["properties"]["facet_id"] =
        json!({"enum":checks.iter().map(|check| &check["id"]).collect::<Vec<_>>()});
    definitions["answerEvidenceDisposition"]["properties"]["source_id"] =
        json!({"enum":inventory.iter().map(|row| &row["source_id"]).collect::<Vec<_>>()});
    let evidence = &mut definitions["answerFacet"]["properties"]["evidence_dispositions"];
    evidence["minItems"] = json!(inventory.len());
    evidence["maxItems"] = json!(inventory.len());
    Ok(schema)
}

struct Task<'a> {
    material: &'a Value,
    setup: &'a Value,
    catalog: &'a Value,
    labels: &'a Value,
    references: &'a Value,
}

struct Delivery {
    opening: Vec<Value>,
    contexts: Vec<Value>,
    codes: BTreeSet<String>,
}

pub(super) fn project_answer(
    facets: &[Value],
    citation: impl Fn(&str) -> Result<String>,
) -> Result<(Value, usize)> {
    let mut total = 0;
    let mut frozen = Vec::new();
    for facet in facets {
        let id = text(&facet["facet_id"])?;
        let conclusion = text(&facet["conclusion"])?;
        total += conclusion.split_whitespace().count();
        let mut claims = Vec::new();
        for (index, claim) in list(&facet["claims"])?.iter().enumerate() {
            let claim_text = text(&claim["text"])?;
            total += claim_text.split_whitespace().count();
            let mut citations = Vec::new();
            for code in list(&claim["evidence_ids"])? {
                let code = text(code)?;
                citations.push(citation(code)?);
            }
            claims.push(json!({"claim_id":format!("{id}:C{:03}",index+1),"text":claim_text,"evidence_ids":citations}));
        }
        frozen.push(json!({"facet_id":id,"conclusion":conclusion,"claims":claims}));
    }
    if total > 800 {
        return Err("answer exceeds frozen word bound".into());
    }
    Ok((json!(frozen), total))
}

impl Task<'_> {
    fn delivery(&self, input: &Value) -> Result<Delivery> {
        let task = text(&self.setup["task_id"])?;
        let checks = list(&self.setup["critical_checks"])?;
        if !exact_fields(
            input,
            &[
                "task",
                "cards",
                "opening_outcomes",
                "delivered_sources",
                "output_schema",
            ],
        ) || input["task"]["task_id"] != task
            || input["task"]["query"] != self.material["query"]
            || input["task"]["purpose"] != self.material["purpose"]
            || input["task"]["critical_checks"] != self.setup["critical_checks"]
            || checks.len() != 4
            || input["output_schema"] != answerer_schema(checks)
        {
            return Err("retained answerer task or schema differs from frozen setup".into());
        }
        let map = self.material["source_id_by_card_id"]
            .as_object()
            .ok_or("retained card source map missing")?;
        let inventory = list(&self.setup["source_inventory"])?;
        let cards = list(&input["cards"])?;
        let openings = list(&input["opening_outcomes"])?;
        let delivered = list(&input["delivered_sources"])?;
        if cards.is_empty() || cards.len() != map.len().min(10) || openings.len() != cards.len() {
            return Err("retained answerer opening inventory invalid".into());
        }
        let catalog = self
            .catalog
            .as_object()
            .ok_or("retained evidence catalog missing")?;
        if self.setup["catalog_sha256"] != digest(&canonical(self.catalog)?) {
            return Err("retained evidence catalog digest differs from setup".into());
        }
        let (mut seen_cards, mut seen_sources) = (BTreeSet::new(), BTreeSet::new());
        let mut result = Delivery {
            opening: Vec::new(),
            contexts: Vec::new(),
            codes: BTreeSet::new(),
        };
        for (key, opening) in cards.iter().zip(openings) {
            let card = text(key)?;
            let source = text(
                map.get(card)
                    .ok_or("opened card is outside the frozen pool")?,
            )?;
            let context = inventory
                .iter()
                .find(|row| row["source_id"] == source)
                .ok_or("opened source not in frozen inventory")?;
            let state = if seen_sources.insert(source) {
                text(&context["state"])?
            } else {
                "duplicate"
            };
            let send = state == "success" && result.contexts.len() < 5;
            if !seen_cards.insert(card)
                || *opening != json!({"card_id":card,"state":state,"delivered":send})
            {
                return Err(
                    "retained opening state or source delivery differs from frozen evidence".into(),
                );
            }
            let card_ref = text(&self.setup["card_fingerprints"][card])?;
            result.opening.push(
                json!({"card_ref":card_ref,"state":state,"delivered":send,"source_id":source}),
            );
            if send {
                let mut joined = String::new();
                let mut passages = Vec::new();
                let mut codes = Vec::new();
                for (code, passage) in catalog.iter().filter(|(_, row)| row["source_id"] == source)
                {
                    let passage_text = passage["text"]
                        .as_str()
                        .ok_or("answerer evidence text missing")?;
                    if passage["passage_sha256"] != digest(passage_text.as_bytes())
                        || !result.codes.insert(code.clone())
                    {
                        return Err(
                            "answerer evidence digest drift or duplicate citation code".into()
                        );
                    }
                    joined.push_str(passage_text);
                    codes.push(code);
                    passages.push(json!({"evidence_id":code,"text":passage_text}));
                }
                if context["context_sha256"] != digest(joined.as_bytes())
                    || delivered.get(result.contexts.len())
                        != Some(&json!({"source_id":source,"passages":passages}))
                {
                    return Err(
                        "retained answerer evidence bytes are not the exact delivered source"
                            .into(),
                    );
                }
                result.contexts.push(json!({"source_id":source,"context":joined,
                    "context_sha256":context["context_sha256"],"evidence_ids":codes,"passages":passages}));
            }
        }
        if delivered.len() != result.contexts.len() {
            return Err("retained answer input contains additional delivered sources".into());
        }
        Ok(result)
    }

    fn answer(
        &self,
        raw: &[u8],
        delivery: &Delivery,
        mode: OutputMode,
    ) -> Result<(Value, usize, String)> {
        let value = decode(raw)?;
        let checks = list(&self.setup["critical_checks"])?;
        assessment_schema::verify(&value, &answerer_schema(checks))?;
        let facets = list(&value["facets"])?;
        if facets.len() != checks.len() {
            return Err("answer requires complete frozen critical checks".into());
        }
        if !facets
            .iter()
            .zip(checks)
            .all(|(facet, check)| facet["facet_id"] == check["id"])
        {
            return Err("answer critical check order differs from frozen setup".into());
        }
        let (frozen, total) = project_answer(facets, |code| {
            mode.citation(code, self.catalog, &delivery.codes)
        })?;
        let answer_digest = match mode {
            OutputMode::ProviderCompact => digest(&canonical(&value)?),
            OutputMode::RetainedRestored => digest(raw),
        };
        Ok((frozen, total, answer_digest))
    }

    fn source_assessment(&self, assessor: &str) -> Result<Value> {
        let task = text(&self.setup["task_id"])?;
        let mut assessments = Vec::new();
        for chunk in list(&self.references[assessor])? {
            if chunk["task_id"] != task || chunk["assessor_id"] != assessor {
                return Err("source assessment differs from the same-assessor closed view".into());
            }
            assessments.extend(list(&chunk["source_assessments"])?);
        }
        Ok(
            json!({"packet_kind":"source","assessor_id":assessor,"tasks":[{
                "task_id":task,"source_assessments":assessments
            }]}),
        )
    }
}

pub(super) fn prepare(pins: AnswerPins, output: &Path) -> Result<Value> {
    if pins.schema != "slopsearx-o08-answer-packet-input/1" || pins.answers.len() != 16 {
        return Err("native answer preparation requires sixteen retained answer operations".into());
    }
    let reference = canonical_document(&pins.reference_manifest.read(2_000_000)?)?;
    let binding = canonical_document(
        &pins
            .private_binding
            .read(super::checkpoint::PRIVATE_BINDING_CAP)?,
    )?;
    let checkpoint = canonical_document(&pins.prepared_index.read(2_000_000)?)?;
    let closure_index = canonical_document(&pins.closure_index.read(2_000_000)?)?;
    let closure = canonical_document(&pins.closure_receipt.read(2_000_000)?)?;
    let sources = canonical_document(
        &pins
            .closed_source_outputs
            .read(super::reference_closure::CLOSED_DATA_CAP)?,
    )?;
    let pipeline = canonical_document(&pins.pipeline.read(30_000_000)?)?;
    let stage = text(&reference["packet_stage_uuid"])?;
    let source_stage = text(&reference["source_stage_uuid"])?;
    let records = list(&pipeline["tasks"])?;
    let setup = list(&reference["tasks"])?;
    if !host::valid_uuid(stage)
        || !host::valid_uuid(source_stage)
        || stage == source_stage
        || reference["schema"] != "coverage-assessment-preparation-manifest/1"
        || binding["schema"] != "coverage-assessment-private-bindings/1"
        || binding["packet_stage_uuid"] != stage
        || binding["source_stage_uuid"] != source_stage
        || binding["manifest_sha256"] != pins.reference_manifest.sha256
        || binding["arm_label_map_sha256"] != digest(&canonical(&binding["blind_arm_labels"])?)
        || checkpoint["schema"] != "slopsearx-o08-native-prepared-checkpoint/1"
        || checkpoint["phase"] != "references"
        || checkpoint["stage_uuid"] != stage
        || checkpoint["manifest_sha256"] != pins.reference_manifest.sha256
        || checkpoint["private_binding_sha256"] != pins.private_binding.sha256
        || closure_index["schema"] != "slopsearx-o08-native-grader-results/1"
        || closure_index["phase"] != "references"
        || closure_index["stage_uuid"] != stage
        || closure_index["prepared_index_sha256"] != pins.prepared_index.sha256
        || closure_index["grade_closure_sha256"] != pins.closure_receipt.sha256
        || closure["schema"] != "coverage-grade-closure-receipt/1"
        || closure["stage_uuid"] != stage
        || closure["phase"] != "preassessment"
        || closure["status"] != "complete"
        || closure["semantic_grade"] != false
        || closure["quality_credit"] != false
        || closure["closed_source_outputs_sha256"] != pins.closed_source_outputs.sha256
        || pipeline["schema"] != "coverage-pipeline-inputs/1"
        || pipeline["stage_uuid"] != source_stage
        || reference["capture_manifest_sha256"] != digest_line(&pipeline["capture_manifest"])?
        || reference["card_inventory_sha256"] != digest_line(&pipeline["card_bindings"])?
        || reference["reference_sha256"]["answer-assessor-prompt.txt"] != digest(PROMPT.as_bytes())
        || reference["reference_sha256"]["answer-assessment.schema.json"] != digest(SCHEMA)
        || records.len() != 8
        || setup.len() != 8
    {
        return Err("answer preparation does not bind the exact frozen grade checkpoint".into());
    }
    let mut answers = BTreeMap::new();
    for row in &pins.answers {
        if answers
            .insert((row.task_id.as_str(), row.arm.as_str()), row)
            .is_some()
        {
            return Err("duplicate retained answer task and arm".into());
        }
    }
    let mut seen_tasks = BTreeSet::new();
    let mut rows = Vec::new();
    let mut payloads = Vec::new();
    for (material, setup) in records.iter().zip(setup) {
        let task_id = text(&setup["task_id"])?;
        if material["task_id"] != task_id || !seen_tasks.insert(task_id) {
            return Err("retained answer task order differs from frozen preparation".into());
        }
        let task = Task {
            material,
            setup,
            catalog: &binding["task_catalogs"][task_id],
            labels: &binding["blind_arm_labels"][task_id],
            references: &sources[task_id],
        };
        let assessor_views = [
            ("R1", task.source_assessment("R1")?),
            ("R2", task.source_assessment("R2")?),
        ];
        let mut seen_labels = BTreeSet::new();
        for arm in ["w0", "candidate"] {
            let row = answers
                .get(&(task_id, arm))
                .ok_or("retained answer arm missing")?;
            let blind = text(&task.labels[arm])?;
            if blind.len() != 32
                || !blind
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                || !seen_labels.insert(blind)
            {
                return Err("invalid blind answer arm label".into());
            }
            let raw = row.input.read(host::PACKET_CAP)?;
            let input = canonical_document(&raw)?;
            let delivery = task.delivery(&input)?;
            let (answer, words, answer_digest) = task.answer(
                &row.output.read(host::PACKET_CAP)?,
                &delivery,
                pins.output_mode,
            )?;
            let inventory = list(&setup["source_inventory"])?.iter().map(|source| json!({
                "source_id":source["source_id"],"state":source["state"],"context_sha256":source["context_sha256"]
            })).collect::<Vec<_>>();
            for (assessor, view) in &assessor_views {
                let packet_id = digest(
                    [stage, task_id, "answer", blind, assessor]
                        .join("\0")
                        .as_bytes(),
                );
                let schema = grader_schema(
                    task_id,
                    &packet_id,
                    assessor,
                    blind,
                    list(&setup["critical_checks"])?,
                    &inventory,
                )?;
                let payload = canonical(&json!({"schema":"coverage-answer-assessment-packet/1",
                    "packet_id":packet_id,"assessor_id":assessor,"packet_kind":"answer",
                    "task_id":task_id,"blind_arm_id":blind,"task":{"task_id":task_id,
                        "query":input["task"]["query"],"purpose":input["task"]["purpose"],
                        "critical_checks":setup["critical_checks"]},"opening_outcomes":delivery.opening,
                    "pool_source_inventory":inventory,"delivered_contexts":delivery.contexts,"answer":answer,
                    "same_assessor_source_assessment":view,"answer_input_sha256":row.input.sha256,
                    "answer_sha256":answer_digest,"answer_word_count":words,"output_schema":schema,"prompt":PROMPT}))?;
                if payload.len() > host::PACKET_CAP {
                    return Err("answer assessor packet exceeds admission bound".into());
                }
                rows.push(json!({"packet_id":packet_id,"task_id":task_id,"assessor_id":assessor,
                    "blind_arm_id":blind,"answer_input_sha256":row.input.sha256,"answer_sha256":answer_digest,
                    "sha256":digest(&payload),"byte_count":payload.len()}));
                payloads.push((packet_id, payload));
            }
        }
    }
    if rows.len() != 32 {
        return Err("answer preparation requires exactly thirty-two blinded packets".into());
    }
    let manifest = canonical(&json!({"schema":"coverage-answer-assessment-manifest/1",
        "packet_stage_uuid":stage,"source_stage_uuid":source_stage,"private_binding_sha256":pins.private_binding.sha256,
        "reference_closure_sha256":pins.closure_receipt.sha256,
        "answer_prompt_sha256":digest(PROMPT.as_bytes()),"packets":rows,"grader_packet_count":rows.len(),
        "grader_submission_ceiling":112,"combined_admission_ceiling":130,"model_calls_performed":0,
        "admission_created":false,"quality_credit":false}))?;
    custody::fresh_output(output)?;
    let packets = output.join("packets");
    custody::fresh_output(&packets)?;
    for (id, bytes) in payloads {
        custody::write_new(&packets, &format!("{id}.json"), &bytes)?;
    }
    custody::write_new(output, "answer-assessment-manifest.json", &manifest)?;
    Ok(
        json!({"schema":"slopsearx-o08-native-answer-preparation/1","stage_uuid":stage,
        "reference_closure_sha256":pins.closure_receipt.sha256,"manifest_sha256":digest(&manifest),
        "model_calls_performed":0}),
    )
}
