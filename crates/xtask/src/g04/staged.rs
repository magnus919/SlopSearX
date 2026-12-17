//! Source-bound validation of the staged record, admission and lease rehearsal.
use crate::{Result, command};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, path::Path};

use super::{digest, saved_events::valid_checkpoint};

const BASELINE: &str = "b3b03de7408e678489ff7f9535d1b9bf38160099";
const SOURCE: &str = "slopsearx/staged.py";
const ADMIT: &str = "crates/ssx-infra/src/valkey/scripts/staged_admit_script.lua";
const CORPUS: &str = "crates/xtask/fixtures/w11/corpus.json";
const CASES: [(&str, &str); 2] = [
    (
        "g04_staged_restart_recover_and_reverse_read",
        "restart_recover_and_reverse_read",
    ),
    (
        "g04_staged_admission_rebuild_conflict_and_capacity",
        "admission_rebuild_conflict_and_capacity",
    ),
];

pub(super) struct Pins(BTreeMap<&'static str, String>);

impl Pins {
    pub(super) fn capture(root: &Path, records: &mut Vec<Value>) -> Result<Self> {
        let mut pins = BTreeMap::new();
        let mut sources = BTreeMap::new();
        for path in [SOURCE, ADMIT, CORPUS] {
            let pinned = command(
                root,
                "git",
                &["show", &format!("{BASELINE}:{path}")],
                records,
            )?;
            let actual = fs::read(root.join(path)).map_err(|error| error.to_string())?;
            if actual != pinned.as_bytes() {
                return Err(format!("G04 pinned staged source differs: {path}"));
            }
            pins.insert(path, digest(&actual));
            sources.insert(path, pinned);
        }
        let admission = sources[SOURCE]
            .split_once("_ADMIT_SCRIPT = \"\"\"")
            .and_then(|(_, tail)| tail.split_once("\"\"\""))
            .map(|(body, _)| body)
            .ok_or("G04 original staged admission script missing")?;
        if admission.as_bytes() != sources[ADMIT].as_bytes() {
            return Err("G04 staged fixture does not use the exact legacy admission script".into());
        }
        records.push(json!({"role":"g04-staged-legacy-source","baseline":BASELINE,"sha256":pins}));
        Ok(Self(pins))
    }

    pub(super) fn revalidate(&self, root: &Path) -> Result<()> {
        for (path, expected) in &self.0 {
            let actual = fs::read(root.join(path)).map_err(|error| error.to_string())?;
            if &digest(&actual) != expected {
                return Err(format!(
                    "G04 staged source changed during the rehearsal: {path}"
                ));
            }
        }
        Ok(())
    }
}

fn digest_string(value: &Value) -> bool {
    value.as_str().is_some_and(|raw| {
        raw.len() == 64
            && raw
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

fn bounded_duration(case: &Value, phase: &str) -> bool {
    case[phase]["elapsed_us"]
        .as_u64()
        .is_some_and(|us| (1..=30_000_000).contains(&us))
}

fn validate_recovery(case: &Value) -> Result<()> {
    for phase in ["initial_backup", "backup", "restart", "restore"] {
        if !bounded_duration(case, phase) {
            return Err(format!(
                "G04 staged {phase} timing missing or out of bounds"
            ));
        }
    }
    for phase in ["initial_backup", "backup"] {
        if !digest_string(&case[phase]["sha256"])
            || !case[phase]["bytes"]
                .as_u64()
                .is_some_and(|bytes| (1..=65_536).contains(&bytes))
        {
            return Err(format!("G04 staged {phase} identity is incomplete"));
        }
    }
    let reader = &case["legacy_reader"];
    if case["restart"]["generation_changed"] != true
        || case["restore"]["generation_changed"] != true
        || case["restore"]["post_checkpoint_admission_missing"] != true
        || [
            "initial_inventory_sha256",
            "completed_inventory_sha256",
            "record_digest",
        ]
        .iter()
        .any(|field| !digest_string(&case[*field]))
        || case["initial_inventory_sha256"] != case["restarted_inventory_sha256"]
        || case["completed_inventory_sha256"] != case["restored_inventory_sha256"]
        || case["initial_inventory_sha256"] == case["completed_inventory_sha256"]
        || !case["lease_deadline_at_checkpoint_ms"]
            .as_u64()
            .is_some_and(|ms| ms > 0)
        || case["lease_deadline_at_checkpoint_ms"] != case["lease_deadline_at_restart_ms"]
        || !case["completed_record_deadline_ms"]
            .as_u64()
            .is_some_and(|ms| ms > 0)
        || case["completed_record_deadline_ms"] != case["restored_record_deadline_ms"]
        || case["completed_record_deadline_ms"] != reader["native_record_deadline_ms"]
        || !digest_string(&reader["native_record_sha256"])
        || !reader["ready_score"]
            .as_f64()
            .is_some_and(|score| score.is_finite() && score > 0.0)
        || !valid_checkpoint(reader)
        || reader["checkpoint_sha256"] != case["backup"]["sha256"]
        || reader["checkpoint_hex"]
            .as_str()
            .map(|hex| hex.len() as u64 / 2)
            != case["backup"]["bytes"].as_u64()
        || case["acknowledged_interruptions"] != 1
        || case["charged_attempts"] != 2
        || case["provider_calls"] != 0
        || [
            "unknown_observed_calls_preserved",
            "legacy_admission_replay",
            "native_retry_replay",
            "duplicate_completion_refused",
            "live_lease_blocks_clock_jump",
            "ready_hint_repaired",
            "retained_equality_read_expired",
        ]
        .iter()
        .any(|field| case[*field] != true)
    {
        return Err("G04 staged recovery did not prove the required owned-state outcomes".into());
    }
    Ok(())
}

pub(super) fn execute(root: &Path, records: &mut Vec<Value>) -> Result<Value> {
    let output = command(
        root,
        "cargo",
        &[
            "test",
            "--locked",
            "-p",
            "ssx-infra",
            "--test",
            "g04_staged",
            "g04_",
            "--",
            "--show-output",
            "--include-ignored",
            "--test-threads=1",
        ],
        records,
    )?;
    let tests: Vec<_> = output
        .lines()
        .filter(|line| line.starts_with("test ") && !line.starts_with("test result: "))
        .collect();
    if tests.len() != CASES.len()
        || !output
            .lines()
            .any(|line| line.starts_with("test result: ok. 2 passed; 0 failed; 0 ignored;"))
        || CASES
            .iter()
            .any(|(test, _)| !tests.contains(&format!("test {test} ... ok").as_str()))
    {
        return Err("G04 requires both completed staged rehearsal cases".into());
    }
    let mut cases = BTreeMap::new();
    for raw in output
        .lines()
        .filter_map(|line| line.strip_prefix("G04_STAGED "))
    {
        let value: Value = serde_json::from_str(raw).map_err(|error| error.to_string())?;
        let name = value["case"]
            .as_str()
            .ok_or("G04 staged case identity missing")?
            .to_owned();
        if cases.insert(name, value).is_some() {
            return Err("G04 duplicate staged case receipt".into());
        }
    }
    if cases.len() != CASES.len() || CASES.iter().any(|(_, name)| !cases.contains_key(*name)) {
        return Err("G04 staged case inventory differs".into());
    }
    validate_recovery(&cases[CASES[0].1])?;
    let admission = &cases[CASES[1].1];
    if admission["provider_calls"] != 0
        || admission["admission_limit"] != 32
        || [
            "recovered_original_membership",
            "original_record_and_mapping_unchanged",
            "admission_conflict_without_write",
            "admission_quota_without_write",
            "existing_replay_at_capacity",
        ]
        .iter()
        .any(|field| admission[*field] != true)
    {
        return Err("G04 staged admission recovery evidence differs".into());
    }
    Ok(json!({"role":"g04-executed-staged-rehearsal","cases":cases}))
}
