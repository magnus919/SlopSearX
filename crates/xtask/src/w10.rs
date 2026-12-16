//! Verify the first saved-console slice. Further W10 families remain open.
use super::{Result, command};
use serde_json::{Value, json};
use std::path::Path;

const CASES: &[&str] = &[
    "w10_saved::w10_saved_protocol_transition_and_replay",
    "w10_saved::w10_saved_keyboard_browser_journey",
    "w10_saved::w10_saved_installed_listener_requires_opt_in_and_direct_tls",
];

pub(super) fn check(root: &Path, records: &mut Vec<Value>) -> Result<()> {
    let client = std::env::var_os("SLOPSEARX_W10_PLAYWRIGHT_MODULE")
        .ok_or("W10 requires the lock-matched playwright-core index.mjs")?;
    if !Path::new(&client).is_absolute() || !Path::new(&client).is_file() {
        return Err("the W10 playwright-core entry must be an existing absolute path".into());
    }
    command(
        root,
        "cargo",
        &[
            "build",
            "--locked",
            "-p",
            "ssx-http",
            "--example",
            "t03_fixture",
        ],
        records,
    )?;
    command(
        root,
        "cargo",
        &["build", "--locked", "-p", "ssx-server"],
        records,
    )?;
    let stdout = command(
        root,
        "cargo",
        &[
            "test",
            "--locked",
            "-p",
            "ssx-http",
            "--test",
            "t09",
            "--features",
            "w10-test",
            "w10_saved::",
            "--",
            "--include-ignored",
            "--nocapture",
        ],
        records,
    )?;
    for name in CASES {
        if stdout
            .lines()
            .filter(|line| *line == format!("test {name} ... ok"))
            .count()
            != 1
        {
            return Err(format!("W10 expected one passing execution of {name}"));
        }
    }
    records.push(json!({"role":"w10-saved-console-first-slice", "completed_cases":CASES,
        "remaining":["combined workflow index and cursors","research and dossier views/actions","saved event acknowledgement","staged composition","final protected browser qualification"]}));
    Ok(())
}
