//! Scoped G04 private-store rehearsal and explicit remaining migration coverage.
use crate::{Result, command, load_json};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
};

mod final_state;
mod identity;
mod operator;
mod saved_events;
mod saved_workflows;
mod search_state;
mod staged;

const BASELINE: &str = "577973146b9c78c212dc6005a603156eb9cd65d7";
const LEGACY_SOURCE: &str = "slopsearx/research_store.py";
pub(super) const INCOMPLETE: &str =
    "G04 remains incomplete. Scoped private state rehearsals passed.";
const LEGACY_SCRIPT: &str =
    "crates/ssx-infra/src/valkey/scripts/research_idempotent_create_script.lua";
const CASES: [(&str, &str); 2] = [
    (
        "g04_research_snapshot_handoff_and_rollback",
        "research_snapshot_handoff_and_rollback",
    ),
    (
        "g04_refuses_unrepresentable_or_incomplete_rollback",
        "refuses_unrepresentable_or_incomplete_rollback",
    ),
];

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn legacy_pin(root: &Path, records: &mut Vec<Value>) -> Result<String> {
    let source = command(
        root,
        "git",
        &["show", &format!("{BASELINE}:{LEGACY_SOURCE}")],
        records,
    )?;
    let current = fs::read(root.join(LEGACY_SOURCE)).map_err(|error| error.to_string())?;
    if source.as_bytes() != current {
        return Err("G04 pinned legacy research admission source changed".into());
    }
    let marker = "_IDEMPOTENT_CREATE_SCRIPT = \"\"\"";
    let (_, tail) = source
        .split_once(marker)
        .ok_or("G04 legacy script missing")?;
    let (legacy, _) = tail
        .split_once("\"\"\"")
        .ok_or("G04 legacy script incomplete")?;
    let script = fs::read(root.join(LEGACY_SCRIPT)).map_err(|error| error.to_string())?;
    if legacy.as_bytes() != script {
        return Err("G04 fixture does not use the exact legacy admission script".into());
    }
    let source_sha = digest(&current);
    records.push(json!({
        "role":"g04-legacy-admission-source",
        "baseline":BASELINE,
        "python_source_sha256":source_sha,
        "lua_sha256":digest(&script),
    }));
    Ok(source_sha)
}

fn valkey_pin(root: &Path, records: &mut Vec<Value>) -> Result<()> {
    let path = env::var("SLOPSEARX_TEST_VALKEY_SERVER")
        .map_err(|_| "G04 requires an explicit pinned private Valkey executable")?;
    let path = Path::new(&path);
    if !path.is_absolute()
        || !fs::symlink_metadata(path)
            .map_err(|error| error.to_string())?
            .is_file()
    {
        return Err("G04 requires a regular absolute private Valkey executable".into());
    }
    let actual = digest(&fs::read(path).map_err(|error| error.to_string())?);
    if env::var("SLOPSEARX_TEST_VALKEY_SERVER_SHA256").as_deref() != Ok(actual.as_str()) {
        return Err("G04 private Valkey executable digest mismatch".into());
    }
    let version = command(
        root,
        path.to_str()
            .ok_or("G04 Valkey executable path is not UTF-8")?,
        &["--version"],
        records,
    )?;
    if !version.starts_with("Valkey server v=8.1.10 ") {
        return Err("G04 requires pinned Valkey 8.1.10".into());
    }
    records.push(json!({"role":"g04-private-valkey","version":version.trim(),"sha256":actual}));
    Ok(())
}

const STATE_OWNERS: [(&str, &str); 33] = [
    ("state.answer_cache", "F13"),
    ("state.canonical_search_cache", "F13"),
    ("state.engine_rate_window", "F10"),
    ("state.engine_stats", "O01"),
    ("state.oauth_access", "T04"),
    ("state.oauth_client", "T04"),
    ("state.oauth_client_file", "T07"),
    ("state.oauth_code", "T04"),
    ("state.oauth_refresh", "T04"),
    ("state.portal_audit", "T09"),
    ("state.portal_membership", "T09"),
    ("state.portal_mutation", "W10"),
    ("state.portal_oidc_transaction", "T09"),
    ("state.portal_rate_limit", "T09"),
    ("state.portal_session", "T09"),
    ("state.query_audit", "O01"),
    ("state.research_budget", "W01"),
    ("state.research_idempotency", "W01"),
    ("state.research_indexes", "W02"),
    ("state.research_job", "W01"),
    ("state.research_lease", "W02"),
    ("state.retrieval_receipt", "W07"),
    ("state.saved_definition", "W00"),
    ("state.saved_events", "W05"),
    ("state.saved_report_baseline", "W04"),
    ("state.saved_schedule_lease", "W04"),
    ("state.saved_tombstone", "W00"),
    ("state.snapshot", "F13"),
    ("state.staged_admission_index", "W11"),
    ("state.staged_lease_budget", "W11"),
    ("state.staged_record", "W11"),
    ("state.suggestion_cache", "F13"),
    ("state.upstream_cooldown", "F10"),
];

fn scope(root: &Path) -> Result<Value> {
    let expected = BTreeMap::from(STATE_OWNERS);
    let inventory = load_json(&root.join("docs/rust-rewrite/inventory/core-contracts.json"))?;
    let records = inventory["records"]
        .as_array()
        .ok_or("G04 missing F01 inventory")?;
    let mut rows = BTreeMap::new();
    for record in records {
        let Some(id) = record["id"].as_str().filter(|id| id.starts_with("state.")) else {
            continue;
        };
        let owner = record["owner"].as_str().ok_or("G04 missing state owner")?;
        if expected.get(id) != Some(&owner) {
            return Err(format!(
                "G04 state inventory needs reviewed reconciliation for {id}"
            ));
        }
        let disposition = match id {
            "state.retrieval_receipt" => Some("durable_fixture_read"),
            "state.canonical_search_cache" | "state.answer_cache" | "state.suggestion_cache" => {
                Some("derived_fixture_recompute")
            }
            "state.engine_rate_window" => Some("controlled_fixture_drain"),
            "state.upstream_cooldown" => Some("shared_fixture_expiry"),
            "state.oauth_access"
            | "state.oauth_client"
            | "state.oauth_code"
            | "state.oauth_refresh"
            | "state.portal_oidc_transaction"
            | "state.portal_session" => Some("exclusive_fixture_drain_reissue"),
            "state.portal_rate_limit" => Some("controlled_fixture_drain"),
            "state.portal_audit" | "state.query_audit" | "state.engine_stats" => {
                Some("preserved_fixture_evidence")
            }
            "state.portal_mutation" => Some("retained_fixture_replay_and_hold"),
            _ => None,
        };
        let stage = match id {
            "state.research_job"
            | "state.research_budget"
            | "state.research_indexes"
            | "state.research_lease"
            | "state.research_idempotency"
            | "state.snapshot"
            | "state.saved_events"
            | "state.saved_definition"
            | "state.saved_schedule_lease"
            | "state.saved_report_baseline"
            | "state.saved_tombstone"
            | "state.staged_record"
            | "state.staged_admission_index"
            | "state.staged_lease_budget" => "scoped_fixture_only",
            "state.oauth_client_file" | "state.portal_membership" => "separate_non_valkey_owner",
            _ if disposition.is_some() => "scoped_fixture_only",
            _ => "rehearsal_open",
        };
        let mut row = json!({"id":id,"owner":owner,"stage":stage});
        if let Some(disposition) = disposition {
            row["fixture_disposition"] = json!(disposition);
        }
        if rows.insert(id, row).is_some() {
            return Err(format!("duplicate G04 state record {id}"));
        }
    }
    if rows.len() != expected.len() {
        return Err("G04 state inventory needs reviewed reconciliation".into());
    }
    Ok(json!({
        "role":"g04-namespace-coverage",
        "completion":"incomplete",
        "state_records":rows.into_values().collect::<Vec<_>>(),
        "remaining":[
            "full representative authority, expiry and cross-index reconciliation",
            "operator coverage beyond the research and linked-snapshot profile, and full deployment restore rehearsal",
            "approved handling for legacy alias collisions and unresolved authority",
            "exclusive saved-workflow writer drain and same-ID admission safety with retained tombstones",
            "exact rollback image and exclusive writer recovery for retrieval receipts",
            "staged exclusive writer drain and reconciliation of unresolved external outcomes",
            "saved-event reverse readers from the exact rollback image and unsupported cursor projections",
            "approved OAuth reauthorization and browser relogin with exact rollback images and writer shutdown proof",
            "browser workflow pending outcome reconciliation and mixed-version admission fencing",
            "operator drain for legacy quota writers, unresolved bucket provenance and remaining quota evidence",
            "production observation reconciliation and exact cutover-time rollback image"
        ]
    }))
}

fn executed(stdout: &str) -> Result<Value> {
    let lines: Vec<_> = stdout
        .lines()
        .filter(|line| line.starts_with("test ") && !line.starts_with("test result:"))
        .collect();
    if lines.len() != CASES.len()
        || !stdout
            .lines()
            .any(|line| line.starts_with("test result: ok. 2 passed; 0 failed; 0 ignored;"))
    {
        return Err("G04 requires two completed scoped private-store cases".into());
    }
    let mut evidence = BTreeMap::new();
    for payload in stdout
        .lines()
        .filter_map(|line| line.strip_prefix("G04_REHEARSAL "))
    {
        let report: Value = serde_json::from_str(payload).map_err(|error| error.to_string())?;
        let case = report["case"]
            .as_str()
            .ok_or("G04 evidence missing case identity")?
            .to_owned();
        if evidence.insert(case, report).is_some() {
            return Err("G04 duplicate scoped evidence".into());
        }
    }
    if evidence.len() != CASES.len()
        || CASES.iter().any(|(test, id)| {
            !lines.contains(&format!("test {test} ... ok").as_str()) || !evidence.contains_key(*id)
        })
    {
        return Err("G04 missing scoped test or evidence".into());
    }
    let lifecycle = &evidence[CASES[0].1];
    let refusal = &evidence[CASES[1].1];
    let expiry = lifecycle["native_alias_expiry_ms"]
        .as_i64()
        .filter(|value| *value > 0);
    let inputs = &lifecycle["synthetic_reverse_reader_inputs"];
    if lifecycle["rollback"] != "legacy_admission_replayed"
        || expiry.is_none()
        || expiry != lifecycle["legacy_alias_expiry_ms"].as_i64()
        || lifecycle["unknown_attempt_preserved"] != true
        || lifecycle["charged_attempts"] != 2
        || lifecycle["legacy_duplicate_created"] != false
        || lifecycle["migration_restart_writes"] != 0
        || lifecycle["recent_members"] != 2
        || lifecycle["ready_members"] != 1
        || lifecycle["snapshot_retention_margin_ms"]
            .as_u64()
            .is_none_or(|margin| !(300_000..=301_000).contains(&margin))
        || lifecycle["provider_calls"] != 0
        || !valid_input(lifecycle, inputs, "job")
        || !valid_input(lifecycle, inputs, "snapshot")
        || !valid_input(lifecycle, inputs, "legacy_alias")
        || refusal["rollback"] != "refused"
        || refusal["legacy_publications"] != 0
        || refusal["provider_calls"] != 0
        || refusal["controls"]
            != json!([
                "legacy_conflict",
                "unbound_legacy_alias",
                "active_lease",
                "changed_absolute_expiry",
                "missing_native_alias",
                "delimiter_collision"
            ])
    {
        return Err("G04 private-store evidence did not demonstrate the required outcomes".into());
    }
    Ok(json!({"role":"g04-executed-research-rehearsal","cases":evidence}))
}

fn valid_input(report: &Value, records: &Value, name: &str) -> bool {
    records[name].as_str().is_some_and(|input| {
        !input.is_empty()
            && input.len() <= 1_048_576
            && report[format!("{name}_sha256")] == digest(input.as_bytes())
    })
}

fn require_fixture_temp_root() -> Result<()> {
    let configured = env::var_os("SLOPSEARX_TEST_TEMP_ROOT")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or("G04 requires an explicit absolute SLOPSEARX_TEST_TEMP_ROOT")?;
    let root = configured
        .canonicalize()
        .map_err(|error| error.to_string())?;
    if !root.is_dir() {
        return Err("G04 registered fixture temp root must be a directory".into());
    }
    #[cfg(target_os = "macos")]
    if !root.starts_with("/Volumes/tank01/magnus/rust-builds/slopsearx") {
        return Err("G04 registered fixture temp root must be on Tank".into());
    }
    // The pinned research fixture uses the OS temp root, so require an
    // explicit match before any child starts.
    let tmpdir = env::var_os("TMPDIR")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or("G04 requires an explicit absolute TMPDIR")?;
    if tmpdir.canonicalize().ok().as_ref() != Some(&root)
        || env::temp_dir().canonicalize().ok().as_ref() != Some(&root)
    {
        return Err("G04 TMPDIR must match SLOPSEARX_TEST_TEMP_ROOT".into());
    }
    Ok(())
}

pub(super) fn check(root: &Path, records: &mut Vec<Value>) -> Result<()> {
    require_fixture_temp_root()?;
    let legacy_sha = legacy_pin(root, records)?;
    valkey_pin(root, records)?;
    let census = scope(root)?;
    let saved_pins = saved_events::LegacyPins::capture(root, records)?;
    let staged_pins = staged::Pins::capture(root, records)?;
    let workflow_pins = saved_workflows::Pins::capture(root, records)?;
    let search_pins = search_state::Pins::capture(root, records)?;
    let identity_pins = identity::Pins::capture(root, records)?;
    let final_pins = final_state::Pins::capture(root, records)?;
    let operator_pins = operator::capture(root, records)?;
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
            "g04_",
            "--",
            "--show-output",
            "--include-ignored",
            "--test-threads=1",
        ],
        records,
    )?;
    let research = executed(&stdout)?;
    let saved = saved_events::execute(root, records)?;
    let staged = staged::execute(root, records)?;
    let workflows = saved_workflows::execute(root, records)?;
    let search = search_state::execute(root, records)?;
    let identity = identity::execute(root, records)?;
    let final_state = final_state::execute(root, records)?;
    let [operator, workflow_operator] = operator::execute(root, &operator_pins, records)?;
    let legacy = fs::read(root.join(LEGACY_SOURCE)).map_err(|error| error.to_string())?;
    if digest(&legacy) != legacy_sha {
        return Err("G04 legacy research source changed during the rehearsal".into());
    }
    saved_pins.revalidate(root)?;
    staged_pins.revalidate(root)?;
    workflow_pins.revalidate(root)?;
    search_pins.revalidate(root)?;
    identity_pins.revalidate(root)?;
    final_pins.revalidate(root)?;
    operator::revalidate(root, &operator_pins)?;
    crate::partial_evidence::defer_all(
        [
            census,
            research,
            saved,
            staged,
            workflows,
            search,
            identity,
            final_state,
            operator,
            workflow_operator,
        ],
        records,
    );
    Ok(())
}
