//! Checkpoint exact prepared packets and publish a one-shot synthetic host queue.

use super::{Result, canonical, canonical_document, digest, host::PACKET_CAP};
use crate::{custody, linux::Pin};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::Path};

const MANIFEST_CAP: usize = 2_000_000;
pub(super) const PRIVATE_BINDING_CAP: usize = 24_000_000;
pub(super) const MAX_REFERENCE_PACKETS: usize = 80;
pub(super) const ANSWER_PACKETS: usize = 32;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PreparedPins {
    schema: String,
    prepare_manifest: Pin,
    private_binding: Pin,
    packets: Vec<Pin>,
}

fn object(raw: &[u8]) -> Result<Value> {
    let value = canonical_document(raw)?;
    if canonical(&value)? != raw {
        return Err("prepared assessment artifacts must use exact canonical encoding".into());
    }
    Ok(value)
}

fn safe_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b':'))
}

pub(super) fn prepare(pins: PreparedPins, output: &Path) -> Result<Value> {
    if pins.schema != "slopsearx-o08-prepared-grader-input/1"
        || pins.packets.is_empty()
        || pins.packets.len() > MAX_REFERENCE_PACKETS
    {
        return Err("prepared assessor input inventory invalid".into());
    }
    let manifest_raw = pins.prepare_manifest.read(MANIFEST_CAP)?;
    let binding_raw = pins.private_binding.read(PRIVATE_BINDING_CAP)?;
    let manifest = object(&manifest_raw)?;
    let binding = object(&binding_raw)?;
    let phase = match manifest["schema"].as_str() {
        Some("coverage-assessment-preparation-manifest/1") => "references",
        Some("coverage-answer-assessment-manifest/1") if pins.packets.len() == ANSWER_PACKETS => {
            "answers"
        }
        _ => return Err("assessment preparation manifest schema or packet count invalid".into()),
    };
    let stage = manifest["packet_stage_uuid"]
        .as_str()
        .ok_or("packet stage invalid")?;
    let source_stage = manifest["source_stage_uuid"]
        .as_str()
        .ok_or("packet source stage invalid")?;
    if !super::host::valid_uuid(stage)
        || !super::host::valid_uuid(source_stage)
        || stage == source_stage
        || binding["schema"] != "coverage-assessment-private-bindings/1"
        || binding["packet_stage_uuid"] != stage
        || binding["source_stage_uuid"] != source_stage
        || (phase == "references" && binding["manifest_sha256"] != pins.prepare_manifest.sha256)
        || (phase == "answers" && manifest["private_binding_sha256"] != pins.private_binding.sha256)
        || manifest["grader_packet_count"] != pins.packets.len()
        || manifest["model_calls_performed"] != 0
        || manifest["admission_created"] != false
        || manifest["quality_credit"] != false
    {
        return Err("prepared assessment stage or private binding mismatch".into());
    }
    let packet_rows = manifest["packets"]
        .as_array()
        .ok_or("packet manifest inventory missing")?;
    if packet_rows.len() != pins.packets.len() {
        return Err("packet manifest inventory incomplete".into());
    }
    let mut seen = BTreeSet::new();
    let mut packets = Vec::with_capacity(packet_rows.len());
    let mut calls = Vec::new();
    for (row, pin) in packet_rows.iter().zip(&pins.packets) {
        let id = row["packet_id"]
            .as_str()
            .filter(|id| super::host::is_sha256(id))
            .ok_or("packet ID invalid")?;
        let bytes = pin.read(PACKET_CAP)?;
        let packet = object(&bytes)?;
        if !seen.insert(id)
            || row["sha256"] != pin.sha256
            || row["byte_count"] != bytes.len()
            || packet["packet_id"] != id
            || packet["task_id"] != row["task_id"]
            || packet["assessor_id"] != row["assessor_id"]
            || !packet["task_id"].as_str().is_some_and(safe_id)
            || !matches!(
                packet["assessor_id"].as_str(),
                Some("A" | "B" | "R1" | "R2")
            )
            || !packet["output_schema"].is_object()
        {
            return Err("prepared assessment packet differs from manifest".into());
        }
        let call = if phase == "references" {
            if packet["schema"] != "coverage-assessment-model-packet/1"
                || !matches!(packet["role"].as_str(), Some("card" | "source"))
                || packet["role"] != row["role"]
            {
                return Err("prepared reference packet role invalid".into());
            }
            packet["model_input"]["model_call_required"]
                .as_bool()
                .ok_or("reference call eligibility missing")?
        } else {
            if packet["schema"] != "coverage-answer-assessment-packet/1"
                || packet["packet_kind"] != "answer"
                || packet["blind_arm_id"] != row["blind_arm_id"]
                || packet["answer_input_sha256"] != row["answer_input_sha256"]
                || packet["answer_sha256"] != row["answer_sha256"]
                || !matches!(packet["assessor_id"].as_str(), Some("R1" | "R2"))
            {
                return Err("prepared answer packet arm, input or assessor invalid".into());
            }
            true
        };
        packets.push((format!("{id}.json"), bytes));
        if call {
            calls.push(row);
        }
    }
    let index = canonical(&json!({
        "schema":"slopsearx-o08-native-prepared-checkpoint/1",
        "status":"prepared-before-grading","stage_uuid":stage,"source_stage_uuid":source_stage,
        "phase":phase,"manifest_sha256":pins.prepare_manifest.sha256,
        "private_binding_sha256":pins.private_binding.sha256,"packets":packet_rows,
    }))?;
    let handoff = canonical(&json!({
        "schema":"slopsearx-o08-native-grader-queue/1","stage_uuid":stage,"phase":phase,
        "prepared_index_sha256":digest(&index),"calls":calls,"model_calls_performed":0,
    }))?;
    custody::fresh_output(output)?;
    custody::write_new(output, "preparation-manifest.json", &manifest_raw)?;
    custody::write_new(output, "private-binding.json", &binding_raw)?;
    let payloads = output.join("packets");
    custody::fresh_output(&payloads)?;
    for (filename, bytes) in packets {
        custody::write_new(&payloads, &filename, &bytes)?;
    }
    custody::write_new(output, "prepared-index.json", &index)?;
    custody::write_new(output, "grader-queue.json", &handoff)?;
    Ok(
        json!({"schema":"slopsearx-o08-native-grader-queue-receipt/1","stage_uuid":stage,"phase":phase,
        "prepared_index_sha256":digest(&index),"grader_queue_sha256":digest(&handoff),
        "packet_count":packet_rows.len(),"required_calls":calls.len(),"model_calls_performed":0}),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CompletedCall {
    expected: super::host::Expected,
    transcript: Pin,
    response: Pin,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CompletedPins {
    schema: String,
    queue: Pin,
    calls: Vec<CompletedCall>,
    #[serde(default)]
    close_reference: bool,
    #[serde(default)]
    close_answer: Option<super::answer_closure::ReferencePins>,
}

pub(super) fn seal(pins: CompletedPins) -> Result<Value> {
    complete(pins, None, None)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct VerificationPins {
    completed: CompletedPins,
    terminal: Pin,
}

pub(super) fn verify(pins: VerificationPins) -> Result<Value> {
    complete(pins.completed, Some(pins.terminal), None)
}

#[derive(Default)]
pub(super) struct Publications {
    pub(super) copies: Vec<(String, Pin, usize)>,
    pub(super) derived: Vec<(String, Vec<u8>, usize)>,
}

pub(super) fn plan(pins: CompletedPins) -> Result<(Value, Publications)> {
    let mut publications = Publications::default();
    let result = complete(pins, None, Some(&mut publications))?;
    Ok((result, publications))
}

fn complete(
    pins: CompletedPins,
    terminal: Option<Pin>,
    mut publications: Option<&mut Publications>,
) -> Result<Value> {
    use custody::Mode::Private;

    if pins.schema != "slopsearx-o08-native-grader-results-input/1"
        || pins.calls.len() > MAX_REFERENCE_PACKETS
        || pins.queue.path.file_name().and_then(|name| name.to_str()) != Some("grader-queue.json")
    {
        return Err("grader results input schema or queue path invalid".into());
    }
    let root = pins
        .queue
        .path
        .parent()
        .ok_or("prepared queue root missing")?;
    custody::private_directory(root)?;
    let queue = object(&pins.queue.read(MANIFEST_CAP)?)?;
    let prepared = custody::pinned(
        &root.join("prepared-index.json"),
        queue["prepared_index_sha256"]
            .as_str()
            .ok_or("prepared checkpoint pin missing")?,
        Private,
        MANIFEST_CAP,
    )?;
    let prepared = object(&prepared)?;
    let calls = queue["calls"]
        .as_array()
        .ok_or("grader call inventory missing")?;
    if queue["schema"] != "slopsearx-o08-native-grader-queue/1"
        || prepared["schema"] != "slopsearx-o08-native-prepared-checkpoint/1"
        || queue["stage_uuid"] != prepared["stage_uuid"]
        || queue["phase"] != prepared["phase"]
        || calls.len() != pins.calls.len()
    {
        return Err("grader result count or prepared checkpoint mismatch".into());
    }

    if terminal.is_some() {
        let rows = prepared["packets"]
            .as_array()
            .ok_or("prepared packet inventory missing")?;
        if rows.is_empty() || rows.len() > MAX_REFERENCE_PACKETS {
            return Err("prepared packet inventory invalid".into());
        }
        let mut required = Vec::new();
        let mut packet_ids = BTreeSet::new();
        for row in rows {
            let id = row["packet_id"]
                .as_str()
                .filter(|id| super::host::is_sha256(id))
                .ok_or("prepared packet ID invalid")?;
            let bytes = custody::pinned(
                &root.join("packets").join(format!("{id}.json")),
                row["sha256"]
                    .as_str()
                    .ok_or("prepared packet pin missing")?,
                Private,
                PACKET_CAP,
            )?;
            let packet = object(&bytes)?;
            if !packet_ids.insert(id)
                || row["byte_count"] != bytes.len()
                || packet["packet_id"] != id
                || packet["task_id"] != row["task_id"]
                || packet["assessor_id"] != row["assessor_id"]
            {
                return Err("retained packet differs from prepared inventory".into());
            }
            let call = match queue["phase"].as_str() {
                Some("references") => packet["model_input"]["model_call_required"]
                    .as_bool()
                    .ok_or("reference call eligibility missing")?,
                Some("answers") if rows.len() == ANSWER_PACKETS => true,
                _ => return Err("prepared checkpoint phase invalid".into()),
            };
            if call {
                required.push(row);
            }
        }
        if !required.into_iter().eq(calls) {
            return Err("grader queue differs from prepared call eligibility".into());
        }
    }

    if pins.close_reference && pins.close_answer.is_some() {
        return Err("grader checkpoint can close only one phase".into());
    }
    let mut answer = if let Some(reference) = pins.close_answer {
        if queue["phase"] != "answers" || calls.len() != ANSWER_PACKETS {
            return Err("answer grade closure requires all prepared answer calls".into());
        }
        let manifest_sha = prepared["manifest_sha256"]
            .as_str()
            .ok_or("prepared manifest pin missing")?;
        let binding_sha = prepared["private_binding_sha256"]
            .as_str()
            .ok_or("private binding pin missing")?;
        let manifest = object(&custody::pinned(
            &root.join("preparation-manifest.json"),
            manifest_sha,
            Private,
            MANIFEST_CAP,
        )?)?;
        let binding = object(&custody::pinned(
            &root.join("private-binding.json"),
            binding_sha,
            Private,
            PRIVATE_BINDING_CAP,
        )?)?;
        if manifest["schema"] != "coverage-answer-assessment-manifest/1"
            || manifest["packet_stage_uuid"] != queue["stage_uuid"]
            || manifest["private_binding_sha256"] != binding_sha
            || manifest["packets"] != prepared["packets"]
            || prepared["packets"] != queue["calls"]
        {
            return Err("answer closure prepared archive binding mismatch".into());
        }
        Some(super::answer_closure::AnswerClosure::new(
            queue["stage_uuid"].as_str().ok_or("grader stage missing")?,
            binding,
            reference,
            &manifest["reference_closure_sha256"],
        )?)
    } else {
        None
    };

    // An interrupted write leaves no terminal index. Do not replace either a completed
    // result or an interrupted publication for this queue.
    let mut closure = if pins.close_reference {
        if queue["phase"] != "references" {
            return Err("reference grade closure requires reference preparations".into());
        }
        let manifest = custody::pinned(
            &root.join("preparation-manifest.json"),
            prepared["manifest_sha256"]
                .as_str()
                .ok_or("prepared manifest pin missing")?,
            Private,
            MANIFEST_CAP,
        )?;
        let binding = custody::pinned(
            &root.join("private-binding.json"),
            prepared["private_binding_sha256"]
                .as_str()
                .ok_or("private binding pin missing")?,
            Private,
            PRIVATE_BINDING_CAP,
        )?;
        let manifest = object(&manifest)?;
        let binding = object(&binding)?;
        if manifest["packets"] != prepared["packets"]
            || binding["manifest_sha256"] != prepared["manifest_sha256"]
        {
            return Err("reference closure prepared archive binding mismatch".into());
        }
        Some(super::reference_closure::ReferenceClosure::new(
            queue["stage_uuid"].as_str().ok_or("grader stage missing")?,
            binding,
            &manifest,
        )?)
    } else {
        None
    };
    let output = root.join("verified-results");
    let terminal_bytes = if let Some(terminal) = &terminal {
        if terminal.path != output.join("verified-results-index.json") {
            return Err("terminal index must belong to the prepared checkpoint".into());
        }
        custody::private_directory(&output)?;
        Some(terminal.read(MANIFEST_CAP)?)
    } else {
        if publications.is_none() {
            custody::fresh_output(&output)?;
        }
        None
    };
    let mut seen = BTreeSet::new();
    let mut turns = BTreeSet::new();
    let mut verified = Vec::with_capacity(calls.len());
    for (row, call) in calls.iter().zip(&pins.calls) {
        let id = row["packet_id"]
            .as_str()
            .filter(|id| super::host::is_sha256(id))
            .ok_or("call packet ID invalid")?;
        if !seen.insert(id)
            || queue["stage_uuid"] != call.expected.stage_uuid
            || queue["phase"] != call.expected.phase
            || id != call.expected.packet_id
        {
            return Err("grader result does not bind the queued packet".into());
        }
        let packet = custody::pinned(
            &root.join("packets").join(format!("{id}.json")),
            row["sha256"].as_str().ok_or("queued packet pin missing")?,
            Private,
            PACKET_CAP,
        )?;
        let mut read_call_artifact = |name: &str, pin: &Pin, cap| {
            if terminal_bytes.is_some() {
                custody::pinned(&output.join(name), &pin.sha256, Private, cap)
            } else {
                let bytes = pin.read(cap)?;
                if let Some(publications) = publications.as_deref_mut() {
                    publications.copies.push((
                        name.to_owned(),
                        Pin {
                            path: pin.path.clone(),
                            sha256: pin.sha256.clone(),
                        },
                        cap,
                    ));
                } else {
                    custody::write_new(&output, name, &bytes)?;
                }
                Ok(bytes)
            }
        };
        let transcript = read_call_artifact(
            &format!("{id}.transcript.json"),
            &call.transcript,
            super::host::TRANSCRIPT_CAP,
        )?;
        let response = read_call_artifact(
            &format!("{id}.response.json"),
            &call.response,
            super::host::RESPONSE_CAP,
        )?;
        let receipt = super::host::verify(&transcript, &packet, &response, &call.expected)?;
        let turn = receipt["host_turn_id"]
            .as_str()
            .ok_or("verified host turn missing")?;
        if !turns.insert(turn.to_owned()) {
            return Err("duplicate verified host turn".into());
        }
        if let Some(answer) = answer.as_mut() {
            answer.record(&packet, &response)?;
        }
        if let Some(closure) = closure.as_mut() {
            closure.record(&packet, &response)?;
        }
        verified.push(receipt);
    }
    let mut retain = |name: &str, bytes: Vec<u8>, cap: usize| -> Result<()> {
        if terminal_bytes.is_some() {
            let stored = custody::pinned(&output.join(name), &digest(&bytes), Private, cap)?;
            if stored != bytes {
                return Err("grader checkpoint retained bytes differ".into());
            }
        } else if let Some(publications) = publications.as_deref_mut() {
            publications.derived.push((name.to_owned(), bytes, cap));
        } else {
            custody::write_new(&output, name, &bytes)?;
        }
        Ok(())
    };
    let closed = closure
        .map(super::reference_closure::ReferenceClosure::close)
        .transpose()?;
    let close_digest = if let Some(closed) = closed {
        retain(
            "closed-outputs.json",
            closed.outputs,
            super::reference_closure::CLOSED_DATA_CAP,
        )?;
        retain(
            "closed-source-outputs.json",
            closed.source_outputs,
            super::reference_closure::CLOSED_DATA_CAP,
        )?;
        let digest = digest(&closed.receipt);
        retain("grade-closure-receipt.json", closed.receipt, MANIFEST_CAP)?;
        Some(digest)
    } else if let Some(answer) = answer {
        let closed = answer.close()?;
        retain(
            "closed-outputs.json",
            closed.outputs,
            super::reference_closure::CLOSED_DATA_CAP,
        )?;
        let digest = digest(&closed.receipt);
        retain("grade-closure-receipt.json", closed.receipt, MANIFEST_CAP)?;
        Some(digest)
    } else {
        None
    };
    let result = json!({
        "schema":"slopsearx-o08-native-grader-results/1","stage_uuid":queue["stage_uuid"],
        "phase":queue["phase"],"grader_queue_sha256":pins.queue.sha256,
        "prepared_index_sha256":queue["prepared_index_sha256"],"verified":verified,
        "grade_closure_sha256":close_digest,
    });
    let computed = canonical(&result)?;
    if let Some(existing) = terminal_bytes.as_ref() {
        if existing != &computed {
            return Err(
                "completed grader index differs from independently verified evidence".into(),
            );
        }
    } else {
        retain("verified-results-index.json", computed, MANIFEST_CAP)?;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::DirBuilderExt, path::PathBuf};

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let clock = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let sequence = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let name = format!("o08-grader-{}-{clock}-{sequence}", std::process::id());
            let path = std::env::temp_dir().join(name);
            fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
            Self(path)
        }

        fn write(&self, name: &str, value: &Value) -> Pin {
            let bytes = canonical(value).unwrap();
            custody::write_new(&self.0, name, &bytes).unwrap();
            Pin {
                path: self.0.join(name),
                sha256: digest(&bytes),
            }
        }

        fn inputs(&self, required: bool) -> PreparedPins {
            let stage = "00000000-0000-0000-0000-000000000001";
            let source_stage = "00000000-0000-0000-0000-000000000002";
            let packet_id = digest(b"fixture-packet");
            let packet = json!({
                "schema":"coverage-assessment-model-packet/1","packet_id":packet_id,
                "task_id":"D1","assessor_id":"R1","role":"source",
                "model_input":{"model_call_required":required},"output_schema":{"type":"object","additionalProperties":false}
            });
            let packet_pin = self.write("packet.json", &packet);
            let manifest = json!({
                "schema":"coverage-assessment-preparation-manifest/1",
                "packet_stage_uuid":stage,"source_stage_uuid":source_stage,"grader_packet_count":1,
                "model_calls_performed":0,"admission_created":false,"quality_credit":false,
                "packets":[{"packet_id":packet_id,"task_id":"D1","assessor_id":"R1","role":"source",
                    "sha256":packet_pin.sha256,"byte_count":canonical(&packet).unwrap().len()}]
            });
            let manifest_pin = self.write("manifest.json", &manifest);
            let binding = self.write(
                "binding.json",
                &json!({
                    "schema":"coverage-assessment-private-bindings/1","packet_stage_uuid":stage,
                    "source_stage_uuid":source_stage,"manifest_sha256":manifest_pin.sha256
                }),
            );
            PreparedPins {
                schema: "slopsearx-o08-prepared-grader-input/1".into(),
                prepare_manifest: manifest_pin,
                private_binding: binding,
                packets: vec![packet_pin],
            }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn unavailable_source_is_checkpointed_without_a_call_and_cannot_reuse_the_queue() {
        let fixture = Fixture::new();
        let bundle = fixture.0.join("bundle");
        let prepared = prepare(fixture.inputs(false), &bundle).unwrap();
        assert_eq!(prepared["packet_count"], 1);
        assert_eq!(prepared["required_calls"], 0);

        let completed = || CompletedPins {
            schema: "slopsearx-o08-native-grader-results-input/1".into(),
            queue: Pin {
                path: bundle.join("grader-queue.json"),
                sha256: prepared["grader_queue_sha256"].as_str().unwrap().to_owned(),
            },
            calls: vec![],
            close_reference: false,
            close_answer: None,
        };
        let terminal_path = bundle.join("verified-results/verified-results-index.json");
        let verification = |sha256| VerificationPins {
            completed: completed(),
            terminal: Pin {
                path: terminal_path.clone(),
                sha256,
            },
        };
        assert!(verify(verification("0".repeat(64))).is_err());
        let result = seal(completed()).unwrap();
        assert_eq!(result["verified"], json!([]));
        let sealed_bytes = fs::read(&terminal_path).unwrap();
        assert_eq!(verify(verification(digest(&sealed_bytes))).unwrap(), result);
        assert_eq!(fs::read(&terminal_path).unwrap(), sealed_bytes);
        assert!(seal(completed()).is_err());
        let mut changed = result;
        changed["grade_closure_sha256"] = json!("0".repeat(64));
        let changed = canonical(&changed).unwrap();
        fs::write(&terminal_path, &changed).unwrap();
        assert!(verify(verification(digest(&changed))).is_err());
    }

    #[test]
    fn independent_verification_uses_retained_call_artifacts() {
        let fixture = Fixture::new();
        let bundle = fixture.0.join("bundle");
        let prepared = prepare(fixture.inputs(true), &bundle).unwrap();
        let (_, _, response, record) = super::super::host::tests::fixture();
        let transcript = fixture.write("transcript.json", &record);
        custody::write_new(&fixture.0, "response.json", &response).unwrap();
        let completed = || CompletedPins {
            schema: "slopsearx-o08-native-grader-results-input/1".into(),
            queue: Pin {
                path: bundle.join("grader-queue.json"),
                sha256: prepared["grader_queue_sha256"].as_str().unwrap().to_owned(),
            },
            calls: vec![CompletedCall {
                expected: super::super::host::tests::fixture().0,
                transcript: Pin {
                    path: transcript.path.clone(),
                    sha256: transcript.sha256.clone(),
                },
                response: Pin {
                    path: fixture.0.join("response.json"),
                    sha256: digest(&response),
                },
            }],
            close_reference: false,
            close_answer: None,
        };
        let result = seal(completed()).unwrap();
        fs::remove_file(&transcript.path).unwrap();
        fs::remove_file(fixture.0.join("response.json")).unwrap();
        let verification = || VerificationPins {
            completed: completed(),
            terminal: Pin {
                path: bundle.join("verified-results/verified-results-index.json"),
                sha256: digest(&canonical(&result).unwrap()),
            },
        };
        assert_eq!(verify(verification()).unwrap(), result);
        let id = record["packet_id"].as_str().unwrap();
        let retained = bundle
            .join("verified-results")
            .join(format!("{id}.transcript.json"));
        fs::write(retained, canonical(&json!({})).unwrap()).unwrap();
        assert!(verify(verification()).is_err());
        assert!(seal(completed()).is_err());
    }

    #[test]
    fn pending_or_tampered_evidence_never_publishes_a_terminal_index() {
        let fixture = Fixture::new();
        let bundle = fixture.0.join("bundle");
        let pins = fixture.inputs(true);
        fs::write(&pins.packets[0].path, b"{}").unwrap();
        assert!(prepare(pins, &bundle).is_err());
        assert!(!bundle.exists());

        // Simulate interruption before the prepared commit marker is published.
        custody::fresh_output(&bundle).unwrap();
        let raw = canonical(&json!({"prepared_index_sha256":"0".repeat(64)})).unwrap();
        custody::write_new(&bundle, "grader-queue.json", &raw).unwrap();
        let queue = Pin {
            path: bundle.join("grader-queue.json"),
            sha256: digest(&raw),
        };
        assert!(
            seal(CompletedPins {
                schema: "slopsearx-o08-native-grader-results-input/1".into(),
                queue,
                calls: vec![],
                close_reference: false,
                close_answer: None,
            })
            .is_err()
        );
        assert!(
            !bundle
                .join("verified-results/verified-results-index.json")
                .exists()
        );
    }
}
