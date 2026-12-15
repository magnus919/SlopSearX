//! Verify issuer output against the independent digest in the #1407 handoff.
//! This module never issues, admits, or consumes a permit.

use super::{
    acquisition::valid_uuid,
    answer_pairs::identifier,
    answer_wire::{Bindings, MAX_CALLS, MAX_RECEIPT_BYTES, Permit},
    transport::{digest, is_digest},
};
use serde::Serialize;

const SCOPE: &str = "answer-execution";

pub(super) struct VerifiedAnswerPermit;

fn canonical<T: Serialize>(value: &T) -> Result<Vec<u8>, &'static str> {
    let value = serde_json::to_value(value).map_err(|_| "answer permit encoding invalid")?;
    super::intent_replay::canonical(&value).map_err(|_| "answer permit canonical encoding invalid")
}

fn valid_hex(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

impl VerifiedAnswerPermit {
    pub(super) fn verify(
        bindings: &Bindings,
        receipt: &[u8],
        expected_receipt_sha256: &str,
    ) -> Result<Self, &'static str> {
        if !valid_uuid(&bindings.stage_uuid)
            || !valid_hex(&bindings.source_revision, 40)
            || [
                &bindings.protocol_sha256,
                &bindings.cohorts_sha256,
                &bindings.operation_manifest_sha256,
                &bindings.endpoint_sha256,
                &bindings.resolved_destination_sha256,
            ]
            .iter()
            .any(|pin| !is_digest(pin))
            || !matches!(
                bindings.endpoint_security_mode.as_str(),
                "https-required" | "trusted-private-http"
            )
            || bindings.operation_ids.len() != MAX_CALLS
            || bindings
                .operation_ids
                .iter()
                .any(|id| id.len() > 64 || !identifier(id))
            || !is_digest(expected_receipt_sha256)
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
            || permit.bindings != *bindings
            || permit.evidence.max_calls != MAX_CALLS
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

    fn fixture_bindings(
        revision: &str,
        protocol: &str,
        cohorts: &str,
        manifest: &str,
        endpoint: &str,
        destination: &str,
        operations: &[String],
    ) -> Bindings {
        Bindings {
            stage_uuid: "11111111-2222-4333-8444-555555555555".to_owned(),
            source_revision: revision.to_owned(),
            protocol_sha256: protocol.to_owned(),
            cohorts_sha256: cohorts.to_owned(),
            operation_manifest_sha256: manifest.to_owned(),
            endpoint_sha256: endpoint.to_owned(),
            resolved_destination_sha256: destination.to_owned(),
            endpoint_security_mode: "https-required".to_owned(),
            operation_ids: operations.to_owned(),
        }
    }

    fn issuer_receipt(bindings: &Bindings) -> Vec<u8> {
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
        let operations = (0..MAX_CALLS)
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
        let parsed: Permit = serde_json::from_slice(&receipt).unwrap();
        let previous_json: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&parsed).unwrap()).unwrap();
        assert_eq!(
            canonical(&parsed).unwrap(),
            super::super::intent_replay::canonical(&previous_json).unwrap()
        );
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
        let operations = (0..MAX_CALLS)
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
        let uppercase_revision = fixture_bindings(
            &revision.to_uppercase(),
            &protocol,
            &cohorts,
            &manifest,
            &endpoint,
            &destination,
            &operations,
        );
        let uppercase_receipt = issuer_receipt(&uppercase_revision);
        assert!(
            VerifiedAnswerPermit::verify(
                &uppercase_revision,
                &uppercase_receipt,
                &digest(&uppercase_receipt)
            )
            .is_err()
        );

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
