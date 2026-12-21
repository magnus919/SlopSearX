//! Produce frozen blinded reference packets from pinned pipeline and capture material.

use super::{Result, canonical, canonical_document, decode, digest, host};
use crate::{custody, linux::Pin};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
    path::Path,
};

macro_rules! material {
    ($name:literal) => {
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../docs/experiments/evidence/EXP-077/",
            $name
        ))
    };
}

const CARD_SCHEMA: &[u8] = material!("card-assessment.schema.json");
const SOURCE_SCHEMA: &[u8] = material!("source-chunk.schema.json");
const CARD_PROMPT: &[u8] = material!("card-assessor-prompt.txt");
const SOURCE_PROMPT: &[u8] = material!("source-assessor-prompt.txt");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ReferencePins {
    schema: String,
    packet_stage_uuid: String,
    pipeline: Pin,
    capture_inventory: Pin,
    research_cases: Pin,
    task_contexts: Pin,
}

fn id(value: &Value) -> Result<&str> {
    value
        .as_str()
        .filter(|value| {
            !value.is_empty()
                && value.len() <= 128
                && value.as_bytes()[0].is_ascii_alphanumeric()
                && value.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b':')
                })
        })
        .ok_or_else(|| "assessment identity invalid".into())
}

fn rows(value: &Value) -> Result<&[Value]> {
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| "assessment array missing".into())
}

fn by_task(value: &Value) -> Result<BTreeMap<&str, &Value>> {
    let rows = rows(value)?;
    let mut tasks = BTreeMap::new();
    for row in rows {
        if tasks.insert(id(&row["task_id"])?, row).is_some() {
            return Err("duplicate assessment task".into());
        }
    }
    Ok(tasks)
}

fn digest_id(parts: &[&str]) -> String {
    digest(parts.join("\0").as_bytes())
}

fn line_digest(value: &Value) -> Result<String> {
    let mut bytes = canonical(value)?;
    bytes.push(b'\n');
    Ok(digest(&bytes))
}

fn blind_label() -> Result<String> {
    let mut bytes = [0; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut device| device.read_exact(&mut bytes))
        .map_err(|_| "cannot generate blinded arm identity")?;
    Ok(custody::digest_hex(&bytes))
}

fn facets(case: &Value, task: &Value) -> Result<(Value, Vec<Value>)> {
    let raw = rows(&case["critical_facets"])?;
    if raw.len() != 2 {
        return Err("assessment must have exactly two ranking facets".into());
    }
    let mut facets = Vec::new();
    let mut checks = Vec::new();
    let mut seen = BTreeSet::new();
    for facet in raw {
        let facet_id = id(&facet["facet_id"])?;
        let definition = facet["definition"]
            .as_str()
            .filter(|value| !value.trim().is_empty())
            .ok_or("assessment facet definition missing")?;
        let descriptions = rows(&facet["critical_checks"])?;
        if !seen.insert(facet_id) || descriptions.len() != 2 {
            return Err("assessment critical check count or identity invalid".into());
        }
        facets.push(json!({"id":facet_id,"description":definition}));
        for (index, description) in descriptions.iter().enumerate() {
            let description = description
                .as_str()
                .filter(|value| !value.trim().is_empty())
                .ok_or("assessment critical check definition missing")?;
            checks.push(json!({"id":format!("{facet_id}-C{}",index+1),"description":description}));
        }
    }
    let facets = json!(facets);
    if task["facets"] != facets {
        return Err("assessment facets do not bind frozen ranking inputs".into());
    }
    Ok((facets, checks))
}

struct PacketBatch(Vec<(Value, Vec<u8>)>);

impl PacketBatch {
    fn add(&mut self, packet: Value) -> Result<()> {
        let bytes = canonical(&packet)?;
        if bytes.len() > host::PACKET_CAP || self.0.len() == 80 {
            return Err("assessment packet or batch exceeds its admission bound".into());
        }
        self.0.push((
            json!({"packet_id":packet["packet_id"],"task_id":packet["task_id"],
            "role":packet["role"],"assessor_id":packet["assessor_id"],"sha256":digest(&bytes),
            "byte_count":bytes.len()}),
            bytes,
        ));
        Ok(())
    }
}

fn catalog(contexts: &Map<String, Value>, task_index: usize) -> Result<Map<String, Value>> {
    let mut catalog = Map::new();
    let mut sources = contexts.iter().collect::<Vec<_>>();
    sources.sort_by_key(|(id, _)| *id);
    for (source_id, row) in sources {
        if row["state"] != "success" {
            continue;
        }
        let text = row["context"]
            .as_str()
            .ok_or("successful source context missing")?;
        let hash = digest(text.as_bytes());
        let chars = text.chars().collect::<Vec<_>>();
        if chars.len() > 8_000 || row["context_sha256"] != hash {
            return Err("assessment source context size or digest invalid".into());
        }
        for (index, chunk) in chars.chunks(600).enumerate() {
            let start = index * 600;
            let end = start + chunk.len();
            let code = format!("D{task_index}E{:04}", catalog.len() + 1);
            let original_id = digest_id(&[source_id, &hash, &start.to_string(), &end.to_string()]);
            let text = chunk.iter().collect::<String>();
            catalog.insert(
                code.clone(),
                json!({"code":code,"source_id":source_id,"context_sha256":hash,
                "start":start,"end":end,"original_evidence_id":original_id,
                "passage_sha256":digest(text.as_bytes()),"text":text}),
            );
        }
    }
    Ok(catalog)
}

struct Task<'a> {
    stage: &'a str,
    task: &'a str,
    material: &'a Value,
    facets: Value,
    checks: Vec<Value>,
    cards: BTreeMap<&'a str, Value>,
    fingerprints: BTreeMap<&'a str, String>,
    contexts: &'a Map<String, Value>,
    catalog: Map<String, Value>,
}

impl Task<'_> {
    fn packet(
        &self,
        packet_id: &str,
        assessor: &str,
        role: &str,
        input: Value,
        schema: Value,
        prompt: &[u8],
    ) -> Result<Value> {
        let prompt =
            std::str::from_utf8(prompt).map_err(|_| "locked assessment prompt not UTF-8")?;
        Ok(
            json!({"schema":"coverage-assessment-model-packet/1","packet_id":packet_id,
            "task_id":self.task,"assessor_id":assessor,"role":role,"prompt":prompt,
            "model_input":input,"output_schema":schema}),
        )
    }

    fn card_packet(&self, assessor: &str) -> Result<Value> {
        let mut cards = self.cards.iter().collect::<Vec<_>>();
        cards.sort_by_cached_key(|(key, _)| digest_id(&[self.stage, self.task, assessor, key]));
        let hashes = cards
            .iter()
            .map(|(key, _)| &self.fingerprints[*key])
            .collect::<Vec<_>>();
        let facets = rows(&self.facets)?
            .iter()
            .map(|row| &row["id"])
            .collect::<Vec<_>>();
        let mut schema = decode(CARD_SCHEMA)?;
        let records = &mut schema["properties"]["records"];
        records["minItems"] = json!(cards.len());
        records["maxItems"] = json!(cards.len());
        let fields = &mut records["items"]["properties"];
        fields["card_sha256"] = json!({"enum":hashes});
        fields["facets"]["items"] = json!({"enum":facets});
        fields["uncertain"]["items"] = json!({"enum":facets});
        fields["facet_anchors"]["propertyNames"] = json!({"enum":facets});
        let cards = cards.into_iter().map(|(_, card)| card).collect::<Vec<_>>();
        let input = json!({"task_id":self.task,"task":{"query":self.material["query"],
            "purpose":self.material["purpose"]},"cards":cards,"facets":self.facets,
            "model_call_required":true});
        self.packet(
            &digest_id(&[self.stage, self.task, "card", assessor]),
            assessor,
            "card",
            input,
            schema,
            CARD_PROMPT,
        )
    }

    fn source_packets(&self, assessor: &str, batch: &mut PacketBatch) -> Result<()> {
        let mut sources = self.contexts.iter().collect::<Vec<_>>();
        sources.sort_by_cached_key(|(key, _)| digest_id(&[self.stage, self.task, assessor, key]));
        for (index, chunk) in sources.chunks(20).enumerate() {
            let chunk_num = index + 1;
            let chunk_id = format!("{}:{}:{assessor}:{chunk_num:02}", self.stage, self.task);
            let mut inventory = Vec::new();
            let mut assessable = Vec::new();
            for (key, value) in chunk {
                let mut item = json!({"source_id":key,"state":value["state"]});
                if value["state"] == "success" {
                    let passages = self
                        .catalog
                        .iter()
                        .filter(|(_, row)| row["source_id"] == key.as_str())
                        .map(|(code, row)| json!({"evidence_id":code,"text":row["text"]}))
                        .collect::<Vec<_>>();
                    let codes = passages
                        .iter()
                        .map(|row| &row["evidence_id"])
                        .collect::<Vec<_>>();
                    item["context"] = value["context"].clone();
                    item["evidence_ids"] = json!(codes);
                    assessable.push(json!({"source_id":key,"context":value["context"],
                        "evidence_ids":codes,"passages":passages}));
                }
                inventory.push(item);
            }
            let mut schema = decode(SOURCE_SCHEMA)?;
            let fields = &mut schema["properties"];
            fields["task_id"] = json!({"const":self.task});
            fields["assessor_id"] = json!({"const":assessor});
            fields["chunk_id"] = json!({"const":chunk_id});
            let outputs = &mut fields["source_assessments"];
            outputs["minItems"] = json!(assessable.len());
            outputs["maxItems"] = json!(assessable.len());
            outputs["items"]["properties"]["source_id"] =
                json!({"enum":assessable.iter().map(|row| &row["source_id"]).collect::<Vec<_>>()});
            let facets = &mut outputs["items"]["properties"]["facets"];
            facets["minItems"] = json!(self.checks.len());
            facets["maxItems"] = json!(self.checks.len());
            facets["items"]["properties"]["facet_id"] =
                json!({"enum":self.checks.iter().map(|row| &row["id"]).collect::<Vec<_>>()});
            let packet_id = digest_id(&[
                self.stage,
                self.task,
                "source",
                assessor,
                &chunk_num.to_string(),
            ]);
            let input = json!({"task_id":self.task,"assessor_id":assessor,"chunk_id":chunk_id,
                "facets":self.checks,"source_inventory":inventory,"sources":assessable,
                "model_call_required":!assessable.is_empty()});
            batch.add(self.packet(
                &packet_id,
                assessor,
                "source",
                input,
                schema,
                SOURCE_PROMPT,
            )?)?;
        }
        Ok(())
    }
}

fn order_source_inventory(inventory: Vec<Value>, stage: &str, task: &str) -> Result<Vec<Value>> {
    // The answer grader receives this inventory too. Keep its order independent of retrieval rank.
    let mut keyed = inventory
        .into_iter()
        .map(|row| {
            let source = id(&row["source_id"])?;
            let key = digest_id(&[stage, task, "source-inventory", source]);
            Ok((key, row))
        })
        .collect::<Result<Vec<_>>>()?;
    keyed.sort_by(|(left_key, left), (right_key, right)| {
        left_key
            .cmp(right_key)
            .then_with(|| left["source_id"].as_str().cmp(&right["source_id"].as_str()))
    });
    Ok(keyed.into_iter().map(|(_, row)| row).collect())
}

fn source_inventory(
    contexts: &Map<String, Value>,
    task: &str,
    capture_rows: &[Value],
) -> Result<Vec<Value>> {
    let captured = capture_rows
        .iter()
        .filter(|row| row["task_id"] == task)
        .map(|row| Ok((id(&row["source_id"])?, row)))
        .collect::<Result<BTreeMap<_, _>>>()?;
    if captured.len() != contexts.len()
        || capture_rows
            .iter()
            .filter(|row| row["task_id"] == task)
            .count()
            != contexts.len()
    {
        return Err("assessment source capture inventory cardinality mismatch".into());
    }
    contexts.iter().map(|(source, context)| {
        let row = captured.get(source.as_str()).ok_or("assessment source not captured for this task")?;
        let status = row["status"].as_str().ok_or("assessment capture status missing")?;
        let mut owners = capture_rows.iter().filter(|row| row["source_id"] == *source && row["status"] == "captured");
        let owner = owners.next();
        if owners.next().is_some() {
            return Err("assessment source has duplicate successful captures".into());
        }
        if let Some(owner) = owner.filter(|_| matches!(status, "captured" | "duplicate_url_not_attempted")) {
            let chars = context["context"].as_str().ok_or("captured source context missing")?.chars().count();
            if context["state"] != "success" || context["context_sha256"] != owner["context_sha256"]
                || owner["context_characters"] != chars {
                return Err("captured source context state or provenance differs".into());
            }
            Ok(json!({"source_id":source,"state":"success","context_sha256":owner["context_sha256"],
                "context_characters":chars}))
        } else {
            if context["state"] != status || !context["context"].is_null() || !context["context_sha256"].is_null() {
                return Err("unavailable source acquired unexpected assessment material".into());
            }
            Ok(json!({"source_id":source,"state":status,"context_sha256":null,"context_characters":null}))
        }
    }).collect()
}

fn task_projection<'a>(
    record: &'a Value,
    case: &Value,
    contexts: &'a Map<String, Value>,
    bindings: &BTreeMap<(&str, &str), &Value>,
    stage: &'a str,
    task_index: usize,
) -> Result<Task<'a>> {
    let task = id(&record["task_id"])?;
    let (facets, checks) = facets(case, record)?;
    let card_rows = rows(&record["cards"])?;
    let order = rows(&record["native_order"])?;
    let source_map = record["source_id_by_card_id"]
        .as_object()
        .ok_or("card-to-source map missing")?;
    if card_rows.is_empty()
        || card_rows.len() > 80
        || order.len() != card_rows.len()
        || source_map.len() != card_rows.len()
        || contexts.len() > 80
    {
        return Err("assessment card or source collection size invalid".into());
    }
    let ranks = order
        .iter()
        .enumerate()
        .map(|(index, value)| Ok((id(value)?, index + 1)))
        .collect::<Result<BTreeMap<_, _>>>()?;
    if ranks.len() != card_rows.len() {
        return Err("assessment duplicate native card order".into());
    }
    let mut cards = BTreeMap::new();
    let mut fingerprints = BTreeMap::new();
    let mut sources = BTreeSet::new();
    for row in card_rows {
        let card = id(&row["card_id"])?;
        let source = id(&source_map[card])?;
        let rank = ranks
            .get(card)
            .ok_or("assessment card not in native order")?;
        let binding = bindings
            .get(&(task, card))
            .ok_or("assessment card binding missing")?;
        let projection = &row["ranking_projection"];
        if binding["native_rank"] != *rank
            || binding["source_id"] != source
            || binding["full_metadata_sha256"] != row["full_metadata_sha256"]
            || binding["ranking_projection_sha256"] != row["ranking_projection_sha256"]
            || row["full_metadata_sha256"] != line_digest(&row["full_metadata"])?
            || row["ranking_projection_sha256"] != line_digest(projection)?
            || !row["full_metadata"].is_object()
            || projection["id"] != card
            || projection.as_object().is_none_or(|value| value.len() != 4)
            || !["url", "title", "snippet"]
                .iter()
                .all(|property| projection[*property].is_string())
        {
            return Err("assessment card projection differs from frozen binding".into());
        }
        sources.insert(source);
        let fingerprint = digest(&canonical(&json!({"stage_uuid":stage,"task_id":task,
            "card_id":card,"card":projection}))?);
        let projected = json!({"card_sha256":fingerprint,"title":projection["title"],
            "url":projection["url"],"snippet":projection["snippet"]});
        if cards.insert(card, projected).is_some() {
            return Err("duplicate assessment card".into());
        }
        fingerprints.insert(card, fingerprint);
    }
    if !sources
        .iter()
        .copied()
        .eq(contexts.keys().map(String::as_str))
    {
        return Err("assessment task contexts do not cover exact sources".into());
    }
    Ok(Task {
        stage,
        task,
        material: record,
        facets,
        checks,
        cards,
        fingerprints,
        contexts,
        catalog: catalog(contexts, task_index)?,
    })
}

pub(super) fn prepare(pins: ReferencePins, output: &Path) -> Result<Value> {
    if pins.schema != "slopsearx-o08-reference-packet-input/1"
        || !host::valid_uuid(&pins.packet_stage_uuid)
    {
        return Err("native reference packet input schema or stage invalid".into());
    }
    let pipeline = canonical_document(&pins.pipeline.read(30_000_000)?)?;
    let inventory = canonical_document(&pins.capture_inventory.read(4_000_000)?)?;
    let cases = decode(&pins.research_cases.read(2_000_000)?)?;
    let contexts = canonical_document(&pins.task_contexts.read(24_000_000)?)?;
    let stage = &pins.packet_stage_uuid;
    let source_stage = pipeline["stage_uuid"]
        .as_str()
        .ok_or("assessment source stage missing")?;
    let tasks = rows(&pipeline["tasks"])?;
    let cases = by_task(&cases)?;
    let capture_rows = rows(&inventory["sources"])?;
    if pipeline["schema"] != "coverage-pipeline-inputs/1"
        || !host::valid_uuid(source_stage)
        || stage == source_stage
        || inventory["stage_uuid"] != source_stage
        || !matches!(
            inventory["status"].as_str(),
            Some("complete" | "complete-with-source-failures")
        )
        || pipeline["capture_manifest"]["stage_uuid"] != source_stage
        || pipeline["capture_manifest_sha256"] != line_digest(&pipeline["capture_manifest"])?
        || pipeline["card_bindings_sha256"] != line_digest(&pipeline["card_bindings"])?
        || tasks.len() != 8
        || cases.len() != 8
        || contexts.as_object().is_none_or(|map| map.len() != 8)
    {
        return Err("native reference packet material does not bind the frozen stage".into());
    }
    let mut bindings = BTreeMap::new();
    for row in rows(&pipeline["card_bindings"])? {
        if bindings
            .insert((id(&row["task_id"])?, id(&row["card_id"])?), row)
            .is_some()
        {
            return Err("duplicate frozen card binding".into());
        }
    }
    let mut expected_sources = BTreeSet::new();
    for row in rows(&pipeline["capture_manifest"]["sources"])? {
        if !expected_sources.insert((id(&row["task_id"])?, id(&row["source_id"])?)) {
            return Err("duplicate frozen source binding".into());
        }
    }
    let mut batch = PacketBatch(Vec::new());
    let (mut labels, mut card_maps, mut catalogs) = (Map::new(), Map::new(), Map::new());
    let mut task_rows = Vec::new();
    let (mut seen_tasks, mut seen_sources, mut seen_cards) =
        (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    for (index, material) in tasks.iter().enumerate() {
        let task_id = id(&material["task_id"])?;
        let case = cases.get(task_id).ok_or("frozen assessment case missing")?;
        let contexts = contexts[task_id]
            .as_object()
            .ok_or("frozen assessment contexts missing")?;
        if !seen_tasks.insert(task_id) {
            return Err("duplicate frozen assessment task".into());
        }
        let task = task_projection(material, case, contexts, &bindings, stage, index + 1)?;
        let inventory = order_source_inventory(
            source_inventory(contexts, task_id, capture_rows)?,
            stage,
            task_id,
        )?;
        seen_sources.extend(contexts.keys().map(|source| (task_id, source.as_str())));
        seen_cards.extend(task.cards.keys().map(|card| (task_id, *card)));
        for assessor in ["A", "B"] {
            batch.add(task.card_packet(assessor)?)?;
        }
        for assessor in ["R1", "R2"] {
            task.source_packets(assessor, &mut batch)?;
        }
        let w0 = blind_label()?;
        let candidate = blind_label()?;
        if w0 == candidate {
            return Err("blinded assessment arm label collision".into());
        }
        labels.insert(task_id.into(), json!({"w0":w0,"candidate":candidate}));
        card_maps.insert(
            task_id.into(),
            json!(
                task.fingerprints
                    .iter()
                    .map(|(id, fingerprint)| (fingerprint, id))
                    .collect::<BTreeMap<_, _>>()
            ),
        );
        let catalog = json!(task.catalog);
        task_rows.push(
            json!({"task_id":task_id,"task_index":index+1,"card_count":task.cards.len(),
            "source_count":contexts.len(),"catalog_count":task.catalog.len(),"facets":task.facets,
            "critical_checks":task.checks,"card_fingerprints":task.fingerprints,
            "source_inventory":inventory,"catalog_sha256":digest(&canonical(&catalog)?)}),
        );
        catalogs.insert(task_id.into(), catalog);
    }
    if seen_sources != expected_sources
        || !seen_cards.iter().eq(bindings.keys())
        || capture_rows.len() != expected_sources.len()
    {
        return Err("frozen assessment source or card coverage differs".into());
    }
    let rows = batch.0.iter().map(|(row, _)| row).collect::<Vec<_>>();
    let references = json!({
        "card-assessment.schema.json":digest(CARD_SCHEMA),"source-chunk.schema.json":digest(SOURCE_SCHEMA),
        "answer-assessment.schema.json":digest(material!("answer-assessment.schema.json")),
        "card-assessor-prompt.txt":digest(CARD_PROMPT),"source-assessor-prompt.txt":digest(SOURCE_PROMPT),
        "answer-assessor-prompt.txt":digest(material!("answer-assessor-prompt.txt")),
    });
    let manifest = canonical(
        &json!({"schema":"coverage-assessment-preparation-manifest/1",
        "packet_stage_uuid":stage,"source_stage_uuid":source_stage,
        "capture_inventory_sha256":pins.capture_inventory.sha256,
        "capture_manifest_sha256":pipeline["capture_manifest_sha256"],"card_inventory_sha256":pipeline["card_bindings_sha256"],
        "reference_sha256":references,"tasks":task_rows,"packets":rows,
        "grader_packet_count":rows.len(),"grader_submission_ceiling":112,"combined_admission_ceiling":130,
        "model_calls_performed":0,"admission_created":false,"quality_credit":false}),
    )?;
    let label_digest = digest(&canonical(&json!(labels))?);
    let binding = canonical(&json!({"schema":"coverage-assessment-private-bindings/1",
        "packet_stage_uuid":stage,"source_stage_uuid":source_stage,"manifest_sha256":digest(&manifest),
        "blind_arm_labels":labels,"arm_label_map_sha256":label_digest,
        "task_card_identity_maps":card_maps,"task_catalogs":catalogs}))?;
    custody::fresh_output(output)?;
    custody::write_new(output, "private-binding.json", &binding)?;
    let packets = output.join("packets");
    custody::fresh_output(&packets)?;
    for (row, bytes) in batch.0 {
        custody::write_new(
            &packets,
            &format!("{}.json", id(&row["packet_id"])?),
            &bytes,
        )?;
    }
    custody::write_new(output, "preassessment-manifest.json", &manifest)?;
    Ok(
        json!({"schema":"slopsearx-o08-native-reference-preparation/1","stage_uuid":stage,
        "manifest_sha256":digest(&manifest),"private_binding_sha256":digest(&binding),"model_calls_performed":0}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blinded_source_inventory_is_independent_of_input_order() -> Result<()> {
        let first = vec![
            json!({"source_id":"source-a","state":"success"}),
            json!({"source_id":"source-b","state":"success"}),
            json!({"source_id":"source-c","state":"success"}),
        ];
        let mut second = first.clone();
        second.reverse();
        assert_eq!(
            order_source_inventory(first, "stage", "task")?,
            order_source_inventory(second, "stage", "task")?
        );
        Ok(())
    }
}
