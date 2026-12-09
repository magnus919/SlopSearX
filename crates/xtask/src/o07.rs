use crate::{Result, command, source_snapshot, write_evidence};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const REPLAY_SCOPE: &str = "offline coverage engine replay slice: four native adapters, ordered consumption, classified failures, unmatched request denial and bundle integrity; acquisition, selector and frozen-pool qualification remain open";

const REQUIRED_TESTS: [&str; 2] = [
    "native_replay_command_uses_pinned_responses_and_reports_each_dispatch",
    "native_replay_preserves_classified_failures_and_denies_unmatched_requests",
];

fn check(root: &Path, records: &mut Vec<Value>) -> Result<()> {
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

fn verify_replay_tests(stdout: &str, records: &mut Vec<Value>) -> Result<()> {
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

pub(super) fn cli(args: &[String]) -> Result<()> {
    let output = match args {
        [] => None,
        [flag, path] if flag == "--output" => Some(Path::new(path)),
        _ => return Err("usage: cargo xtask check O07 [--output PATH]".into()),
    };
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .map_err(|error| error.to_string())?;

    let mut identity_commands = Vec::new();
    let head = command(&root, "git", &["rev-parse", "HEAD"], &mut identity_commands)?;
    let tree = command(
        &root,
        "git",
        &["status", "--porcelain=v1", "--untracked-files=all"],
        &mut identity_commands,
    )?;
    let files = source_snapshot(&root, &mut identity_commands)?;
    let toolchain = command(
        &root,
        "rustc",
        &["--version", "--verbose"],
        &mut identity_commands,
    )?;
    let mut commands = Vec::new();
    let result = (|| {
        if !tree.is_empty() {
            return Err("O07 replay qualification requires a clean checkout".into());
        }
        check(&root, &mut commands)?;
        let after = command(&root, "git", &["rev-parse", "HEAD"], &mut identity_commands)?;
        let status_after = command(
            &root,
            "git",
            &["status", "--porcelain=v1", "--untracked-files=all"],
            &mut identity_commands,
        )?;
        if after != head
            || !status_after.is_empty()
            || source_snapshot(&root, &mut identity_commands)? != files
        {
            return Err("O07 replay qualification source changed during execution".into());
        }
        Ok::<_, String>(())
    })();
    let evidence = json!({
        "schema_version": 1,
        "plan_id": "O07",
        "status": if result.is_ok() { "passed" } else { "failed" },
        "scope": REPLAY_SCOPE,
        "source": {"head": head.trim(), "working_tree": tree, "files": files},
        "toolchain": toolchain,
        "identity_commands": identity_commands,
        "commands": commands,
        "error": result.as_ref().err(),
    });
    if let Some(path) = output {
        write_evidence(&root, path, &evidence)?;
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&evidence).map_err(|error| error.to_string())?
    );
    result
}
