//! Execute a sealed native selector schedule after independent map and permit admission.

use super::*;
use crate::{
    capture_schedule::validate_unique_json_keys,
    frozen_pipeline::canonical_line,
    intent_replay::canonical,
    operator_authority::{Authority, GrantedArtifacts, create_private_directory, publish_document},
    operator_inputs::VerifiedOperatorInputs,
    private_artifacts::read_private_file,
    selector_wire::{self, RegisteredExchange},
};
use nix::fcntl::{Flock, FlockArg};
use serde_json::json;
use std::{fs::OpenOptions, os::unix::fs::OpenOptionsExt, path::PathBuf, time::Instant};

const MAX_MAP_BYTES: usize = 4_000_000;
const MAX_PERMIT_BYTES: usize = 16_384;
const MAX_REQUEST_BYTES: usize = 384_000;
const MAX_TOTAL_INPUT_TOKENS: u64 = 3_000_000;
const MAX_TOTAL_OUTPUT_TOKENS: u64 = 256_000;

struct Planned<'a> {
    operation: Operation<'a>,
    receipt: Value,
    operation_input: Vec<u8>,
}

pub(crate) struct OperatorSelector<'a> {
    inputs: &'a Value,
    snapshot_pin: &'a str,
    stage_manifest_pin: String,
    task_manifest_pin: String,
    registration: Registration,
    registration_pin: &'a str,
    operations: Vec<Planned<'a>>,
}

pub(crate) struct SelectorOutcome {
    pub(crate) terminal_sha256: String,
    pub(crate) dispatches: usize,
    pub(crate) complete: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Permits {
    schema: String,
    stage_uuid: String,
    registration_sha256: String,
    selector_input_map_sha256: String,
    operations: Vec<Permit>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Permit {
    operation_id: String,
    receipt_sha256: String,
    receipt_json: String,
}

fn strict_json(raw: &[u8]) -> Result<Value, String> {
    validate_unique_json_keys(raw).map_err(|_| "selector approval contains duplicate keys")?;
    let value: Value = serde_json::from_slice(raw).map_err(|_| "selector approval JSON invalid")?;
    if canonical(&value)? != raw && canonical_line(&value)? != raw {
        return Err("selector approval is not canonical".into());
    }
    Ok(value)
}

fn pin<'a>(doc: &'a Value, name: &str) -> Result<&'a str, String> {
    doc[name]
        .as_str()
        .filter(|pin| is_digest(pin))
        .ok_or_else(|| format!("native selector digest missing: {name}"))
}

impl Planned<'_> {
    fn parser(&self) -> &'static str {
        match self.operation.arm {
            Arm::Coverage => "coverage",
            Arm::W0 => "original-v1",
        }
    }

    fn acquisition_id(&self) -> &str {
        self.operation
            .acquisition
            .and_then(|row| row["operation_id"].as_str())
            .unwrap_or(&self.operation.id)
    }

    fn map_row(&self) -> Value {
        json!({
            "operation_id":self.operation.id, "parser_mode":self.parser(),
            "operation_input_sha256":self.receipt["operation_input_sha256"],
            "request_body_sha256":self.receipt["request_sha256"],
        })
    }

    fn permit_document(&self, registration: &Registration) -> Value {
        json!({
            "schema":"coverage-jev-operation-permit/1", "status":"verified-admitted",
            "stage_uuid":registration.stage_uuid, "source_revision":registration.source_revision,
            "protocol_sha256":registration.pins.protocol, "source_closure_sha256":registration.pins.qualified_source_closure,
            "operation_id":self.operation.id, "parser_mode":self.parser(),
            "operation_input_sha256":self.receipt["operation_input_sha256"],
            "request_body_sha256":self.receipt["request_sha256"],
        })
    }

    fn verify_permit(&self, permit: &Permit, registration: &Registration) -> Result<(), String> {
        let raw = permit.receipt_json.as_bytes();
        if permit.operation_id != self.operation.id
            || raw.len() > MAX_PERMIT_BYTES
            || digest(raw) != permit.receipt_sha256
            || canonical(&self.permit_document(registration))? != raw
        {
            return Err("selector operation permit scope, order or digest mismatch".into());
        }
        Ok(())
    }

    fn request(&self) -> &str {
        self.receipt["request_json"]
            .as_str()
            .expect("checked native selector request")
    }
}

impl<'a> OperatorSelector<'a> {
    pub(crate) fn prepare(
        inputs: &'a Value,
        manifest: &Value,
        registration: Value,
        registration_pin: &'a str,
    ) -> Result<Self, String> {
        let registration: Registration = serde_json::from_value(registration)
            .map_err(|_| "invalid admitted selector registration")?;
        let snapshot_pin = pin(inputs, "snapshot_index_sha256")?;
        let mut operations = Vec::new();
        for operation in schedule(inputs, manifest, &registration)? {
            let id = operation
                .acquisition
                .and_then(|row| row["operation_id"].as_str())
                .unwrap_or(&operation.id);
            let (receipt, selector_id, operation_input) = match operation.arm {
                Arm::W0 => {
                    let (receipt, input) = w0_request::prepare_inputs_with_material(
                        inputs,
                        snapshot_pin,
                        id,
                        operation.variant,
                    )?;
                    let selector_id = receipt["operation_id"]
                        .as_str()
                        .ok_or("native W0 request operation missing")?
                        .to_owned();
                    (receipt, selector_id, input)
                }
                Arm::Coverage => {
                    let (receipt, _, selector_id, input) =
                        coverage_request::prepare_inputs_with_material(
                            inputs,
                            snapshot_pin,
                            id,
                            operation.variant,
                        )?;
                    (receipt, selector_id, input)
                }
            };
            let raw = receipt["request_json"]
                .as_str()
                .ok_or("native selector request JSON missing")?;
            if selector_id != operation.id
                || !(1..=MAX_REQUEST_BYTES).contains(&raw.len())
                || !(1..=MAX_REQUEST_BYTES).contains(&operation_input.len())
                || receipt["operation_input_sha256"] != digest(&operation_input)
                || receipt["request_sha256"] != digest(raw.as_bytes())
                || receipt["request_bytes"] != raw.len()
            {
                return Err("native selector schedule does not bind its exact inputs".into());
            }
            operations.push(Planned {
                operation,
                receipt,
                operation_input,
            });
        }
        let stage_manifest_pin = pin(inputs, "stage_manifest_sha256")?.to_owned();
        let task_manifest = inputs["task_input_manifest_json"]
            .as_str()
            .ok_or("native selector task input manifest missing")?;
        Ok(Self {
            inputs,
            snapshot_pin,
            stage_manifest_pin,
            task_manifest_pin: digest(task_manifest.as_bytes()),
            registration,
            registration_pin,
            operations,
        })
    }

    pub(crate) fn approval_material(&self) -> Value {
        json!({
            "snapshot_index_sha256":self.snapshot_pin,
            "acquisition_manifest_sha256":self.stage_manifest_pin,
            "task_input_manifest_sha256":self.task_manifest_pin,
            "operations":self.operations.iter().map(Planned::map_row).collect::<Vec<_>>(),
        })
    }

    fn read_approval(&self, approval: &GrantedArtifacts) -> Result<Permits, String> {
        let map = strict_json(&approval.read("input-map.json", MAX_MAP_BYTES)?)?;
        let map_pin = approval.pin("input-map.json")?;
        let expected_operations = self
            .operations
            .iter()
            .map(Planned::map_row)
            .collect::<Vec<_>>();
        if map.as_object().is_none_or(|fields| fields.len() != 16)
            || [
                "execution_source_sha256",
                "legacy_control_source_sha256",
                "current_service_source_sha256",
                "builder_source_sha256",
            ]
            .iter()
            .any(|field| pin(&map, field).is_err())
            || map["neutral_fixture_sha256"] != selector_inputs::NEUTRAL_FIXTURE_SHA256
            || map["schema"] != "coverage-selector-input-map/2-registered"
            || map["status"] != "complete-awaiting-external-admission"
            || map["stage_uuid"] != self.registration.stage_uuid
            || map["source_revision"] != self.registration.source_revision
            || map["original_registration_sha256"] != self.registration_pin
            || map["coverage_source_sha256"] != self.registration.pins.coverage_source
            || map["production_rerank_source_sha256"]
                != self.registration.pins.production_rerank_source
            || map["acquisition_snapshot_index_sha256"] != self.snapshot_pin
            || map["acquisition_manifest_sha256"] != self.stage_manifest_pin
            || map["task_input_manifest_sha256"] != self.task_manifest_pin
            || map["operations"] != json!(expected_operations)
        {
            return Err(
                "independently admitted selector map differs from native operation schedule".into(),
            );
        }
        let receipt = strict_json(&approval.read("map-admission.json", MAX_PERMIT_BYTES)?)?;
        if receipt
            != json!({
                "schema":"coverage-selector-map-admission/1",
                "status":"admitted",
                "stage_uuid":self.registration.stage_uuid,
                "source_revision":self.registration.source_revision,
                "protocol_sha256":self.registration.pins.protocol,
                "registration_sha256":self.registration_pin,
                "source_closure_sha256":self.registration.pins.qualified_source_closure,
                "selector_input_map_sha256":map_pin,
            })
        {
            return Err("selector admission does not bind the exact registered map".into());
        }
        let permits: Permits =
            serde_json::from_value(strict_json(&approval.read("permits.json", MAX_MAP_BYTES)?)?)
                .map_err(|_| "selector permit inventory invalid")?;
        if permits.schema != "coverage-native-selector-permit-inventory/1"
            || permits.stage_uuid != self.registration.stage_uuid
            || permits.registration_sha256 != self.registration_pin
            || permits.selector_input_map_sha256 != map_pin
            || permits.operations.len() != self.operations.len()
        {
            return Err("selector permit inventory does not bind registered map".into());
        }
        for (planned, permit) in self.operations.iter().zip(&permits.operations) {
            planned.verify_permit(permit, &self.registration)?;
        }
        Ok(permits)
    }

    fn write_claim(
        &self,
        root: &Path,
        planned: &Planned<'_>,
        permit: &Permit,
    ) -> Result<(), String> {
        let claim = canonical(&json!({
            "schema":"coverage-jev-one-shot-claim/1",
            "stage_uuid":self.registration.stage_uuid,
            "operation_id":planned.operation.id,
            "permit_sha256":permit.receipt_sha256,
            "operation_input_sha256":planned.receipt["operation_input_sha256"],
            "request_body_sha256":planned.receipt["request_sha256"],
        }))?;
        let file = format!(
            "{}.{}.claim.json",
            self.registration.stage_uuid, planned.operation.id
        );
        publish_document(root, &file, &claim)
    }

    fn archive(
        &self,
        root: &Path,
        planned: &Planned<'_>,
        response: &RegisteredExchange,
    ) -> Result<String, String> {
        let slot = root.join(&planned.operation.id);
        create_private_directory(&slot)?;
        let receipt = canonical_line(&json!({
            "schema":"intent-ranking-response-archive/1",
            "stage_uuid":self.registration.stage_uuid, "source_revision":self.registration.source_revision,
            "operation_id":planned.operation.id, "request_body_sha256":planned.receipt["request_sha256"],
            "complete":response.status=="complete", "status":response.status,
            "http_status":response.http_status, "response_body_sha256":digest(&response.body),
            "response_body_bytes":response.body.len(),
        }))?;
        publish_document(&slot, "response.bin", &response.body)?;
        publish_document(&slot, "receipt.json", &receipt)?;
        Ok(digest(&receipt))
    }

    fn result_receipt(
        &self,
        planned: &Planned<'_>,
        replay: &OperationReplay,
        archive_pin: &str,
        sequence: usize,
    ) -> Result<(Vec<u8>, u64, u64), String> {
        let is_w0 = planned.operation.arm == Arm::W0;
        let raw = &replay.raw;
        let usage = if is_w0 {
            &raw["usage"]
        } else {
            &raw["audit"]["usage"]
        };
        let input = retained::token_count(&usage["input_tokens"], 128_000)
            .ok_or("selector input usage unknown or over limit")?;
        let output = retained::token_count(&usage["output_tokens"], 32_000)
            .ok_or("selector output usage unknown or over limit")?;
        let source_pin = if is_w0 {
            &self.registration.pins.production_rerank_source
        } else {
            &self.registration.pins.coverage_source
        };
        if (!is_w0 && raw["status"] != "selected")
            || (is_w0 && raw["status"] != "applied")
            || raw["archive_receipt_sha256"] != archive_pin
        {
            return Err("native selector response did not produce an accepted order".into());
        }
        let result = canonical_line(&json!({
            "schema":"coverage-jev-operation-result/1",
            "stage_uuid":self.registration.stage_uuid, "source_revision":self.registration.source_revision,
            "protocol_sha256":self.registration.pins.protocol,
            "source_closure_sha256":self.registration.pins.qualified_source_closure,
            "operation_id":planned.operation.id, "provisional":true,
            "status":if is_w0 {"complete-original-v1"} else {"selected"},
            "terminal_reason":null, "timed_out":false, "parser_mode":planned.parser(),
            "provider_dispatch":true, "provider_dispatch_count":1,
            "execution_provenance":{
                "schema":"coverage-selector-execution-provenance/1",
                "registration_sha256":self.registration_pin, "stage_uuid":self.registration.stage_uuid,
                "source_revision":self.registration.source_revision, "operation_id":planned.operation.id,
                "parser_mode":planned.parser(), "source_sha256":source_pin, "transport_kind":"native-registered",
                "operation_input_sha256":raw["operation_input_sha256"], "request_body_sha256":raw["request_sha256"],
            },
            "operation_input_sha256":raw["operation_input_sha256"], "request_body_sha256":raw["request_sha256"],
            "request_bytes":replay.request["request_bytes"], "response_bytes":raw["response_bytes"],
            "response_sha256":raw["response_sha256"], "archive_receipt_sha256":archive_pin,
            "ordered_ids":raw["ordered_ids"],
            "native_ordered_ids":if is_w0 {raw["ordered_ids"].clone()} else {Value::Null},
            "native_status":if is_w0 {raw["status"].clone()} else {Value::Null},
            "native_strict_json_compatible":raw["current_strict_json_compatible"],
            "native_strict_json_reason":raw["current_strict_json_reason"],
            "ranking_status":if is_w0 {Value::Null} else {json!("selected")},
            "usage_state":"known", "input_tokens_observed":input, "output_tokens_observed":output,
            "serialized_operation_sequence":sequence, "max_concurrent_operations_observed":1,
        }))?;
        Ok((result, input, output))
    }

    pub(crate) async fn execute(
        &self,
        approval: &GrantedArtifacts,
        verified: &VerifiedOperatorInputs,
        authority: &Authority,
    ) -> Result<SelectorOutcome, String> {
        // Validate all permits before the first operation can consume a claim.
        let permits = self.read_approval(approval)?;
        let key_path = verified.config["private_paths"]["selector_api_key"]
            .as_str()
            .map(PathBuf::from)
            .ok_or("registered selector token path missing")?;
        let key_bytes = read_private_file(&key_path, 8192, true)?;
        let key = std::str::from_utf8(&key_bytes).map_err(|_| "selector token UTF-8 invalid")?;
        let key = key.strip_suffix('\n').unwrap_or(key);
        selector_wire::request_headers(key, "gzip, deflate, identity")?;
        if key.is_empty()
            || key.trim() != key
            || self.operations.iter().any(|planned| {
                planned.request().contains(key)
                    || planned
                        .operation_input
                        .windows(key.len())
                        .any(|bytes| bytes == key.as_bytes())
            })
        {
            return Err("selector token invalid or exposed in request material".into());
        }
        let dirs = &verified.checkout.directories;
        let archive = &dirs["selector_archive"];
        let archive_stage = archive.join(&self.registration.stage_uuid);
        create_private_directory(&archive_stage)?;
        let ledger_path = dirs["selector_results"].join(format!(
            "{}.native-selector-ledger",
            self.registration.stage_uuid
        ));
        let ledger_file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(ledger_path)
            .map_err(|_| "selector ledger already exists or is unavailable")?;
        let _ledger_lock = Flock::lock(ledger_file, FlockArg::LockExclusiveNonblock)
            .map_err(|_| "selector ledger lock unavailable")?;
        let mut rows = Vec::new();
        let mut observations = Vec::new();
        let (mut input_tokens, mut output_tokens) = (0, 0);
        let mut dispatches = 0;
        let mut failure = None;
        for (index, (planned, permit)) in
            self.operations.iter().zip(&permits.operations).enumerate()
        {
            let start = Instant::now();
            let Ok(remaining) = authority.remaining() else {
                failure = Some("phase-deadline-exceeded");
                break;
            };
            if self
                .write_claim(&dirs["lease_root"], planned, permit)
                .is_err()
            {
                failure = Some("operation-claim-unavailable");
                break;
            }
            let response = selector_wire::exchange_registered(
                &dirs["lease_root"],
                &permit.receipt_json,
                &permit.receipt_sha256,
                planned.request(),
                key,
                remaining.saturating_sub(start.elapsed()),
            )
            .await;
            let Ok(response) = response else {
                failure = Some("operation-claimed-without-send");
                rows.push(
                    json!({"operation_id":planned.operation.id,"state":"claimed-without-send"}),
                );
                break;
            };
            dispatches += 1;
            let Ok(archive_pin) = self.archive(&archive_stage, planned, &response) else {
                failure = Some("response-archive-unavailable");
                rows.push(json!({"operation_id":planned.operation.id,"state":"attempted-without-archive"}));
                break;
            };
            if response.status != "complete" {
                failure = Some(response.status);
                rows.push(json!({
                    "operation_id":planned.operation.id, "state":"terminal-failure",
                    "response_archive_sha256":archive_pin,
                }));
                break;
            }
            let replay = replay_operation(
                self.inputs,
                self.snapshot_pin,
                &planned.operation,
                planned.acquisition_id(),
                archive,
                &archive_pin,
            )
            .await;
            let result = replay
                .and_then(|replay| self.result_receipt(planned, &replay, &archive_pin, index + 1));
            let (result, input, output) = match result {
                Ok(result) => result,
                Err(_) => {
                    failure = Some("complete-invalid-response");
                    rows.push(json!({
                        "operation_id":planned.operation.id, "state":"terminal-failure",
                        "response_archive_sha256":archive_pin,
                    }));
                    break;
                }
            };
            let stage = &self.registration.stage_uuid;
            let file = format!("{stage}.{}.result.json", planned.operation.id);
            if publish_document(&dirs["selector_results"], &file, &result).is_err() {
                failure = Some("result-receipt-unavailable");
                rows.push(json!({
                    "operation_id":planned.operation.id, "state":"terminal-failure",
                    "response_archive_sha256":archive_pin,
                }));
                break;
            }
            let data: Value =
                serde_json::from_slice(&result).map_err(|_| "operator selector receipt invalid")?;
            let mut observation = json!({
                "operation_id":planned.operation.id, "status":"observed",
                "serialization_scope":"same-study-ledger-lock",
                "elapsed_ms_through_final_receipt_fsync":u64::try_from(start.elapsed().as_millis())
                    .map_err(|_| "selector operation duration overflow")?,
                "result_receipt_sha256":digest(&result),
            });
            for name in [
                "archive_receipt_sha256",
                "provider_dispatch_count",
                "request_bytes",
                "response_bytes",
                "usage_state",
                "input_tokens_observed",
                "output_tokens_observed",
                "serialized_operation_sequence",
                "max_concurrent_operations_observed",
            ] {
                observation[name] = data[name].clone();
            }
            input_tokens += input;
            output_tokens += output;
            rows.push(json!({"operation_id":planned.operation.id,"state":"complete-success"}));
            observations.push(observation);
            if input_tokens > MAX_TOTAL_INPUT_TOKENS || output_tokens > MAX_TOTAL_OUTPUT_TOKENS {
                failure = Some("selector-token-budget-exceeded");
                break;
            }
        }
        rows.extend(
            self.operations[rows.len()..]
                .iter()
                .map(|planned| json!({"operation_id":planned.operation.id, "state":"not-invoked"})),
        );
        let complete = failure.is_none();
        let terminal = canonical_line(&json!({
            "schema":"coverage-jev-terminal-inventory/1",
            "stage_uuid":self.registration.stage_uuid,
            "source_revision":self.registration.source_revision,
            "registration_sha256":self.registration_pin,
            "protocol_sha256":self.registration.pins.protocol,
            "source_closure_sha256":self.registration.pins.qualified_source_closure,
            "status":if complete {"all-registered-calls-complete"} else {"stage-inconclusive"},
            "all_calls_complete":complete,
            "terminal_reason":failure, "operations":rows,
            "provider_dispatch_count":dispatches,
            "input_tokens":input_tokens, "output_tokens":output_tokens,
            "resource_observations":observations,
        }))?;
        publish_document(
            &dirs["selector_results"],
            &format!("{}.terminal-inventory.json", self.registration.stage_uuid),
            &terminal,
        )?;
        Ok(SelectorOutcome {
            terminal_sha256: digest(&terminal),
            dispatches,
            complete,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operator_selector_rejects_resealed_operation_and_request_binding_drift() {
        let pin = digest(b"registered fixture");
        let registration: Registration = serde_json::from_value(json!({
            "schema":"coverage-study-stage-registration/1",
            "stage_uuid":"d2719b21-71c6-4cbf-9ad4-8c4e998b84fb",
            "stage_kind":"development",
            "source_revision":"a".repeat(40),
            "pins":{
                "acquisition_plan":pin, "answer_assessment_plan":pin, "capture_plan":pin,
                "coverage_source":pin, "dependency_lock":pin, "production_rerank_source":pin,
                "protocol":pin, "qualified_source_closure":pin, "reference_manifest":pin,
                "source_capture_manifest":pin, "task_input_manifest":pin,
            },
            "task_ids":[], "operation_ids":[],
            "navigation_skip_reasons":[null,null,null,null,null],
        }))
        .unwrap();
        let planned = Planned {
            operation: Operation {
                id: w0_request::NEUTRAL_ID.into(),
                arm: Arm::W0,
                variant: "base",
                acquisition: None,
            },
            receipt: json!({
                "operation_input_sha256":digest(b"operation input"),
                "request_sha256":digest(b"request body"),
            }),
            operation_input: b"operation input".to_vec(),
        };
        let permit = |bytes: Vec<u8>, operation_id: &str| Permit {
            operation_id: operation_id.into(),
            receipt_sha256: digest(&bytes),
            receipt_json: String::from_utf8(bytes).unwrap(),
        };
        let document = planned.permit_document(&registration);
        let valid = permit(canonical(&document).unwrap(), &planned.operation.id);
        assert!(planned.verify_permit(&valid, &registration).is_ok());
        let wrong_order = permit(canonical(&document).unwrap(), coverage_request::NEUTRAL_ID);
        assert!(planned.verify_permit(&wrong_order, &registration).is_err());
        let newline = permit(canonical_line(&document).unwrap(), &planned.operation.id);
        assert!(planned.verify_permit(&newline, &registration).is_err());

        for (field, value) in [
            ("stage_uuid", json!("stale-stage")),
            ("operation_id", json!(coverage_request::NEUTRAL_ID)),
            ("parser_mode", json!("coverage")),
            ("request_body_sha256", json!(digest(b"substituted body"))),
            (
                "operation_input_sha256",
                json!(digest(b"substituted input")),
            ),
            (
                "source_closure_sha256",
                json!(digest(b"substituted closure")),
            ),
        ] {
            let mut wrong = document.clone();
            wrong[field] = value;
            let resealed = permit(canonical(&wrong).unwrap(), &planned.operation.id);
            assert!(
                planned.verify_permit(&resealed, &registration).is_err(),
                "{field}"
            );
        }
    }
}
