use crate::{Result, command};
use serde_json::{Value, json};
use std::path::Path;

pub(crate) const REPLAY_SCOPE: &str = "offline coverage engine replay slice: four native adapters, ordered consumption, classified failures, unmatched request denial and bundle integrity; acquisition, selector and frozen-pool qualification remain open";

const REQUIRED_TESTS: [&str; 2] = [
    "native_replay_command_uses_pinned_responses_and_reports_each_dispatch",
    "native_replay_preserves_classified_failures_and_denies_unmatched_requests",
];

pub(crate) fn check(root: &Path, records: &mut Vec<Value>) -> Result<()> {
    let stdout = command(
        root,
        "cargo",
        &[
            "test",
            "--locked",
            "--offline",
            "-p",
            "ssx-infra",
            "--test",
            "coverage_engine_replay",
        ],
        records,
    )?;
    verify_replay_tests(&stdout, records)
}

pub(crate) fn verify_replay_tests(stdout: &str, records: &mut Vec<Value>) -> Result<()> {
    for name in REQUIRED_TESTS {
        let passed = format!("test {name} ... ok");
        if stdout.lines().filter(|line| *line == passed).count() != 1 {
            return Err(format!("missing or duplicate O07 replay test pass: {name}"));
        }
    }
    records.push(json!({
        "O07_replay": {
            "scope": REPLAY_SCOPE,
            "completed_tests": REQUIRED_TESTS,
        },
    }));
    Ok(())
}
