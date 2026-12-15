//! Verify issuer output against the independent digest in the #1407 handoff.
//! This module never issues, admits, or consumes a permit.

use serde::{Deserialize, Serialize};

const SCOPE: &str = "answer-execution";
pub(super) const MAX_RECEIPT_BYTES: usize = 16_384;

#[derive(Debug, Serialize)]
pub(super) struct AnswerBindings<'a> {
    pub(super) stage_uuid: &'a str,
    pub(super) source_revision: &'a str,
    pub(super) protocol_sha256: &'a str,
    pub(super) cohorts_sha256: &'a str,
    pub(super) operation_manifest_sha256: &'a str,
    pub(super) endpoint_sha256: &'a str,
    pub(super) resolved_destination_sha256: &'a str,
    pub(super) endpoint_security_mode: &'a str,
    pub(super) operation_ids: &'a [String],
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Permit {
    schema: String,
    scope: String,
    decision: String,
    bindings: PermitBindings,
    evidence: Limits,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PermitBindings {
    stage_uuid: String,
    source_revision: String,
    protocol_sha256: String,
    cohorts_sha256: String,
    operation_manifest_sha256: String,
    endpoint_sha256: String,
    resolved_destination_sha256: String,
    endpoint_security_mode: String,
    operation_ids: Vec<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Limits {
    max_calls: usize,
    request_bytes_maximum: usize,
    response_bytes_maximum: usize,
}

pub(super) struct VerifiedAnswerPermit;

fn canonical<T: Serialize>(value: &T) -> Result<Vec<u8>, &'static str> {
    let text = serde_json::to_string(value).map_err(|_| "answer permit encoding invalid")?;
    ssx_json::canonical_json_text(&text, ssx_json::JsonProfile::Utf8Compact)
        .map_err(|_| "answer permit canonical encoding invalid")
}

fn digest(bytes: &[u8]) -> String {
    super::transport::digest(bytes)
}

fn valid_hex(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn valid_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
            }
        })
}

impl VerifiedAnswerPermit {
    pub(super) fn verify(
        bindings: &AnswerBindings<'_>,
        receipt: &[u8],
        expected_receipt_sha256: &str,
    ) -> Result<Self, &'static str> {
        if !valid_uuid(bindings.stage_uuid)
            || !valid_hex(bindings.source_revision, 40)
            || [
                bindings.protocol_sha256,
                bindings.cohorts_sha256,
                bindings.operation_manifest_sha256,
                bindings.endpoint_sha256,
                bindings.resolved_destination_sha256,
            ]
            .iter()
            .any(|pin| !valid_hex(pin, 64))
            || !matches!(
                bindings.endpoint_security_mode,
                "https-required" | "trusted-private-http"
            )
            || bindings.operation_ids.len() != 18
            || bindings.operation_ids.iter().any(|id| {
                id.is_empty()
                    || id.len() > 64
                    || !id
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
            })
            || !valid_hex(expected_receipt_sha256, 64)
            || receipt.is_empty()
            || receipt.len() > MAX_RECEIPT_BYTES
            || digest(receipt) != expected_receipt_sha256
        {
            return Err("answer permit pin or bindings invalid");
        }
        let permit: Permit = serde_json::from_slice(receipt)
            .map_err(|_| "answer permit is malformed or has duplicate fields")?;
        if canonical(&permit).as_deref() != Ok(receipt)
            || permit.schema != "coverage-operator-authority-receipt/1"
            || permit.scope != SCOPE
            || permit.decision != "allow"
            || permit.bindings.stage_uuid != bindings.stage_uuid
            || permit.bindings.source_revision != bindings.source_revision
            || permit.bindings.protocol_sha256 != bindings.protocol_sha256
            || permit.bindings.cohorts_sha256 != bindings.cohorts_sha256
            || permit.bindings.operation_manifest_sha256 != bindings.operation_manifest_sha256
            || permit.bindings.endpoint_sha256 != bindings.endpoint_sha256
            || permit.bindings.resolved_destination_sha256 != bindings.resolved_destination_sha256
            || permit.bindings.endpoint_security_mode != bindings.endpoint_security_mode
            || permit.bindings.operation_ids != bindings.operation_ids
            || permit.evidence.max_calls != 18
            || permit.evidence.request_bytes_maximum != super::answer_wire::MAX_REQUEST
            || permit.evidence.response_bytes_maximum != super::answer_wire::MAX_RESPONSE
        {
            return Err("answer permit does not bind this stage");
        }
        Ok(Self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn fixture_bindings<'a>(
        revision: &'a str,
        protocol: &'a str,
        cohorts: &'a str,
        manifest: &'a str,
        endpoint: &'a str,
        destination: &'a str,
        operations: &'a [String],
    ) -> AnswerBindings<'a> {
        AnswerBindings {
            stage_uuid: "11111111-2222-4333-8444-555555555555",
            source_revision: revision,
            protocol_sha256: protocol,
            cohorts_sha256: cohorts,
            operation_manifest_sha256: manifest,
            endpoint_sha256: endpoint,
            resolved_destination_sha256: destination,
            endpoint_security_mode: "https-required",
            operation_ids: operations,
        }
    }

    fn issuer_receipt(bindings: &AnswerBindings<'_>) -> Vec<u8> {
        canonical(&json!({
            "schema":"coverage-operator-authority-receipt/1",
            "scope":"answer-execution",
            "decision":"allow",
            "bindings":{
                "stage_uuid":bindings.stage_uuid,
                "source_revision":bindings.source_revision,
                "protocol_sha256":bindings.protocol_sha256,
                "cohorts_sha256":bindings.cohorts_sha256,
                "operation_manifest_sha256":bindings.operation_manifest_sha256,
                "endpoint_sha256":bindings.endpoint_sha256,
                "resolved_destination_sha256":bindings.resolved_destination_sha256,
                "endpoint_security_mode":bindings.endpoint_security_mode,
                "operation_ids":bindings.operation_ids
            },
            "evidence":{"max_calls":18,"request_bytes_maximum":384000,"response_bytes_maximum":2000000}
        })).unwrap()
    }

    #[test]
    fn native_answer_authority_accepts_pinned_issuer_receipt() {
        let revision = "a".repeat(40);
        let protocol = "b".repeat(64);
        let cohorts = "c".repeat(64);
        let manifest = "d".repeat(64);
        let endpoint = "e".repeat(64);
        let destination = "f".repeat(64);
        let operations = (0..18)
            .map(|index| format!("op-{index}"))
            .collect::<Vec<_>>();
        let bindings = fixture_bindings(
            &revision,
            &protocol,
            &cohorts,
            &manifest,
            &endpoint,
            &destination,
            &operations,
        );
        let receipt = issuer_receipt(&bindings);
        let pin = digest(&receipt);
        assert!(VerifiedAnswerPermit::verify(&bindings, &receipt, &pin).is_ok());
    }

    #[test]
    fn native_answer_authority_refuses_mismatched_pin_binding_and_unknown_fields() {
        let revision = "a".repeat(40);
        let protocol = "b".repeat(64);
        let cohorts = "c".repeat(64);
        let manifest = "d".repeat(64);
        let endpoint = "e".repeat(64);
        let destination = "f".repeat(64);
        let operations = (0..18)
            .map(|index| format!("op-{index}"))
            .collect::<Vec<_>>();
        let bindings = fixture_bindings(
            &revision,
            &protocol,
            &cohorts,
            &manifest,
            &endpoint,
            &destination,
            &operations,
        );
        let receipt = issuer_receipt(&bindings);
        assert!(VerifiedAnswerPermit::verify(&bindings, &receipt, &"0".repeat(64)).is_err());

        let changed_protocol = "9".repeat(64);
        let changed = fixture_bindings(
            &revision,
            &changed_protocol,
            &cohorts,
            &manifest,
            &endpoint,
            &destination,
            &operations,
        );
        assert!(VerifiedAnswerPermit::verify(&changed, &receipt, &digest(&receipt)).is_err());

        let mut extra: Value = serde_json::from_slice(&receipt).unwrap();
        extra["unreviewed"] = json!(true);
        let extra = canonical(&extra).unwrap();
        assert!(VerifiedAnswerPermit::verify(&bindings, &extra, &digest(&extra)).is_err());
    }
}
