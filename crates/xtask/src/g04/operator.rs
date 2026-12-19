//! Native command-level proof for the first offline G04 migration profile.
use super::{digest, saved_events::valid_checkpoint};
use crate::{Result, command};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, path::Path};

const TEST: &str = "operator_case::research_checkpoint_operator_keeps_latest_writes";
const PATHS: &[&str] = &[
    "crates/ssx-infra/src/bin/ssx-state-migrate/main.rs",
    "crates/ssx-infra/src/bin/ssx-state-migrate/private.rs",
    "crates/ssx-infra/src/bin/ssx-state-migrate/research.rs",
    "crates/ssx-infra/tests/g04_research.rs",
    "crates/ssx-infra/tests/support/g04_research_operator.rs",
    "crates/ssx-infra/tests/support/g04_persistent_valkey.rs",
    "crates/ssx-infra/src/valkey/scripts/research_idempotent_create_script.lua",
    "crates/ssx-infra/src/valkey/research.rs",
    "crates/ssx-infra/src/valkey/snapshot.rs",
    "crates/ssx-infra/src/valkey/keys.rs",
    "crates/ssx-domain/src/research.rs",
    "crates/ssx-domain/src/storage/snapshot.rs",
    "crates/xtask/src/g04/operator.rs",
    "docs/rust-rewrite/g04/research-operator.md",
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
    records.push(json!({"role":"g04-operator-source-inputs","sha256":pins}));
    Ok(pins)
}

pub(super) fn revalidate(root: &Path, expected: &Pins) -> Result<()> {
    if &sources(root)? != expected {
        return Err("G04 operator source changed during rehearsal".into());
    }
    Ok(())
}

pub(super) fn execute(root: &Path, pins: &Pins, records: &mut Vec<Value>) -> Result<Value> {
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
            TEST,
            "--",
            "--show-output",
            "--include-ignored",
            "--exact",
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
    Ok(json!({"role":"g04-executed-offline-research-operator","test":TEST,"receipt":receipt}))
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
