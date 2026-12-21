//! Source-bound recovery checks for saved definitions, leases and reports.
use crate::{Result, command};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, path::Path};

use super::{
    digest,
    saved_events::{sha, valid_checkpoint},
};

const BASELINE: &str = "a19bc6cf52a834dc90c21041f74245431106c3f7";
const TRANSITION_SOURCE: &str = "fd45c187d80a6c58101fa7c2771f5671b185ce67";
const TRANSITION_SHA256: &str = "edcb6cdb1b9f03b69ff9aaf102c58c0b2f399fcb65ded17e6bba9165e2a39852";
const TRANSITION_PATH: &str = "crates/ssx-infra/src/valkey/saved_scripts/transition.lua";
const SOURCES: [&str; 4] = [
    "slopsearx/saved_store.py",
    "slopsearx/saved_models.py",
    TRANSITION_PATH,
    "crates/ssx-infra/src/valkey/saved_scripts/events/commit.lua",
];
const TEST: &str = "g04_saved_workflows_checkpoint_restart_restore";
const CONTROLS: [&str; 13] = [
    "stale_revision_without_write",
    "deleted_children_removed",
    "repaired_due_and_definitions",
    "live_owner_blocks_contender",
    "one_recovered_owner",
    "stale_and_policy_publish_without_write",
    "one_report_baseline_event",
    "post_checkpoint_definition_missing",
    "cross_tenant_report_missing",
    "persistent_tombstone_refused",
    "unexpected_namespace_refused",
    "unexpected_saved_id_refused",
    "unexpected_report_run_refused",
];

pub(super) struct Pins(BTreeMap<&'static str, String>);

impl Pins {
    pub(super) fn capture(root: &Path, records: &mut Vec<Value>) -> Result<Self> {
        let mut pins = BTreeMap::new();
        for path in SOURCES {
            let source = fs::read(root.join(path)).map_err(|error| error.to_string())?;
            let source_digest = digest(&source);
            let matches_pin = if path == TRANSITION_PATH {
                // The test source commit can lose reachability after a squash.
                source_digest == TRANSITION_SHA256
            } else {
                let pinned = command(
                    root,
                    "git",
                    &["show", &format!("{BASELINE}:{path}")],
                    records,
                )?;
                pinned.as_bytes() == source
            };
            if !matches_pin {
                return Err(format!("G04 pinned saved workflow source differs: {path}"));
            }
            pins.insert(path, source_digest);
        }
        records.push(json!({
            "role":"g04-saved-workflow-source", "baseline":BASELINE,
            "native_transition_source":TRANSITION_SOURCE, "sha256":pins
        }));
        Ok(Self(pins))
    }

    pub(super) fn revalidate(&self, root: &Path) -> Result<()> {
        for (path, expected) in &self.0 {
            let source = fs::read(root.join(path)).map_err(|error| error.to_string())?;
            if &digest(&source) != expected {
                return Err(format!(
                    "G04 saved workflow source changed during the rehearsal: {path}"
                ));
            }
        }
        Ok(())
    }
}

fn duration(value: &Value) -> bool {
    value
        .as_u64()
        .is_some_and(|us| (1..=30_000_000).contains(&us))
}

fn same_deadline(case: &Value, first: &str, restored: &str) -> bool {
    case[first].as_u64().is_some_and(|ms| ms > 0) && case[first] == case[restored]
}

fn reader_binding(case: &Value) -> bool {
    let reader = &case["legacy_reader_input"];
    let Some(run) = reader["run_id"].as_str() else {
        return false;
    };
    let Some(keys) = reader["keys"].as_array() else {
        return false;
    };
    let names = [
        "mcp:saved:v1:definition:g04:saved:saved-g04-active",
        &format!("mcp:saved:v1:report:g04:saved:saved-g04-active:{run}"),
        "mcp:saved:v1:baseline:g04:saved:saved-g04-active",
        "mcp:saved:v1:deleted:g04:saved:saved-g04-deleted",
    ];
    valid_checkpoint(reader)
        && reader["checkpoint_sha256"] == case["backup"]["sha256"]
        && reader["checkpoint_hex"]
            .as_str()
            .map(|hex| hex.len() as u64 / 2)
            == case["backup"]["bytes"].as_u64()
        && !run.is_empty()
        && run.len() <= 128
        && reader["event_cursor"]
            .as_str()
            .is_some_and(|cursor| !cursor.is_empty())
        && reader["read_at"]
            .as_f64()
            .zip(reader["next_due"].as_f64())
            .is_some_and(|(read, due)| {
                read.is_finite() && due.is_finite() && 0.0 < read && read < due
            })
        && keys.len() == names.len()
        && keys.iter().zip(names).all(|(key, name)| {
            key["name"] == name
                && sha(&key["sha256"])
                && key["deadline_ms"].as_u64().is_some_and(|ms| ms > 0)
        })
        && keys[3]["deadline_ms"] == case["restored_tombstone_deadline_ms"]
}

fn executed(stdout: &str) -> Result<Value> {
    let tests: Vec<_> = stdout
        .lines()
        .filter(|line| line.starts_with("test ") && !line.starts_with("test result: "))
        .collect();
    let mut receipts = stdout
        .lines()
        .filter_map(|line| line.strip_prefix("G04_SAVED_WORKFLOWS "));
    let receipt = receipts
        .next()
        .ok_or("G04 missing saved workflow evidence")?;
    let expected_test = format!("test {TEST} ... ok");
    if receipts.next().is_some()
        || tests != [expected_test.as_str()]
        || !stdout
            .lines()
            .any(|line| line.starts_with("test result: ok. 1 passed; 0 failed; 0 ignored;"))
    {
        return Err("G04 requires exactly one completed saved workflow rehearsal".into());
    }
    let case: Value = serde_json::from_str(receipt).map_err(|error| error.to_string())?;
    for name in ["initial_backup", "backup"] {
        if !sha(&case[name]["sha256"])
            || !duration(&case[name]["elapsed_us"])
            || !case[name]["bytes"]
                .as_u64()
                .is_some_and(|bytes| (1..=65_536).contains(&bytes))
        {
            return Err(format!(
                "G04 saved workflow {name} identity or timing differs"
            ));
        }
    }
    if case["case"] != "checkpoint_restart_restore"
        || !duration(&case["restart_us"])
        || !duration(&case["restore_us"])
        || !sha(&case["initial_inventory_sha256"])
        || !sha(&case["completed_inventory_sha256"])
        || case["initial_inventory_sha256"] != case["restarted_inventory_sha256"]
        || case["completed_inventory_sha256"] != case["restored_inventory_sha256"]
        || case["initial_inventory_sha256"] == case["completed_inventory_sha256"]
        || !same_deadline(&case, "lease_deadline_ms", "restarted_lease_deadline_ms")
        || !same_deadline(
            &case,
            "tombstone_deadline_ms",
            "restored_tombstone_deadline_ms",
        )
        || !reader_binding(&case)
        || case["provider_calls"] != 0
        || case.get("writer_rollback").is_some()
        || case["tombstone_preflight"]
            != json!({
                "scope":"disposable_saved_fixture",
                "state":"hold_required",
                "legacy_writer_attempted":false
            })
        || case["controls"] != json!(CONTROLS)
    {
        return Err("G04 saved workflow evidence did not prove the required outcomes".into());
    }
    Ok(json!({"role":"g04-executed-saved-workflow-rehearsal","case":case}))
}

pub(super) fn execute(root: &Path, records: &mut Vec<Value>) -> Result<Value> {
    let stdout = command(
        root,
        "cargo",
        &[
            "test",
            "--locked",
            "-p",
            "ssx-infra",
            "--test",
            "g04_saved_workflows",
            "g04_",
            "--",
            "--show-output",
            "--include-ignored",
            "--test-threads=1",
        ],
        records,
    )?;
    executed(&stdout)
}
