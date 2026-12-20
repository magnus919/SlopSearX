//! Bounded disposition for completed saved pause/resume commands in a drained rollback image.
use super::{Census, Direction, Failure, Kind, Result, hash, keys, mixed, tenant, workflows};
use aws_lc_rs::hmac;
use serde::Deserialize;
use ssx_domain::{
    browser_identity::BrowserAuditAction,
    saved::{SavedDefinition, validate_saved_id},
};
use ssx_json::Value as Json;
use std::collections::BTreeSet;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Witness {
    schema: u8,
    authority_digest: String,
    admission_key: String,
    commands: Vec<Command>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Command {
    principal_id: String,
    tenant_id: String,
    idempotency: String,
    saved_id: String,
    expected_revision: u64,
    paused: bool,
}

impl Census {
    pub fn check_old_writer(&self, witness: &Witness) -> Result<()> {
        let plan = self.migration(Direction::Rollback)?;
        if plan.count() != 0 || plan.acknowledgement_count() != 0 {
            return Err(Failure("old_writer_projection_incomplete"));
        }
        let guard_value = |key: &str| -> Result<Json> {
            let record = self
                .records
                .get(key)
                .ok_or(Failure("old_writer_guard_missing"))?;
            ssx_json::from_slice(record.bytes()?).map_err(|_| Failure("old_writer_guard_invalid"))
        };
        let mut native_guards = BTreeSet::new();
        let mut saved_receipts = BTreeSet::new();
        for (key, record) in &self.records {
            match record.kind {
                Kind::Mixed(mixed::Kind::NativePortalMutation) => {
                    if guard_value(key)?["state"].as_str() != Some("done") {
                        return Err(Failure("old_writer_hold_unknown_native_outcome"));
                    }
                    native_guards.insert(key.clone());
                }
                Kind::Mixed(mixed::Kind::SavedControlReceipt) => {
                    saved_receipts.insert(key.clone());
                }
                Kind::Mixed(mixed::Kind::PortalMutation) => {
                    if guard_value(key)?["state"].as_str() != Some("done") {
                        return Err(Failure("old_writer_hold_unknown_legacy_outcome"));
                    }
                }
                _ => {}
            }
        }
        if witness.schema != 1
            || witness.authority_digest.len() != 64
            || !witness
                .authority_digest
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            || !(32..=128).contains(&witness.admission_key.len())
            || witness.commands.is_empty()
            || witness.commands.len() != native_guards.len()
            || witness.commands.len() != saved_receipts.len()
        {
            return Err(Failure("old_writer_witness_incomplete"));
        }
        let key = hmac::Key::new(hmac::HMAC_SHA256, witness.admission_key.as_bytes());
        for command in &witness.commands {
            let tenant = tenant(&command.tenant_id)?;
            validate_saved_id(&command.saved_id)
                .map_err(|_| Failure("old_writer_saved_identity_invalid"))?;
            if command.principal_id.is_empty()
                || command.principal_id.len() > 128
                || !(12..=128).contains(&command.idempotency.len())
                || command.principal_id.contains('\0')
                || command.idempotency.contains('\0')
                || command.expected_revision == 0
            {
                return Err(Failure("old_writer_command_invalid"));
            }
            let action = if command.paused { "pause" } else { "resume" };
            let grant = BrowserAuditAction::SavedControl.token();
            let identity = serde_json::to_vec(&[
                &command.principal_id,
                tenant.as_str(),
                grant,
                &command.idempotency,
            ])
            .map_err(|_| Failure("old_writer_command_invalid"))?;
            let tag: String = hmac::sign(&key, &identity)
                .as_ref()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            let guard = format!(
                "portal:native:v1:{}:mutation:{tag}",
                witness.authority_digest
            );
            if !native_guards.remove(&guard) {
                return Err(Failure("old_writer_guard_identity_mismatch"));
            }
            // Both web implementations bind these exact default form fields.
            let digest = hash(
                format!(
                    "saved_search\0{}\0{action}\0{}\0\0\0triangulate",
                    command.saved_id, command.expected_revision
                )
                .as_bytes(),
            );
            if guard_value(&guard)?["request_digest"].as_str() != Some(digest.as_str()) {
                return Err(Failure("old_writer_request_mismatch"));
            }
            let legacy_guard = format!(
                "portal:mutation:v1:{}",
                hash(
                    format!(
                        "{}\0{tenant}\0{grant}\0{}",
                        command.principal_id, command.idempotency
                    )
                    .as_bytes()
                )
            );
            if self.records.contains_key(&legacy_guard) {
                return Err(Failure("old_writer_legacy_guard_collision"));
            }
            let receipt_key = format!(
                "portal:saved-control:v1:{}",
                command_fingerprint(&[
                    tenant.as_str(),
                    &command.principal_id,
                    &command.idempotency,
                ])?
            );
            if !saved_receipts.remove(&receipt_key) {
                return Err(Failure("old_writer_command_receipt_missing"));
            }
            let receipt_digest = command_fingerprint(&[
                &command.saved_id,
                &command.expected_revision.to_string(),
                action,
            ])?;
            if self.records[&receipt_key].bytes()? != receipt_digest.as_bytes() {
                return Err(Failure("old_writer_command_receipt_mismatch"));
            }
            let definition_key = keys::saved("definition", &tenant, Some(&command.saved_id))
                .ok_or(Failure("old_writer_saved_identity_invalid"))?;
            let definition = self
                .records
                .get(&definition_key)
                .filter(|record| record.kind == Kind::Workflow(workflows::Kind::Definition))
                .ok_or(Failure("old_writer_saved_outcome_missing"))?;
            let payload = ssx_json::from_slice(definition.bytes()?)
                .map_err(|_| Failure("old_writer_saved_outcome_invalid"))?;
            let saved = SavedDefinition::from_payload(&payload)
                .map_err(|_| Failure("old_writer_saved_outcome_invalid"))?;
            if Some(saved.revision) != command.expected_revision.checked_add(1)
                || saved.paused != command.paused
                || saved.deleted
                || saved.expires_at.get() * 1000.0 <= self.now_ms as f64
            {
                return Err(Failure("old_writer_saved_outcome_mismatch"));
            }
        }
        Ok(())
    }
}

fn command_fingerprint(parts: &[&str]) -> Result<String> {
    let bytes = ssx_json::to_vec(&ssx_json::json!(parts))
        .map_err(|_| Failure("old_writer_command_invalid"))?;
    Ok(hash(&bytes))
}
