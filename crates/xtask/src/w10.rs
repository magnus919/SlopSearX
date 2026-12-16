//! Verify the protected workflow reads and actions.
use super::{Result, command};
use serde_json::{Value, json};
use std::path::Path;

const CASES: &[&str] = &[
    "w10_saved::compose::w10_staged_composition_keyboard_reaches_worker",
    "w10_saved::compose::w10_staged_composition_rechecks_authority_and_replays",
    "w10_saved::compose::w10_staged_composition_checks_witness_at_atomic_write",
    "w10_saved::compose::w10_staged_composition_denies_an_empty_authorized_plan",
    "w10_saved::w10_saved_protocol_transition_and_replay",
    "w10_saved::research::w10_research_keyboard_actions_reach_worker",
    "w10_saved::research::w10_research_actions_fence_replay_and_reauthorize",
    "w10_saved::research::w10_research_replay_rechecks_worker_drift",
    "w10_saved::research::w10_research_retry_form_requires_free_lease",
    "w10_saved::w10_saved_keyboard_browser_journey",
    "w10_saved::w10_saved_acknowledgement_fences_and_replays",
    "w10_saved::w10_saved_acknowledgement_replays_during_definition_grace",
    "w10_saved::w10_saved_acknowledgement_distinguishes_consumer_capacity",
    "w10_saved::index::w10_combined_index_cursor_evidence",
    "w10_saved::index::w10_research_retry_keeps_authorized_attempt_snapshots",
    "w10_saved::index::w10_fractional_cursors_and_renewed_research_ttl",
    "w10_saved::index::w10_event_inbox_continuation_is_readonly",
    "w10_saved::w10_native_workflow_policy_preserves_operator_flag_and_limit_grammar",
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
    records.push(
        json!({"role":"w10-protected-workflow-reads-and-actions", "completed_cases":CASES,
        "remaining":["final protected browser qualification"]}),
    );
    Ok(())
}
