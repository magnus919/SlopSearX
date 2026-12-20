//! Restore logical answer arms after all exact blinded grades have been verified.

use super::{
    Result, canonical, canonical_document, decode, digest, reference_closure::CLOSED_DATA_CAP,
};
use crate::linux::Pin;
use serde::Deserialize;
use serde_json::{Map, Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ReferencePins {
    pub checkpoint: Pin,
    pub receipt: Pin,
    pub outputs: Pin,
    pub source_outputs: Pin,
}

pub(super) struct Closed {
    pub receipt: Vec<u8>,
    pub outputs: Vec<u8>,
}

pub(super) struct AnswerClosure {
    stage: String,
    binding: Value,
    reference_sha: String,
    reference_grades: Value,
    source_outputs: Value,
    grades: Map<String, Value>,
    receipts: Vec<Value>,
}

fn text(value: &Value) -> Result<&str> {
    value
        .as_str()
        .filter(|text| !text.is_empty())
        .ok_or_else(|| "answer-grade identity missing".into())
}

fn list(value: &Value) -> Result<&[Value]> {
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| "answer-grade assignment missing".into())
}

fn source_view(chunks: &Value, task: &str, assessor: &str) -> Result<Value> {
    let mut rows = Vec::new();
    for chunk in list(&chunks[task][assessor])? {
        if chunk["task_id"] != task || chunk["assessor_id"] != assessor {
            return Err("closed same-assessor source view differs from its assignment".into());
        }
        rows.extend(list(&chunk["source_assessments"])?);
    }
    Ok(
        json!({"packet_kind":"source","assessor_id":assessor,"tasks":[{
            "task_id":task,"source_assessments":rows
        }]}),
    )
}

fn exact_one<'a>(value: &'a Value, field: &'a str) -> Result<&'a Value> {
    let [item] = list(&value[field])? else {
        return Err(format!("answer grade requires exactly one {field} item"));
    };
    Ok(item)
}

fn verify_facet(
    facet: &Value,
    expected_check: &Value,
    frozen: &Value,
    inventory: &[Value],
    catalog: &Map<String, Value>,
) -> Result<()> {
    if facet["facet_id"] != expected_check["id"] || frozen["facet_id"] != expected_check["id"] {
        return Err("answer grade critical check order differs from supplied packet".into());
    }
    let dispositions = list(&facet["evidence_dispositions"])?;
    if dispositions.len() != inventory.len() {
        return Err("answer grade must cover every source in the frozen pool".into());
    }
    for (disposition, assigned) in dispositions.iter().zip(inventory) {
        if disposition["source_id"] != assigned["source_id"] {
            return Err("answer grade source order differs from frozen assignment".into());
        }
        for evidence in list(&disposition["evidence_ids"])? {
            if !catalog.values().any(|row| {
                row["source_id"] == assigned["source_id"]
                    && row["original_evidence_id"] == *evidence
            }) {
                return Err("answer evidence assigned outside its frozen source".into());
            }
        }
    }
    let claims = list(&facet["claims"])?;
    let expected_claims = list(&frozen["claims"])?;
    if claims.len() != expected_claims.len()
        || claims.iter().zip(expected_claims).any(|(claim, frozen)| {
            claim["claim_id"] != frozen["claim_id"]
                || claim["text"] != frozen["text"]
                || claim["evidence_ids"] != frozen["evidence_ids"]
        })
    {
        return Err("answer grade changes a frozen claim or its citations".into());
    }
    for claim in claims {
        if !list(&claim["evidence_ids"])?.iter().all(|evidence| {
            catalog
                .values()
                .any(|row| row["original_evidence_id"] == *evidence)
        }) {
            return Err("answer grade references evidence outside the frozen catalog".into());
        }
    }
    if list(&facet["unsupported_claim_indices"])?
        .iter()
        .any(|index| {
            index
                .as_u64()
                .is_none_or(|index| index >= claims.len() as u64)
        })
    {
        return Err("answer grade unsupported claim index is outside its frozen claim list".into());
    }
    Ok(())
}

impl AnswerClosure {
    pub(super) fn new(
        stage: &str,
        binding: Value,
        pins: ReferencePins,
        reference_sha: &Value,
    ) -> Result<Self> {
        let checkpoint = canonical_document(&pins.checkpoint.read(2_000_000)?)?;
        let receipt = canonical_document(&pins.receipt.read(2_000_000)?)?;
        let reference = canonical_document(&pins.outputs.read(CLOSED_DATA_CAP)?)?;
        let source = canonical_document(&pins.source_outputs.read(CLOSED_DATA_CAP)?)?;
        if checkpoint["schema"] != "slopsearx-o08-native-grader-results/1"
            || *reference_sha != pins.receipt.sha256
            || checkpoint["stage_uuid"] != stage
            || checkpoint["phase"] != "references"
            || checkpoint["grade_closure_sha256"] != pins.receipt.sha256
            || receipt["schema"] != "coverage-grade-closure-receipt/1"
            || receipt["phase"] != "preassessment"
            || receipt["stage_uuid"] != stage
            || receipt["status"] != "complete"
            || receipt["quality_credit"] != false
            || receipt["semantic_grade"] != false
            || receipt["closed_outputs_sha256"] != pins.outputs.sha256
            || receipt["closed_source_outputs_sha256"] != pins.source_outputs.sha256
            || binding["packet_stage_uuid"] != stage
        {
            return Err(
                "answer-grade closure requires the exact completed reference checkpoint".into(),
            );
        }
        let tasks = reference["cards"]
            .as_object()
            .ok_or("reference checkpoint tasks missing")?;
        let labels = binding["blind_arm_labels"]
            .as_object()
            .ok_or("private blind arm labels missing")?;
        if tasks.len() != 8 || !tasks.keys().eq(labels.keys()) {
            return Err("answer-grade task inventory differs from sealed reference tasks".into());
        }
        let grades = tasks
            .keys()
            .map(|key| (key.clone(), json!({"w0":{},"candidate":{}})))
            .collect();
        Ok(Self {
            stage: stage.into(),
            binding,
            reference_sha: pins.receipt.sha256,
            reference_grades: reference,
            source_outputs: source,
            grades,
            receipts: Vec::new(),
        })
    }

    pub(super) fn record(&mut self, packet: &[u8], response: &[u8]) -> Result<()> {
        let envelope = canonical_document(packet)?;
        let output = decode(response)?;
        let task = text(&envelope["task_id"])?;
        let assessor = text(&envelope["assessor_id"])?;
        let packet_id = text(&envelope["packet_id"])?;
        let blind = text(&envelope["blind_arm_id"])?;
        let expected_labels = &self.binding["blind_arm_labels"][task];
        let logical = ["w0", "candidate"]
            .into_iter()
            .find(|arm| expected_labels[*arm] == blind)
            .ok_or("answer grade blind arm is not in the private binding")?;
        let task_result = exact_one(&output, "tasks")?;
        let arm = exact_one(task_result, "arms")?;
        if self.receipts.len() >= 32
            || !matches!(assessor, "R1" | "R2")
            || output["assessor_id"] != assessor
            || output["packet_id"] != packet_id
            || output["packet_kind"] != "answer"
            || task_result["task_id"] != task
            || arm["arm_id"] != blind
            || envelope["same_assessor_source_assessment"]
                != source_view(&self.source_outputs, task, assessor)?
        {
            return Err(
                "answer grade differs from its exact task, arm, assessor, or reference join".into(),
            );
        }
        let checks = list(&envelope["task"]["critical_checks"])?;
        let frozen = list(&envelope["answer"])?;
        let facets = list(&arm["facet_assessments"])?;
        let sources = list(&envelope["pool_source_inventory"])?;
        let catalog = self.binding["task_catalogs"][task]
            .as_object()
            .ok_or("frozen answer catalog missing")?;
        if checks.len() != 4 || frozen.len() != checks.len() || facets.len() != checks.len() {
            return Err("answer grade critical check inventory incomplete".into());
        }
        for ((facet, check), frozen) in facets.iter().zip(checks).zip(frozen) {
            verify_facet(facet, check, frozen, sources, catalog)?;
        }
        let grades = self
            .grades
            .get_mut(task)
            .and_then(|grades| grades[logical].as_object_mut())
            .ok_or("answer assignment task missing")?;
        if grades.insert(assessor.into(), output).is_some() {
            return Err("duplicate answer grade for the same assessor and logical arm".into());
        }
        self.receipts.push(
            json!({"packet_id":packet_id,"task_id":task,"stage_uuid":self.stage,
            "role":"answer","assessor_id":assessor,"input_sha256":digest(packet),
            "response_sha256":digest(response),"response_byte_count":response.len()}),
        );
        Ok(())
    }

    pub(super) fn close(mut self) -> Result<Closed> {
        if self.receipts.len() != 32
            || self.grades.values().any(|task| {
                ["w0", "candidate"].iter().any(|arm| {
                    !["R1", "R2"]
                        .iter()
                        .all(|assessor| task[*arm].get(*assessor).is_some())
                })
            })
        {
            return Err("answer closure is missing a task, logical arm, or assessor".into());
        }
        self.receipts
            .sort_by(|left, right| left["packet_id"].as_str().cmp(&right["packet_id"].as_str()));
        let outputs = canonical(
            &json!({"cards":self.reference_grades["cards"],"sources":self.reference_grades["sources"],
            "source_chunks":self.reference_grades["source_chunks"],"answers":self.grades,
            "preassessment_receipt_sha256":self.reference_sha}),
        )?;
        if outputs.len() > CLOSED_DATA_CAP {
            return Err("closed answer grades exceed the assessment byte cap".into());
        }
        let receipt = canonical(
            &json!({"schema":"coverage-grade-closure-receipt/1","phase":"answer",
            "stage_uuid":self.stage,"status":"complete","submissions":self.receipts,
            "closed_outputs_sha256":digest(&outputs),"closed_source_outputs_sha256":null,
            "semantic_grade":false,"quality_credit":false}),
        )?;
        Ok(Closed { receipt, outputs })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_binding_changes_to_frozen_claims_and_source_evidence() {
        let claim = json!({"claim_id":"F1:C001","text":"synthetic claim","evidence_ids":["E1"]});
        let frozen = json!({"facet_id":"F1","claims":[claim]});
        let check = json!({"id":"F1"});
        let inventory = [json!({"source_id":"S1"}), json!({"source_id":"S2"})];
        let catalog = json!({"D1E0001":{"source_id":"S1","original_evidence_id":"E1"},
            "D1E0002":{"source_id":"S2","original_evidence_id":"E2"}});
        let catalog = catalog.as_object().unwrap();
        let facet = json!({"facet_id":"F1","claims":[claim],"unsupported_claim_indices":[],
            "evidence_dispositions":[{"source_id":"S1","evidence_ids":["E1"]},
                {"source_id":"S2","evidence_ids":["E2"]}]});
        assert!(verify_facet(&facet, &check, &frozen, &inventory, catalog).is_ok());

        let mut altered = facet.clone();
        altered["claims"][0]["text"] = json!("different claim");
        assert!(verify_facet(&altered, &check, &frozen, &inventory, catalog).is_err());

        let mut altered = facet;
        altered["evidence_dispositions"][0]["evidence_ids"] = json!(["E2"]);
        assert!(verify_facet(&altered, &check, &frozen, &inventory, catalog).is_err());
    }
}
