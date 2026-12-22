//! Native command-level proof for the offline G04 migration profiles.
#[path = "mixed_operator.rs"]
mod mixed;
use super::{digest, namespace_dispositions, saved_events::valid_checkpoint};
use crate::{Result, command};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, path::Path};

const TEST: &str = "operator_case::research_checkpoint_operator_keeps_latest_writes";
const WORKFLOW_TEST: &str =
    "operator_case::workflows::workflow_checkpoint_operator_keeps_latest_writes";
const PATHS: &[&str] = &[
    "crates/ssx-infra/src/bin/ssx-state-migrate/main.rs",
    "crates/ssx-infra/src/bin/ssx-state-migrate/private.rs",
    "crates/ssx-infra/src/bin/ssx-state-migrate/research.rs",
    "crates/ssx-infra/src/bin/ssx-state-migrate/workflows.rs",
    "crates/ssx-infra/src/bin/ssx-state-migrate/workflow_acknowledgements.rs",
    "crates/ssx-infra/tests/g04_research.rs",
    "crates/ssx-infra/tests/support/g04_research_operator.rs",
    "crates/ssx-infra/tests/support/g04_persistent_valkey.rs",
    "crates/ssx-infra/tests/support/g04_workflow_operator.rs",
    "crates/ssx-infra/tests/support/g04_identity_qualify.sh",
    "crates/ssx-infra/src/valkey/scripts/research_idempotent_create_script.lua",
    "crates/ssx-infra/src/valkey/research.rs",
    "crates/ssx-infra/src/valkey/snapshot.rs",
    "crates/ssx-infra/src/valkey/keys.rs",
    "crates/ssx-domain/src/research.rs",
    "crates/ssx-domain/src/saved.rs",
    "crates/ssx-domain/src/staged.rs",
    "crates/ssx-infra/src/valkey/saved.rs",
    "crates/ssx-infra/src/valkey/saved/events.rs",
    "crates/ssx-infra/src/valkey/staged.rs",
    "crates/ssx-infra/src/valkey/scripts/staged_claim_script.lua",
    "crates/ssx-infra/src/valkey/scripts/staged_interrupt_acknowledged.lua",
    "crates/ssx-infra/src/valkey/scripts/staged_interrupt_script.lua",
    "crates/ssx-infra/src/valkey/scripts/staged_owned_save_script.lua",
    "crates/ssx-infra/src/valkey/scripts/staged_renew_script.lua",
    "crates/ssx-infra/src/valkey/scripts/staged_retry_script.lua",
    "crates/ssx-infra/tests/g04_staged_record_index.rs",
    "crates/ssx-infra/tests/support/g04_staged_fixture.rs",
    "crates/xtask/fixtures/w11/corpus.json",
    "docs/rust-rewrite/g04/staged-record-index-handover-evidence.json",
    "slopsearx/staged.py",
    "crates/ssx-infra/src/valkey/scripts/staged_admit_script.lua",
    "docs/rust-rewrite/g04/saved-legacy-ack.lua",
    "crates/ssx-domain/src/storage/snapshot.rs",
    "crates/xtask/src/g04/operator.rs",
    "Cargo.lock",
    "crates/ssx-infra/src/valkey/mod.rs",
    "crates/ssx-infra/src/valkey/research_scripts/ready_scoped.lua",
    "crates/ssx-infra/src/valkey/scripts.rs",
    "crates/ssx-infra/src/valkey/scripts/research_lease_release_script.lua",
    "crates/ssx-infra/src/valkey/scripts/research_lease_renew_script.lua",
    "crates/ssx-infra/src/valkey/scripts/research_lease_save_script.lua",
    "crates/ssx-infra/src/valkey/scripts/research_ready_refresh_script.lua",
    "crates/ssx-infra/src/valkey/scripts/research_recent_record_script.lua",
    "crates/ssx-infra/tests/g04_research_lease_indexes.rs",
    "crates/ssx-infra/tests/g04_research_budget.rs",
    "docs/rust-rewrite/g04/research-budget-handover-evidence.json",
    "docs/rust-rewrite/g04/research-lease-index-handover-evidence.json",
    "docs/rust-rewrite/g04/research-operator.md",
    "docs/rust-rewrite/g04/research-job-alias-reconciliation-evidence.json",
    "crates/ssx-infra/tests/g04_research_alias_handover.rs",
    "crates/ssx-infra/tests/support/g04_research_alias_lifecycle.rs",
    "crates/ssx-infra/tests/support/g04_research_alias_window.rs",
    "crates/ssx-infra/tests/support/g04_research_rollback.rs",
    "crates/ssx-infra/src/valkey/research_scripts/legacy_idempotency_lookup.lua",
    "slopsearx/research.py",
    "slopsearx/research_store.py",
    "slopsearx/research_models.py",
    "slopsearx/research_budget.py",
    "slopsearx/capabilities.py",
    "slopsearx/snapshot.py",
    "docs/rust-rewrite/g04/workflow-operator.md",
    "crates/ssx-infra/src/bin/ssx-state-migrate/mixed.rs",
    "crates/ssx-infra/src/bin/ssx-state-migrate/old_writer.rs",
    "crates/xtask/src/g04/namespace_dispositions.rs",
    "slopsearx/workflow_portal.py",
    "crates/ssx-infra/tests/support/g04_mixed_operator.rs",
    "crates/ssx-infra/tests/support/g04_identity_legacy.rs",
    "crates/ssx-infra/tests/support/g04_final_observations.rs",
    "crates/ssx-infra/src/valkey/retrieval.rs",
    "crates/ssx-infra/src/valkey/retrieval_scripts/insert.lua",
    "crates/ssx-infra/src/valkey/cache.rs",
    "crates/ssx-infra/src/valkey/rate.rs",
    "crates/ssx-infra/src/valkey/rate/cooldown.lua",
    "crates/ssx-infra/src/valkey/rate/quota.lua",
    "crates/ssx-infra/src/browser_identity/sessions.rs",
    "crates/ssx-infra/src/observability/mod.rs",
    "slopsearx/portal_oidc.py",
    "slopsearx/portal_rate_limit.py",
    "crates/xtask/src/g04/mixed_operator.rs",
    "docs/rust-rewrite/g04/mixed-operator.md",
    "docs/rust-rewrite/g04/original-reader-evidence.json",
    "docs/rust-rewrite/g04/saved-definition-original-writer.json",
    "docs/rust-rewrite/g04/saved-lease-handover-evidence.json",
    "docs/rust-rewrite/g04/saved-report-handover-evidence.json",
    "docs/rust-rewrite/g04/saved-event-handover-evidence.json",
    "docs/rust-rewrite/g04/saved-tombstone-handover-evidence.json",
    "crates/ssx-infra/tests/support/g04_saved_tombstone.rs",
    "crates/ssx-infra/tests/g04_saved_events.rs",
    "crates/ssx-infra/tests/support/g04_saved_projection.rs",
    "crates/ssx-infra/src/valkey/saved_scripts/events/common.lua",
    "crates/ssx-infra/src/valkey/saved_scripts/events/pause.lua",
    "crates/ssx-infra/src/valkey/saved_scripts/events/read.lua",
    "crates/ssx-infra/src/valkey/saved_scripts/events/ack.lua",
    "crates/ssx-infra/src/saved_events/codec.rs",
    "slopsearx/artifacts.py",
    "crates/ssx-infra/tests/g04_saved_report_handover.rs",
    "crates/ssx-infra/src/valkey/saved_scripts/commit.lua",
    "crates/ssx-application/src/saved.rs",
    "crates/ssx-infra/tests/g04_saved_workflows.rs",
    "crates/ssx-infra/tests/support/g04_saved_lease_handover.rs",
    "crates/ssx-infra/src/valkey/saved_scripts/transition.lua",
    "slopsearx/saved_store.py",
    "slopsearx/saved_models.py",
    "slopsearx/saved_events.py",
];
type Pins = BTreeMap<&'static str, String>;

fn sources(root: &Path) -> Result<Pins> {
    PATHS
        .iter()
        .map(|&path| {
            let data = fs::read(root.join(path))
                .map_err(|error| format!("G04 operator source {path}: {error}"))?;
            Ok((path, digest(&data)))
        })
        .collect()
}

pub(super) fn capture(root: &Path, records: &mut Vec<Value>) -> Result<Pins> {
    let pins = sources(root)?;
    namespace_dispositions::verify_retained_material(&pins)?;
    records.push(json!({"role":"g04-operator-source-inputs","sha256":pins}));
    Ok(pins)
}

pub(super) fn revalidate(root: &Path, expected: &Pins) -> Result<()> {
    if &sources(root)? != expected {
        return Err("G04 operator source changed during rehearsal".into());
    }
    Ok(())
}

pub(super) fn execute(root: &Path, pins: &Pins, records: &mut Vec<Value>) -> Result<[Value; 3]> {
    let legacy_sha = &pins[super::LEGACY_SCRIPT];
    let stdout = command(
        root,
        "cargo",
        &[
            "test",
            "--locked",
            "-p",
            "ssx-infra",
            "--test",
            "g04_research",
            "operator_case::",
            "--",
            "--show-output",
            "--include-ignored",
            "--test-threads=1",
        ],
        records,
    )?;
    let mut receipts = stdout
        .lines()
        .filter_map(|line| line.strip_prefix("G04_RESEARCH_OPERATOR "));
    let raw = receipts.next().ok_or("G04 operator receipt missing")?;
    if receipts.next().is_some()
        || stdout
            .lines()
            .filter(|line| *line == format!("test {TEST} ... ok"))
            .count()
            != 1
    {
        return Err("G04 operator execution inventory differs".into());
    }
    let receipt: Value = serde_json::from_str(raw).map_err(|error| error.to_string())?;
    validate(&receipt, legacy_sha)?;
    let mut tampered = receipt.clone();
    tampered["source_job_count"] = json!(1);
    if validate(&tampered, legacy_sha).is_ok() {
        return Err("G04 operator validator accepted a stale checkpoint case".into());
    }
    let mut reader_tamper = receipt.clone();
    reader_tamper["synthetic_legacy_reader_input"]["job"]["raw"] = json!("{}");
    if validate(&reader_tamper, legacy_sha).is_ok() {
        return Err("G04 operator validator accepted changed legacy-reader bytes".into());
    }
    let workflows = workflow_receipt(&stdout, &receipt)?;
    let mixed = mixed::receipt(&stdout, &receipt)?;
    Ok([
        json!({"role":"g04-executed-offline-research-operator","test":TEST,"receipt":receipt}),
        json!({"role":"g04-executed-offline-workflow-operator","test":WORKFLOW_TEST,"receipt":workflows}),
        mixed,
    ])
}

fn validate(value: &Value, legacy_sha: &str) -> Result<()> {
    const HASH_FIELDS: &[&str] = &[
        "latest_checkpoint_sha256",
        "rollback_capsule_sha256",
        "operator_sha256",
        "rollback_checkpoint_sha256",
        "retained_job_sha256",
        "retained_snapshot_sha256",
    ];
    let checkpoint = json!({
        "checkpoint_hex": value["rollback_checkpoint_hex"],
        "checkpoint_sha256": value["rollback_checkpoint_sha256"],
    });
    let handles = HASH_FIELDS.iter().all(|key| {
        value[*key].as_str().is_some_and(|value| {
            value.len() == 64
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
    });
    let reader = &value["synthetic_legacy_reader_input"];
    let observed_at = reader["observed_at_ms"].as_i64().filter(|time| *time > 0);
    let valid_reader = observed_at.is_some_and(|time| {
        ["job", "snapshot"].into_iter().all(|kind| {
            let row = &reader[kind];
            row["expires_at_ms"].as_i64().is_some_and(|end| end > time)
                && row["raw"].as_str().is_some_and(|raw| {
                    raw.len() <= 16_384
                        && serde_json::from_str::<Value>(raw).is_ok_and(|value| value.is_object())
                        && value[format!("retained_{kind}_sha256")] == digest(raw.as_bytes())
                })
        })
    });
    if !handles
        || !valid_checkpoint(&checkpoint)
        || !valid_reader
        || value["schema"] != "g04-research-operator/1"
        || value["legacy_original_script_sha256"] != legacy_sha
        || value["commands"] != json!(["inspect", "export", "validate", "migrate", "reconcile"])
        || value["source_job_count"] != 2
        || value["source_snapshot_count"] != 1
        || value["retained_index_count"] != 4
        || value["retained_ready_cursor_count"] != 2
        || value["unsettled_charged_attempts"] != 1
        || value["forward_aliases"] != 1
        || value["rollback_aliases"] != 1
        || value["external_provider_calls"] != 0
        || value["production_promotion"] != false
        || value["controls"]
            != json!([
                "missing_linked_evidence",
                "linked_query_identity",
                "linked_attempt_query_identity",
                "legacy_query_id_omitted",
                "ready_reconciliation_lock",
                "malformed_ready_cursor",
                "invalid_ready_cursor_scope",
                "expiring_ready_cursor",
                "alias_identity",
                "alias_absolute_expiry",
                "cross_tenant_alias_collision",
                "prepublication_refusal_has_no_output",
                "committed_response_lost",
                "retry_preserves_output",
                "single_racing_publication",
                "old_checkpoint_refused",
                "existing_output_preserved",
                "clock_jump",
                "valkey_restart",
                "read_only_original_admission"
            ])
    {
        return Err(
            "G04 operator receipt differs from the required offline migration rehearsal".into(),
        );
    }
    Ok(())
}

fn workflow_receipt(stdout: &str, research: &Value) -> Result<Value> {
    let mut lines = stdout
        .lines()
        .filter_map(|line| line.strip_prefix("G04_WORKFLOW_OPERATOR "));
    let raw = lines
        .next()
        .ok_or("G04 workflow operator receipt missing")?;
    if lines.next().is_some()
        || stdout
            .lines()
            .filter(|line| *line == format!("test {WORKFLOW_TEST} ... ok"))
            .count()
            != 1
    {
        return Err("G04 workflow operator execution inventory differs".into());
    }
    let receipt: Value = serde_json::from_str(raw).map_err(|error| error.to_string())?;
    validate_workflow(&receipt, research)?;
    let mut stale = receipt.clone();
    stale["legacy_reader_input"]["ack_absolute_expiry_ms"] = json!(1);
    if validate_workflow(&stale, research).is_ok() {
        return Err("G04 workflow operator accepted an invalid acknowledgement horizon".into());
    }
    Ok(receipt)
}

fn validate_workflow(receipt: &Value, research: &Value) -> Result<()> {
    let reader = &receipt["legacy_reader_input"];
    let checkpoint = json!({
        "checkpoint_hex": reader["checkpoint_hex"],
        "checkpoint_sha256": receipt["rollback_checkpoint_sha256"],
    });
    let observed = reader["observed_wall_seconds"]
        .as_f64()
        .filter(|time| time.is_finite() && *time > 0.0)
        .ok_or("G04 workflow reader clock missing")?;
    let deadlines = [
        "ack_absolute_expiry_ms",
        "staged_absolute_expiry_ms",
        "report_absolute_expiry_ms",
    ];
    let times = [
        "legacy_checkpoint_us",
        "forward_restore_us",
        "native_checkpoint_us",
        "rollback_restore_us",
        "restart_us",
    ];
    let pins = [
        &reader["staged_payload_sha256"],
        &reader["report_payload_sha256"],
        &receipt["latest_inventory_sha256"],
    ];
    if receipt["schema"] != "g04-workflow-operator/1"
        || receipt["scope"] != "private-saved-staged-workflows"
        || receipt["operator_sha256"] != research["operator_sha256"]
        || receipt["forward_acknowledgements"] != 1
        || receipt["rollback_acknowledgements"] != 1
        || receipt["external_provider_calls"] != 0
        || receipt["production_promotion"] != false
        || receipt["legacy_writer_started_on_rollback"] != false
        || !valid_checkpoint(&checkpoint)
        || !deadlines.into_iter().all(|key| {
            reader[key]
                .as_i64()
                .is_some_and(|ms| ms as f64 > observed * 1000.0)
        })
        || !times.into_iter().all(|key| {
            receipt[key]
                .as_u64()
                .is_some_and(|us| us > 0 && us <= 60_000_000)
        })
        || !pins.into_iter().all(|pin| {
            pin.as_str().is_some_and(|value| {
                value.len() == 64
                    && value
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            })
        })
        || receipt["controls"]
            != json!([
                "exclusive_generation_reap",
                "stale_disconnected_writer_denied",
                "saved_report_to_staged_links",
                "duplicate_saved_publish_denied",
                "duplicate_staged_save_denied",
                "active_staged_owner_refused",
                "rollback_with_active_owner_refused",
                "discard_older_checkpoint_refused",
                "lost_response_retry",
                "preserved_absolute_deadlines",
                "persistent_tombstone_holds_legacy_writer",
                "wrong_saved_report_revision_refused",
                "missing_saved_report_refused",
                "malformed_lineage_refused",
                "null_source_status_refused",
                "missing_source_query_refused",
                "null_source_revision_refused",
                "saved_fractional_producer_projection",
                "staged_fractional_producer_projection",
                "irreversible_adjacent_claim_precision",
                "strict_adjacent_due_refused",
                "strict_adjacent_report_refused",
                "wrong_saved_projection_refused",
                "wrong_staged_projection_refused",
                "down_rounded_alias_outlives_target_refused"
            ])
    {
        return Err("G04 workflow operator receipt differs from the required offline cases".into());
    }
    Ok(())
}
