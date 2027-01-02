//! One use of each frozen stage's signed synthetic grading authority.

use super::{Result, canonical, canonical_document, checkpoint, digest, host, synthetic_host};
use crate::{custody, linux::Pin, operation};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{ffi::OsStr, fs, io::ErrorKind, path::Path};

const LIMIT: usize = 2_000_000;

const GRANT_SCHEMA: &str = "slopsearx-o08-frozen-grader-grant/1";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Grant {
    schema: String,
    pub(crate) phase: String,
    reservation_sha256: String,
    subject_sha256: String,
    queue: Pin,
    grader_executable_sha256: String,
    tool_policy: Value,
    catalog_response_sha256: String,
    calls: Vec<Response>,
    reference: Option<Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Response {
    packet_id: String,
    response: Pin,
}

pub(crate) struct Authority<'a> {
    pub(crate) reservation: &'a str,
    pub(crate) subject: &'a str,
    pub(crate) subject_document: &'a Value,
    pub(crate) answer_material: Option<&'a Value>,
    pub(crate) answer_root: Option<&'a Path>,
    pub(crate) approved_reference: Option<&'a str>,
    pub(crate) source_stage: &'a str,
    pub(crate) packet_stage: &'a str,
    pub(crate) lease_root: &'a Path,
    pub(crate) namespace: &'a str,
    pub(crate) deadline_ms: u64,
}

pub(crate) enum BatchMode<'a> {
    Run,
    Resume,
    Verify(&'a str),
    Recover {
        completed: &'a str,
        terminal: &'a str,
    },
}

struct Prepared<'a> {
    grant: &'a Grant,
    authority: &'a Authority<'a>,
    queue_root: &'a Path,
    grant_digest: &'a str,
    name: String,
    claim: Vec<u8>,
    calls: Vec<Value>,
    packet_count: usize,
}

fn sha(value: &Value) -> Result<&str> {
    value
        .as_str()
        .filter(|value| host::is_sha256(value))
        .ok_or_else(|| "missing grader evidence digest".into())
}

fn pin_json(path: &Path, sha256: &str) -> Value {
    json!({"path":path,"sha256":sha256})
}

fn rows<'a>(document: &'a Value, field: &str) -> Result<&'a [Value]> {
    document[field]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| format!("frozen grader {field} inventory missing"))
}

fn label(value: &Value) -> Result<&str> {
    value
        .as_str()
        .filter(|text| !text.is_empty())
        .ok_or_else(|| "frozen grader assignment identity missing".into())
}

fn verify_answer_assignments(
    authority: &Authority<'_>,
    root: &Path,
    prepared: &Value,
    packets: &[Value],
) -> Result<std::collections::BTreeMap<String, Value>> {
    let material = authority
        .answer_material
        .ok_or("missing signed answer task material")?;
    if material["schema"] != "coverage-answer-task-material/1"
        || material["stage_uuid"] != authority.source_stage
        || authority.subject_document["status"]
            != "complete-structurally-valid-not-semantically-graded"
    {
        return Err("frozen answer terminal or signed material is incomplete".into());
    }
    let binding = canonical_document(&custody::pinned(
        &root.join("private-binding.json"),
        sha(&prepared["private_binding_sha256"])?,
        custody::Mode::Private,
        checkpoint::PRIVATE_BINDING_CAP,
    )?)?;
    let answer_root = authority
        .answer_root
        .ok_or("retained answer directory missing")?;
    let mut operations = std::collections::BTreeMap::new();
    for row in rows(authority.subject_document, "operations")? {
        if row["arm"].is_null() {
            continue;
        }
        let key = (label(&row["task_id"])?, label(&row["arm"])?);
        let operation = label(&row["operation_id"])?;
        if !operation
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            || operation != format!("answer-{}-{}", key.0, key.1)
        {
            return Err("frozen answer operation identity invalid".into());
        }
        let answer_pin = sha(&row["answer_sha256"])?;
        let raw = custody::pinned(
            &answer_root.join(format!(
                "{}.{operation}.answer.json",
                authority.source_stage
            )),
            answer_pin,
            custody::Mode::Private,
            host::RESPONSE_CAP,
        )?;
        let answer = super::decode(&raw)?;
        let (projection, word_count) =
            super::answer_packets::project_answer(rows(&answer, "facets")?, |citation| {
                Ok(citation.to_owned())
            })?;
        if operations
            .insert(
                key,
                (
                    answer_pin,
                    json!({"facets":projection,"word_count":word_count}),
                ),
            )
            .is_some()
        {
            return Err("repeated frozen answer operation".into());
        }
    }
    let mut assignments = std::collections::BTreeMap::new();
    for task in rows(material, "tasks")? {
        let task_id = label(&task["task_id"])?;
        for arm in rows(task, "answers")? {
            let role = label(&arm["arm"])?;
            if !matches!(role, "w0" | "candidate") {
                return Err("frozen answer arm invalid".into());
            }
            let blind = label(&binding["blind_arm_labels"][task_id][role])?;
            let output = operations
                .remove(&(task_id, role))
                .ok_or("answer operation does not match signed material")?;
            if assignments
                .insert((task_id, blind), (sha(&arm["body_sha256"])?, output))
                .is_some()
            {
                return Err("repeated private arm assignment".into());
            }
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut projections = std::collections::BTreeMap::new();
    for packet in packets {
        let task = label(&packet["task_id"])?;
        let blind = label(&packet["blind_arm_id"])?;
        let assessor = label(&packet["assessor_id"])?;
        let expected = assignments
            .get(&(task, blind))
            .ok_or("answer packet not in the private arm assignments")?;
        if !matches!(assessor, "R1" | "R2")
            || !seen.insert((task, blind, assessor))
            || (
                sha(&packet["answer_input_sha256"])?,
                sha(&packet["answer_sha256"])?,
            ) != (expected.0, (expected.1).0)
        {
            return Err("answer packet differs from the exact task, arm, input, and retained answer assignment".into());
        }
        projections.insert(
            sha(&packet["packet_id"])?.to_owned(),
            (expected.1).1.clone(),
        );
    }
    if !operations.is_empty() || assignments.len() != 16 || seen.len() != 32 {
        return Err("frozen answer assignments do not cover all operations and assessors".into());
    }
    Ok(projections)
}

impl<'a> Prepared<'a> {
    fn read(grant: &'a Grant, authority: &'a Authority<'a>, grant_digest: &'a str) -> Result<Self> {
        let cap = match grant.phase.as_str() {
            "references" if grant.reference.is_none() => checkpoint::MAX_REFERENCE_PACKETS,
            "answers" if grant.reference.is_some() => checkpoint::ANSWER_PACKETS,
            _ => return Err("invalid frozen grader phase or reference evidence".into()),
        };
        if grant.schema != GRANT_SCHEMA
            || grant.reservation_sha256 != authority.reservation
            || grant.subject_sha256 != authority.subject
            || !host::is_sha256(&grant.grader_executable_sha256)
            || !host::is_sha256(&grant.catalog_response_sha256)
            || grant.queue.path.file_name() != Some(OsStr::new("grader-queue.json"))
        {
            return Err("frozen grader grant differs from stage authority".into());
        }
        let queue_root = grant
            .queue
            .path
            .parent()
            .ok_or("grader checkpoint missing")?;
        let queue = canonical_document(&grant.queue.read(LIMIT)?)?;
        let prepared = canonical_document(&custody::pinned(
            &queue_root.join("prepared-index.json"),
            sha(&queue["prepared_index_sha256"])?,
            custody::Mode::Private,
            LIMIT,
        )?)?;
        let packets = prepared["packets"]
            .as_array()
            .ok_or("prepared packet inventory missing")?;
        let calls = queue["calls"]
            .as_array()
            .ok_or("required grader calls missing")?;
        if queue["schema"] != "slopsearx-o08-native-grader-queue/1"
            || prepared["schema"] != "slopsearx-o08-native-prepared-checkpoint/1"
            || queue["stage_uuid"] != authority.packet_stage
            || prepared["stage_uuid"] != authority.packet_stage
            || prepared["source_stage_uuid"] != authority.source_stage
            || queue["phase"] != grant.phase
            || prepared["phase"] != grant.phase
            || packets.is_empty()
            || packets.len() > cap
            || calls.len() != grant.calls.len()
            || (grant.phase == "answers" && calls.len() != cap)
        {
            return Err("frozen grader queue does not match the authorized stage".into());
        }
        let manifest = canonical_document(&custody::pinned(
            &queue_root.join("preparation-manifest.json"),
            sha(&prepared["manifest_sha256"])?,
            custody::Mode::Private,
            LIMIT,
        )?)?;
        let projections = if grant.phase == "references" {
            if manifest["capture_inventory_sha256"]
                != authority.subject_document["bindings"]["capture_inventory_sha256"]
            {
                return Err(
                    "reference queue differs from the controller's captured inventory".into(),
                );
            }
            std::collections::BTreeMap::new()
        } else {
            let reference_name = format!(
                "o08-frozen-grader-{}-references.json.sealed",
                authority.source_stage
            );
            let reference = canonical_document(&custody::read(
                &authority.lease_root.join(reference_name),
                custody::Mode::Private,
                LIMIT,
            )?)?;
            if reference["grade_closure_sha256"] != manifest["reference_closure_sha256"]
                || manifest["reference_closure_sha256"].as_str() != authority.approved_reference
                || grant
                    .reference
                    .as_ref()
                    .and_then(|pins| pins.pointer("/receipt/sha256"))
                    != Some(&manifest["reference_closure_sha256"])
            {
                return Err(
                    "answer queue does not consume this stage's sealed reference grade".into(),
                );
            }
            verify_answer_assignments(authority, queue_root, &prepared, packets)?
        };
        let mut required = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for row in packets {
            let id = sha(&row["packet_id"])?;
            let raw = custody::pinned(
                &queue_root.join("packets").join(format!("{id}.json")),
                sha(&row["sha256"])?,
                custody::Mode::Private,
                host::PACKET_CAP,
            )?;
            let packet = canonical_document(&raw)?;
            if packet["packet_id"] != id
                || row["byte_count"] != raw.len()
                || packet["task_id"] != row["task_id"]
                || packet["assessor_id"] != row["assessor_id"]
                || !seen.insert(id)
            {
                return Err("prepared grader packet differs from its inventory".into());
            }
            if let Some(expected) = projections.get(id)
                && (["blind_arm_id", "answer_input_sha256", "answer_sha256"]
                    .iter()
                    .any(|field| packet[*field] != row[*field])
                    || packet["answer"] != expected["facets"]
                    || packet["answer_word_count"] != expected["word_count"])
            {
                return Err(
                    "answer grader packet differs from the retained frozen answer projection"
                        .into(),
                );
            }
            if grant.phase == "answers"
                || packet["model_input"]["model_call_required"]
                    .as_bool()
                    .ok_or("missing prepared call eligibility")?
            {
                required.push(row);
            }
        }
        if !required.into_iter().eq(calls)
            || !calls
                .iter()
                .zip(&grant.calls)
                .all(|(row, call)| row["packet_id"] == call.packet_id)
        {
            return Err("frozen grader grant does not bind the ordered required calls".into());
        }
        let name = format!(
            "o08-frozen-grader-{}-{}.json",
            authority.source_stage, grant.phase
        );
        let claim = canonical(&json!({
            "schema":"slopsearx-o08-frozen-grader-consumption/1",
            "reservation_sha256":authority.reservation,"source_stage_uuid":authority.source_stage,
            "packet_stage_uuid":authority.packet_stage,"phase":grant.phase,
            "grant_sha256":grant_digest,"subject_sha256":authority.subject,"queue_sha256":grant.queue.sha256,
            "calls_authorized":calls.len(),
        }))?;
        Ok(Self {
            grant,
            authority,
            queue_root,
            grant_digest,
            name,
            claim,
            calls: calls.clone(),
            packet_count: packets.len(),
        })
    }

    fn receipt(&self, result: &Value, completion_sha256: &str) -> Result<Value> {
        if result["verified"].as_array().map(Vec::len) != Some(self.calls.len())
            || !result["grade_closure_sha256"]
                .as_str()
                .is_some_and(host::is_sha256)
        {
            return Err("frozen grader closure did not settle all required calls".into());
        }
        Ok(json!({
            "schema":"slopsearx-o08-frozen-grader-result/1","phase":self.grant.phase,
            "grant_sha256":self.grant_digest,"claim_sha256":digest(&self.claim),"subject_sha256":self.authority.subject,
            "completed_sha256":completion_sha256,"terminal_sha256":digest(&canonical(result)?),
            "grade_closure_sha256":result["grade_closure_sha256"],
            "accounting":{"packets_prepared":self.packet_count,"no_call":self.packet_count-self.calls.len(),
                "synthetic_dispatched":self.calls.len(),"synthetic_settled":self.calls.len(),"external_provider_calls":0},
        }))
    }

    fn intent(&self, row: &Value, call: &Response) -> Result<Vec<u8>> {
        canonical(&json!({
            "schema":"slopsearx-o08-frozen-grader-intent/1","claim_sha256":digest(&self.claim),
            "packet_id":call.packet_id,"packet_sha256":row["sha256"],"response_sha256":call.response.sha256,
        }))
    }

    fn packet(&self, row: &Value, call: &Response) -> Result<Pin> {
        Ok(Pin {
            path: self
                .queue_root
                .join("packets")
                .join(format!("{}.json", call.packet_id)),
            sha256: sha(&row["sha256"])?.into(),
        })
    }

    fn expected(&self, packet: &Pin, call: &Response) -> Result<Value> {
        let document = canonical_document(&packet.read(host::PACKET_CAP)?)?;
        Ok(json!({
            "stage_uuid": self.authority.packet_stage,
            "phase": self.grant.phase,
            "packet_id": call.packet_id,
            "model": "gpt-6.1-sol",
            "model_catalog_row_sha256": null,
            "model_catalog_response_sha256": self.grant.catalog_response_sha256,
            "tool_policy": self.grant.tool_policy,
            "cli_executable_sha256": self.grant.grader_executable_sha256,
            "cli_version": "synthetic-host-fixture/1",
            "output_schema": document["output_schema"],
        }))
    }

    fn recovery_binding(&self, output: &Path) -> Result<Vec<u8>> {
        custody::private_directory(output)?;
        canonical(&json!({
            "schema": "slopsearx-o08-frozen-grader-recovery-binding/1",
            "claim_sha256": digest(&self.claim),
            "bundle": output,
        }))
    }

    async fn run(&self, output: &Path) -> Result<Value> {
        crate::linux::verify_synthetic_namespace(self.authority.namespace)?;
        // Every attempt burns the stage phase before a child can receive a packet.
        // A lost or interrupted result cannot authorize a new destination.
        custody::write_new(self.authority.lease_root, &self.name, &self.claim).map_err(
            |error| format!("frozen grader authority already consumed or not durable: {error}"),
        )?;
        custody::fresh_output(output)?;
        custody::write_new(output, "dispatch-claim.json", &self.claim)?;
        custody::write_new(
            self.authority.lease_root,
            &format!("{}.bundle", self.name),
            &self.recovery_binding(output)?,
        )?;
        let intents = output.join("intents");
        custody::fresh_output(&intents)?;
        for (row, call) in self.calls.iter().zip(&self.grant.calls) {
            let remaining = self
                .authority
                .deadline_ms
                .checked_sub(operation::now_ms()?)
                .filter(|remaining| *remaining != 0)
                .ok_or("frozen grader deadline reached")?;
            let id = &call.packet_id;
            let packet = self.packet(row, call)?;
            let expected = self.expected(&packet, call)?;
            let child_dir = output.join(id);
            let intent = self.intent(row, call)?;
            custody::write_new(&intents, &format!("{id}.json"), &intent)?;
            synthetic_host::run(
                synthetic_host::Fixture::complete(
                    serde_json::from_value(expected.clone())
                        .map_err(|_| "invalid frozen grader expectations")?,
                    self.authority.namespace.into(),
                    packet,
                    Pin {
                        path: call.response.path.clone(),
                        sha256: call.response.sha256.clone(),
                    },
                    remaining.min(30_000),
                    digest(&intent),
                ),
                &child_dir,
            )
            .await?;
        }
        self.resume(output)
    }

    fn resume(&self, output: &Path) -> Result<Value> {
        let binding = self.recovery_binding(output)?;
        for (path, bytes) in [
            (
                self.authority.lease_root.join(&self.name),
                self.claim.as_slice(),
            ),
            (output.join("dispatch-claim.json"), self.claim.as_slice()),
            (
                self.authority
                    .lease_root
                    .join(format!("{}.bundle", self.name)),
                binding.as_slice(),
            ),
        ] {
            custody::pinned(&path, &digest(bytes), custody::Mode::Private, LIMIT)?;
        }
        let mut completed = Vec::with_capacity(self.calls.len());
        let mut child_results = Vec::with_capacity(self.calls.len());
        for (row, call) in self.calls.iter().zip(&self.grant.calls) {
            let id = &call.packet_id;
            let child = output.join(id);
            let intent_sha256 = digest(&self.intent(row, call)?);
            custody::pinned(
                &output.join("intents").join(format!("{id}.json")),
                &intent_sha256,
                custody::Mode::Private,
                LIMIT,
            )?;
            let packet = self.packet(row, call)?;
            let expected_json = self.expected(&packet, call)?;
            let expected = serde_json::from_value(expected_json.clone())
                .map_err(|_| "invalid frozen grader expectations")?;
            custody::pinned(
                &child.join("dispatch-claim.json"),
                &digest(&synthetic_host::claim(&expected, &packet)?),
                custody::Mode::Private,
                LIMIT,
            )?;
            let transcript_path = child.join("transcript.json");
            let transcript = custody::read(
                &transcript_path,
                custody::Mode::Private,
                host::TRANSCRIPT_CAP,
            )?;
            let response = call.response.read(host::RESPONSE_CAP)?;
            let verified = host::verify(
                &transcript,
                &packet.read(host::PACKET_CAP)?,
                &response,
                &expected,
            )?;
            if verified["host_reported_provider"] != "synthetic-host" {
                return Err("synthetic child result differs from retained evidence".into());
            }
            let transcript_pin = sha(&verified["transcript_sha256"])?;
            let result_bytes = canonical(&verified)?;
            let result_path = child.join("result.json");
            let exit_path = child.join("successful-exit.json");
            let result_exists = existing_receipt(&result_path, &result_bytes)?;
            let exit_exists = match fs::symlink_metadata(&exit_path) {
                Err(error) if error.kind() == ErrorKind::NotFound => false,
                Err(error) => return Err(error.to_string()),
                Ok(_) => true,
            };
            if exit_exists || !result_exists {
                let exit = synthetic_host::successful_exit(&intent_sha256, transcript_pin)?;
                custody::pinned(&exit_path, &digest(&exit), custody::Mode::Private, LIMIT)
                    .map_err(|error| format!("synthetic child successful-exit record: {error}"))?;
            }
            if !result_exists {
                child_results.push((child, result_bytes));
            }
            completed.push(json!({
                "expected": expected_json,
                "response": pin_json(&call.response.path, &call.response.sha256),
                "transcript": pin_json(&transcript_path, transcript_pin),
            }));
        }
        let completed = canonical(&json!({
            "schema":"slopsearx-o08-native-grader-results-input/1",
            "queue":pin_json(&self.grant.queue.path, &self.grant.queue.sha256),"calls":completed,
            "close_reference":self.grant.phase=="references","close_answer":self.grant.reference,
        }))?;
        let (result, publications) = checkpoint::plan(
            serde_json::from_value(canonical_document(&completed)?)
                .map_err(|_| "frozen grader completion descriptor is invalid")?,
        )?;
        let receipt = self.receipt(&result, &digest(&completed))?;
        let receipt_bytes = canonical(&receipt)?;
        let sealed = format!("{}.sealed", self.name);
        let verified = self.queue_root.join("verified-results");
        // Validate every destination before writing any of them. Raw call artifacts
        // are reread by pin one file at a time rather than held for the whole batch.
        let receipts = [
            (output, "batch-results.json"),
            (self.authority.lease_root, sealed.as_str()),
        ];
        custody::check_publication(&output.join("completed.json"), &completed, LIMIT)?;
        for (name, pin, cap) in &publications.copies {
            custody::check_publication(&verified.join(name), &pin.read(*cap)?, *cap)?;
        }
        for (name, bytes, cap) in &publications.derived {
            custody::check_publication(&verified.join(name), bytes, *cap)?;
        }
        for (root, name) in receipts {
            custody::check_publication(&root.join(name), &receipt_bytes, LIMIT)?;
        }
        for (child, bytes) in child_results {
            custody::publish_exact(&child, "result.json", &bytes, LIMIT)?;
        }
        custody::ensure_private_output(&verified)?;
        custody::publish_exact(output, "completed.json", &completed, LIMIT)?;
        for (name, pin, cap) in publications.copies {
            custody::publish_exact(&verified, &name, &pin.read(cap)?, cap)?;
        }
        for (name, bytes, cap) in publications.derived {
            custody::publish_exact(&verified, &name, &bytes, cap)?;
        }
        // Downstream controller approval trusts the sealed lease receipt as its commit marker.
        // Publish it only after the verified checkpoint is durable.
        for (root, name) in receipts {
            custody::publish_exact(root, name, &receipt_bytes, LIMIT)?;
        }
        Ok(receipt)
    }

    fn verify(&self, output: &Path, receipt_sha256: &str) -> Result<Value> {
        let receipt = canonical_document(&custody::pinned(
            &output.join("batch-results.json"),
            receipt_sha256,
            custody::Mode::Private,
            LIMIT,
        )?)?;
        custody::pinned(
            &self
                .authority
                .lease_root
                .join(format!("{}.sealed", self.name)),
            receipt_sha256,
            custody::Mode::Private,
            LIMIT,
        )?;
        let completed_pin = sha(&receipt["completed_sha256"])?;
        let actual =
            self.verify_completion(output, completed_pin, sha(&receipt["terminal_sha256"])?)?;
        if actual != receipt {
            return Err(
                "frozen grader accounting or closure differs from retained evidence".into(),
            );
        }
        Ok(receipt)
    }

    fn verify_completion(
        &self,
        output: &Path,
        completed_pin: &str,
        terminal_pin: &str,
    ) -> Result<Value> {
        for claim in [
            self.authority.lease_root.join(&self.name),
            output.join("dispatch-claim.json"),
        ] {
            custody::pinned(&claim, &digest(&self.claim), custody::Mode::Private, LIMIT)?;
        }
        let completed = canonical_document(&custody::pinned(
            &output.join("completed.json"),
            completed_pin,
            custody::Mode::Private,
            LIMIT,
        )?)?;
        if completed["queue"] != pin_json(&self.grant.queue.path, &self.grant.queue.sha256)
            || completed["close_reference"] != (self.grant.phase == "references")
            || completed["close_answer"] != json!(self.grant.reference)
        {
            return Err("retained grader completion differs from the signed grant".into());
        }
        let calls = completed["calls"]
            .as_array()
            .ok_or("retained grader call inventory missing")?;
        if calls.len() != self.grant.calls.len() {
            return Err("retained grader calls differ from signed response authority".into());
        }
        for ((row, call), retained) in self.calls.iter().zip(&self.grant.calls).zip(calls) {
            let packet = self.packet(row, call)?;
            let transcript = pin_json(
                &output.join(&call.packet_id).join("transcript.json"),
                sha(&retained["transcript"]["sha256"])?,
            );
            if *retained
                != json!({
                    "expected": self.expected(&packet, call)?,
                    "response": pin_json(&call.response.path, &call.response.sha256),
                    "transcript": transcript,
                })
            {
                return Err("retained grader calls differ from signed response authority".into());
            }
            custody::pinned(
                &output
                    .join("intents")
                    .join(format!("{}.json", call.packet_id)),
                &digest(&self.intent(row, call)?),
                custody::Mode::Private,
                LIMIT,
            )?;
        }
        let result = checkpoint::verify(serde_json::from_value(json!({
            "completed":completed, "terminal":pin_json(
                &self.queue_root.join("verified-results/verified-results-index.json"),terminal_pin
            ),
        })).map_err(|_| "retained verifier descriptor is invalid")?)?;
        self.receipt(&result, completed_pin)
    }

    fn recover(&self, output: &Path, completed_pin: &str, terminal_pin: &str) -> Result<Value> {
        let binding = self.recovery_binding(output)?;
        custody::pinned(
            &self
                .authority
                .lease_root
                .join(format!("{}.bundle", self.name)),
            &digest(&binding),
            custody::Mode::Private,
            LIMIT,
        )?;
        let receipt = self.verify_completion(output, completed_pin, terminal_pin)?;
        self.publish(output, &receipt)?;
        Ok(receipt)
    }

    fn publish(&self, output: &Path, receipt: &Value) -> Result<()> {
        let bytes = canonical(receipt)?;
        let sealed = format!("{}.sealed", self.name);
        let destinations = [
            (output, "batch-results.json"),
            (self.authority.lease_root, sealed.as_str()),
        ];
        // Check both destinations before publishing either receipt. Never replace existing bytes.
        for (root, name) in destinations {
            existing_receipt(&root.join(name), &bytes)?;
        }
        for (root, name) in destinations {
            let path = root.join(name);
            if !custody::publish_receipt(root, name, &bytes)? && !existing_receipt(&path, &bytes)? {
                return Err("frozen grader receipt disappeared during publication".into());
            }
        }
        Ok(())
    }
}

fn existing_receipt(path: &Path, bytes: &[u8]) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.to_string()),
        Ok(_) => {
            if custody::read(path, custody::Mode::Private, LIMIT)? != bytes {
                return Err("conflicting retained frozen grader receipt".into());
            }
            Ok(true)
        }
    }
}

pub(crate) async fn execute(
    grant: Grant,
    authority: Authority<'_>,
    grant_digest: &str,
    output: &Path,
    mode: BatchMode<'_>,
) -> Result<Vec<u8>> {
    let prepared = Prepared::read(&grant, &authority, grant_digest)?;
    let receipt = match mode {
        BatchMode::Run => prepared.run(output).await?,
        BatchMode::Resume => prepared.resume(output)?,
        BatchMode::Verify(pin) => prepared.verify(output, pin)?,
        BatchMode::Recover {
            completed,
            terminal,
        } => prepared.recover(output, completed, terminal)?,
    };
    super::canonical(&receipt)
}
