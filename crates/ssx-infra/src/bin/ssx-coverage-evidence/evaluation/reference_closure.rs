//! Reconstruct the preassessment closure from exact verified packet submissions.

use super::{Result, canonical, canonical_document, decode, digest};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;

pub(super) const CLOSED_DATA_CAP: usize = 160_000_000;

fn list(value: &Value) -> Result<&[Value]> {
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| "grade assignment inventory missing".into())
}

fn text(value: &Value) -> Result<&str> {
    value
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "grade assignment identity invalid".into())
}

fn same_order(actual: &[Value], a_key: &str, expected: &[Value], e_key: &str) -> bool {
    actual.len() == expected.len()
        && actual
            .iter()
            .zip(expected)
            .all(|(actual, expected)| actual[a_key].is_string() && actual[a_key] == expected[e_key])
}

pub(super) struct ReferenceClosure {
    stage: String,
    binding: Value,
    cards: Map<String, Value>,
    source: Map<String, Value>,
    receipts: Vec<Value>,
}

pub(super) struct Closed {
    pub receipt: Vec<u8>,
    pub outputs: Vec<u8>,
    pub source_outputs: Vec<u8>,
}

impl ReferenceClosure {
    pub(super) fn new(stage: &str, binding: Value, manifest: &Value) -> Result<Self> {
        let tasks = list(&manifest["tasks"])?;
        if tasks.len() != 8
            || manifest["packet_stage_uuid"] != stage
            || binding["packet_stage_uuid"] != stage
        {
            return Err("reference closure requires the complete eight-task preparation".into());
        }
        let mut cards = Map::new();
        let mut source = Map::new();
        for task in tasks {
            let key = text(&task["task_id"])?;
            if cards.insert(key.into(), json!({})).is_some() {
                return Err("duplicate task in the reference closure".into());
            }
            source.insert(key.into(), json!({"R1":[],"R2":[]}));
        }
        Ok(Self {
            stage: stage.into(),
            binding,
            cards,
            source,
            receipts: Vec::new(),
        })
    }

    pub(super) fn record(&mut self, packet: &[u8], response: &[u8]) -> Result<()> {
        let packet_value = canonical_document(packet)?;
        let output = decode(response)?;
        let packet_id = text(&packet_value["packet_id"])?;
        let task = text(&packet_value["task_id"])?;
        let role = text(&packet_value["role"])?;
        let assessor = text(&packet_value["assessor_id"])?;
        let input = &packet_value["model_input"];
        match role {
            "card" if matches!(assessor, "A" | "B") => self.card(task, assessor, input, &output)?,
            "source" if matches!(assessor, "R1" | "R2") => {
                self.sources(task, assessor, input, &output)?
            }
            _ => return Err("invalid reference submission role or assessor".into()),
        }
        self.receipts.push(
            json!({"packet_id":packet_id,"task_id":task,"stage_uuid":self.stage,
            "role":role,"assessor_id":assessor,"input_sha256":digest(packet),
            "response_sha256":digest(response),"response_byte_count":response.len()}),
        );
        Ok(())
    }

    fn card(&mut self, task: &str, assessor: &str, input: &Value, output: &Value) -> Result<()> {
        let assigned = list(&input["cards"])?;
        let actual = list(&output["records"])?;
        if !same_order(actual, "card_sha256", assigned, "card_sha256") {
            return Err("card results differ from exact blind assignment".into());
        }
        let card_map = &self.binding["task_card_identity_maps"][task];
        let mut unique = BTreeSet::new();
        let mapped = actual
            .iter()
            .map(|record| {
                let fingerprint = text(&record["card_sha256"])?;
                let card_id = text(&card_map[fingerprint])?;
                if !unique.insert(card_id) {
                    return Err("duplicate card in verified reference result".into());
                }
                let mut record = record.clone();
                record["card_id"] = json!(card_id);
                Ok(record)
            })
            .collect::<Result<Vec<_>>>()?;
        let grades = self
            .cards
            .get_mut(task)
            .and_then(Value::as_object_mut)
            .ok_or("unknown card task")?;
        if grades.insert(assessor.into(), json!(mapped)).is_some() {
            return Err("duplicate assessor result for one card inventory".into());
        }
        Ok(())
    }

    fn sources(&mut self, task: &str, assessor: &str, input: &Value, output: &Value) -> Result<()> {
        let assigned = list(&input["sources"])?;
        let actual = list(&output["source_assessments"])?;
        let checks = list(&input["facets"])?;
        let chunk = text(&input["chunk_id"])?;
        if input["model_call_required"] != true
            || output["chunk_id"] != chunk
            || output["task_id"] != task
            || output["assessor_id"] != assessor
            || checks.len() != 4
            || !same_order(actual, "source_id", assigned, "source_id")
        {
            return Err("source result differs from exact chunk assignment".into());
        }
        for (source, grade) in assigned.iter().zip(actual) {
            let facets = list(&grade["facets"])?;
            let evidence = list(&source["evidence_ids"])?;
            if !same_order(facets, "facet_id", checks, "id") {
                return Err("source result omits assigned critical checks".into());
            }
            for facet in facets {
                if !list(&facet["evidence_ids"])?
                    .iter()
                    .all(|id| evidence.contains(id))
                {
                    return Err("source evidence cited outside its assigned source".into());
                }
            }
        }
        let chunks = self
            .source
            .get_mut(task)
            .and_then(|row| row.get_mut(assessor))
            .and_then(Value::as_array_mut)
            .ok_or("unknown source task or assessor")?;
        if chunks.iter().any(|row| row["chunk_id"] == chunk) {
            return Err("duplicate source chunk result".into());
        }
        chunks.push(json!({"task_id":task,"assessor_id":assessor,"chunk_id":chunk,"source_assessments":actual}));
        Ok(())
    }

    pub(super) fn close(mut self) -> Result<Closed> {
        if self
            .cards
            .values()
            .any(|rows| rows.get("A").is_none() || rows.get("B").is_none())
        {
            return Err("card assessor coverage incomplete".into());
        }
        let mut source_chunks = Vec::new();
        let mut sources = Map::new();
        for (task, roles) in &mut self.source {
            let mut source_rows = Map::new();
            for role in ["R1", "R2"] {
                let chunks = roles[role]
                    .as_array_mut()
                    .ok_or("invalid closed source role")?;
                chunks.sort_by(|left, right| {
                    left["chunk_id"].as_str().cmp(&right["chunk_id"].as_str())
                });
                let mut assigned = BTreeSet::new();
                let mut grades = Vec::new();
                for chunk in chunks {
                    source_chunks.push(chunk.clone());
                    for row in list(&chunk["source_assessments"])? {
                        if !assigned.insert(text(&row["source_id"])?.to_owned()) {
                            return Err("duplicate assigned source in closed output".into());
                        }
                        grades.push(row.clone());
                    }
                }
                source_rows.insert(role.into(), json!(grades));
            }
            sources.insert(task.clone(), json!(source_rows));
        }
        source_chunks
            .sort_by(|left, right| left["chunk_id"].as_str().cmp(&right["chunk_id"].as_str()));
        self.receipts
            .sort_by(|left, right| left["packet_id"].as_str().cmp(&right["packet_id"].as_str()));
        let closed_source_outputs = canonical(&json!(self.source))?;
        let outputs = canonical(
            &json!({"cards":self.cards,"source_chunks":source_chunks,"sources":sources}),
        )?;
        if closed_source_outputs.len() > CLOSED_DATA_CAP || outputs.len() > CLOSED_DATA_CAP {
            return Err("closed reference grades exceed the assessment byte cap".into());
        }
        let receipt = canonical(
            &json!({"schema":"coverage-grade-closure-receipt/1","phase":"preassessment",
            "stage_uuid":self.stage,"status":"complete","submissions":self.receipts,
            "closed_outputs_sha256":digest(&outputs),"closed_source_outputs_sha256":digest(&closed_source_outputs),
            "semantic_grade":false,"quality_credit":false}),
        )?;
        Ok(Closed {
            receipt,
            outputs,
            source_outputs: closed_source_outputs,
        })
    }
}
