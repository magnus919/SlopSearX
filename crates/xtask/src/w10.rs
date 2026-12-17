//! Verify the protected workflow reads and actions.
use super::{Result, command};
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::Path};

const CASES: &[&str] = &[
    "w10_saved::acceptance::w10_browser_recovery_and_stale_form",
    "w10_saved::acceptance::w10_machine_session_and_object_denial_matrix",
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
    crate::o05::REVOKED_SAVED_CASE,
    "w10_saved::index::w10_research_retry_keeps_authorized_attempt_snapshots",
    "w10_saved::index::w10_fractional_cursors_and_renewed_research_ttl",
    "w10_saved::index::w10_event_inbox_continuation_is_readonly",
    "w10_saved::w10_native_workflow_policy_preserves_operator_flag_and_limit_grammar",
    "w10_saved::w10_saved_installed_listener_requires_opt_in_and_direct_tls",
];

fn receipt_rows(stdout: &str, marker: &str) -> Result<Vec<Value>> {
    stdout
        .lines()
        .filter_map(|line| line.strip_prefix(marker))
        .map(|payload| serde_json::from_str(payload).map_err(|error| error.to_string()))
        .collect()
}

fn acceptance(stdout: &str) -> Result<(Vec<Value>, Value)> {
    let browser = receipt_rows(stdout, "W10_RECOVERY_RECEIPT ")?;
    let viewports = [(320, 640), (1280, 800)];
    if browser.len() != viewports.len()
        || viewports.iter().any(|(width, height)| {
            !browser.iter().any(|row| {
                row["viewport"] == json!({"width":width,"height":height})
                    && row["chromium"]
                        .as_str()
                        .is_some_and(|version| !version.is_empty())
                    && [
                        "browser_keyboard_submission",
                        "sign_in_recovery",
                        "expired_form_sign_in",
                        "form_policy_preserved",
                        "workspace_isolation",
                        "accessible_recovery_documents",
                    ]
                    .iter()
                    .all(|field| row[*field] == true)
                    && row["duplicate"] == 303
                    && row["forbidden"] == 403
                    && row["expired"] == 303
                    && row["logout"] == 303
            })
        })
    {
        return Err("W10 needs passing Chromium recovery receipts for both viewports".into());
    }
    let denial = receipt_rows(stdout, "W10_DENIAL_RECEIPT ")?;
    let [denial] = denial.as_slice() else {
        return Err("W10 needs one machine and denial timing receipt".into());
    };
    let expected: BTreeSet<_> = ["text/html", "application/json"]
        .into_iter()
        .flat_map(|accept| {
            [
                "unknown",
                "foreign",
                "expired",
                "current-policy-denied",
                "credential-unavailable",
                "malformed-retained-record",
            ]
            .into_iter()
            .flat_map(move |class| (1..=3).map(move |round| (accept, class, round)))
        })
        .collect();
    let samples = denial["samples"]
        .as_array()
        .ok_or("W10 timing samples missing")?;
    let actual = samples
        .iter()
        .map(|row| {
            let accept = row["accept"]
                .as_str()
                .ok_or("W10 missing timing representation")?;
            let class = row["class"].as_str().ok_or("W10 missing timing class")?;
            let round = row["round"].as_u64().ok_or("W10 missing timing round")?;
            if row["elapsed_us"]
                .as_u64()
                .is_none_or(|elapsed| elapsed >= 2_000_000)
            {
                return Err("W10 object denial exceeds the local fixture bound");
            }
            Ok((accept, class, round))
        })
        .collect::<std::result::Result<BTreeSet<_>, &str>>()?;
    if denial["fixture_bound_ms"] != 2000
        || denial["identical_per_accept"] != true
        || denial["expired_html_redirect"] != 303
        || denial["machine_recovery"]
            != json!({"unauthenticated":401,"workspace_required":409,"after_switch":404,"expired_form":401})
        || samples.len() != expected.len()
        || actual != expected
    {
        return Err("W10 denial timing and machine recovery inventories differ".into());
    }
    Ok((browser, denial.clone()))
}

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
    let (browser_recovery, denial_timing) = acceptance(&stdout)?;
    records.push(json!({
        "role":"w10-protected-workflow-acceptance",
        "completed_cases":CASES,
        "browser_recovery":browser_recovery,
        "denial_timing":denial_timing,
        "remaining":["independent review of exact hosted acceptance evidence"],
    }));
    Ok(())
}
