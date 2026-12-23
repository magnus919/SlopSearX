//! Source-bound native evaluation subset and fail-closed O08 acceptance entrypoint.
use crate::{Result, command, load_json, source_snapshot, write_evidence};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};

const LEDGER: &str = "docs/rust-rewrite/o08/tool-dispositions.json";
const ORIGINAL: &str = "docs/rust-rewrite/inventory/o03-active-tooling.json";
const REQUIRED_TESTS: &[&str] = &[
    "evaluation::bootstrap::tests::exp077_sampling_and_quantiles_match_the_original_choices_recipe",
    "evaluation::materials::tests::all_eight_method_locks_and_documented_differences_are_exact",
    "evaluation::oracle::native_calculator_matches_original_independent_gates_and_missing_failure_controls",
    "evaluation::oracle::original_v2_finalization_is_byte_bound_and_exact_deadline_is_refused",
    "evaluation::invocation::tests::native_preassessment_placeholder_cannot_promote_closed_outputs",
    "evaluation::scores::tests::intermediate_ndcg_matches_original_nonideal_orders",
    "linux::stage_controller::settlement::tests::confirmed_failure_and_missing_acknowledgment_keep_distinct_accounting",
];
const PROTECTED_TEST: &str =
    "positive::evaluation::signed_evaluation_and_finalization_match_original_oracle_in_isolation";
const FROZEN_VERIFICATION_LIMIT: u64 = 12_000_000;

fn dispositions(root: &Path) -> Result<Vec<Value>> {
    let original = load_json(&root.join(ORIGINAL))?;
    let expected = original["scripts"]
        .as_array()
        .ok_or("original O03 inventory invalid")?
        .iter()
        .filter(|row| row["owner"] == "O08")
        .map(|row| {
            Ok((
                row["path"].as_str().ok_or("original O08 path missing")?,
                row["source_blob"]
                    .as_str()
                    .ok_or("original O08 blob missing")?,
            ))
        })
        .collect::<Result<BTreeMap<_, _>>>()?;
    let ledger = load_json(&root.join(LEDGER))?;
    let rows = ledger["rows"].as_array().ok_or("O08 dispositions absent")?;
    if expected.len() != 21
        || rows.len() != expected.len()
        || ledger["schema"] != "slopsearx-o08-tool-disposition/1"
        || ledger["original_inventory"] != ORIGINAL
        || ledger["original_inventory_active_rows"] != 21
        || ledger["retirement_authorized"] != false
    {
        return Err("O08 tooling inventory or retirement boundary mismatch".into());
    }
    let mut seen = BTreeSet::new();
    let mut unresolved = Vec::new();
    for row in rows {
        let path = row["legacy_path"]
            .as_str()
            .ok_or("O08 legacy path missing")?;
        if !seen.insert(path)
            || !expected
                .get(path)
                .is_some_and(|pin| row["original_blob"] == *pin)
        {
            return Err("O08 disposition duplicates or omits a pinned original script".into());
        }
        match row["status"].as_str() {
            Some("qualified")
                if row["native_evidence"]
                    .as_str()
                    .is_some_and(|evidence| !evidence.is_empty())
                    && row["remaining"] == "" => {}
            Some("partial" | "unresolved")
                if row["remaining"].as_str().is_some_and(|gap| !gap.is_empty()) =>
            {
                unresolved.push(row.clone())
            }
            _ => return Err("O08 disposition lacks explicit evidence or remaining work".into()),
        }
    }
    Ok(unresolved)
}

fn read_file(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let before = fs::symlink_metadata(path)
        .map_err(|_| format!("missing O08 protected evidence {}", path.display()))?;
    if !before.is_file() || before.len() == 0 || before.len() > limit {
        return Err("O08 protected evidence is not a bounded regular file".into());
    }
    let mut raw = Vec::new();
    File::open(path)
        .map_err(|error| error.to_string())?
        .take(limit + 1)
        .read_to_end(&mut raw)
        .map_err(|error| error.to_string())?;
    if raw.len() as u64 != before.len() {
        return Err("O08 protected evidence changed while reading".into());
    }
    Ok(raw)
}

fn read_json(path: &Path, limit: u64) -> Result<Value> {
    serde_json::from_slice(&read_file(path, limit)?)
        .map_err(|error| format!("{}: {error}", path.display()))
}

fn exact_pass(output: &str, name: &str) -> Result<()> {
    let expected = format!("test {name} ... ok");
    if output.lines().filter(|line| *line == expected).count() != 1 {
        return Err(format!("missing or duplicate O08 execution: {name}"));
    }
    Ok(())
}

fn sha256_value(value: &Value) -> bool {
    value.as_str().is_some_and(|pin| {
        pin.len() == 64
            && pin
                .bytes()
                .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
    })
}

fn protected(
    root: &Path,
    directory: &Path,
    o07_path: &Path,
    source: &str,
    files: &[Value],
) -> Result<Value> {
    let o07 = read_json(o07_path, 16_000_000)?;
    if o07["schema_version"] != 1
        || o07["plan_id"] != "O07"
        || o07["status"] != "passed"
        || o07["source"]["head"] != source
        || o07["source"]["working_tree"] != ""
        || o07["source"]["files"] != json!(files)
    {
        return Err("O08 requires exact same-source O07 executable evidence".into());
    }
    let observed = super::o07::verify_linux_receipt_targets(root, &o07)?;
    let selection = read_json(
        &directory.join("O08-selector-evidence/summary.json"),
        64 * 1024,
    )?;
    if selection["schema"] != "slopsearx-o08-selector-proof/1"
        || selection["source_revision"] != source
        || !sha256_value(&selection["wire_before_sha256"])
        || !sha256_value(&selection["binary_sha256"])
        || selection["wire_before_sha256"] != selection["wire_after_sha256"]
        || selection["issuer_authenticated"] != false
        || selection["production_authority"] != false
        || [
            "accepted",
            "rejected",
            "inconclusive",
            "corrupt_pin_refused",
            "substituted_output_refused_after_rehash",
            "private_network_verified",
            "writable_operator_mount_refused",
            "substituted_operator_digest_refused",
        ]
        .iter()
        .any(|field| selection[*field] != true)
    {
        return Err("O08 selector dispositions or source join are incomplete".into());
    }
    let mut accounting = Vec::new();
    for (directory_name, outcome) in [
        ("complete", "accepted"),
        ("o08-known-failure", "failure"),
        ("o08-unresolved", "outcome_unknown"),
    ] {
        let prefix = directory.join(format!("live-profile-1-{directory_name}/O08-acquisition"));
        let verification = read_json(&prefix.join("verification.json"), 12_000_000)?;
        let controls = read_json(&prefix.join("controls.json"), 64 * 1024)?;
        let counters = &verification["runtime"]["accounting"];
        let read = |name: &str| {
            counters[name]
                .as_u64()
                .ok_or("O08 acquisition counter unavailable")
        };
        let (reserved, dispatched, released, settled, unresolved) = (
            read("requests_reserved")?,
            read("requests_dispatched")?,
            read("requests_released")?,
            read("requests_settled")?,
            read("requests_unresolved")?,
        );
        let mode = &controls["permission_readback"];
        if verification["schema"] != "slopsearx-o08-native-acquisition-verification/1"
            || verification["runtime"]["source"]["git_commit"] != source
            || verification["runtime"]["binary"]["sha256"] != selection["binary_sha256"]
            || verification["runtime"]["outcome"] != outcome
            || verification["qualification"]["outcome"] != outcome
            || verification["issuer_authenticated"] != true
            || verification["production_authority"] != false
            || reserved != 53
            || dispatched.checked_add(released) != Some(reserved)
            || settled.checked_add(unresolved) != Some(dispatched)
            || (outcome == "outcome_unknown"
                && (unresolved == 0 || counters["actual_cost"]["status"] != "unknown"))
            || (outcome != "outcome_unknown"
                && (unresolved != 0
                    || counters["actual_cost"] != json!({"status":"known","microusd":0})))
            || mode["requested"] != 0o4600
            || mode["path_mode"] != 0o4600
            || mode["fd_mode"] != 0o4600
            || mode["result"] != "rejected"
            || [
                "invalid_signature_refused",
                "expired_reservation_refused",
                "unenforceable_cap_refused",
                "substituted_permit_refused",
                "single_use_refusal",
                "same_stage_new_reservation_refused",
                "missing_archive_refused",
                "resigned_substituted_peer_request_refused",
            ]
            .iter()
            .any(|name| controls[*name] != true)
            || (outcome == "accepted"
                && [
                    "rehashed_native_request_refused",
                    "normalized_equivalent_raw_target_refused",
                    "empty_trace_with_dispatch_refused",
                    "missing_trace_refused",
                ]
                .iter()
                .any(|name| controls[*name] != true))
        {
            return Err(format!(
                "O08 protected acquisition case is incomplete or substituted: {outcome}"
            ));
        }
        accounting.push(json!({"outcome":outcome,"counters":counters,"permission_control":mode}));
    }
    let protected_log = String::from_utf8(read_file(&directory.join("test.log"), 2_000_000)?)
        .map_err(|_| "protected test log is not UTF-8")?;
    exact_pass(&protected_log, PROTECTED_TEST)?;
    let sealed_zero =
        String::from_utf8(read_file(&directory.join("O08-sealed-zero.log"), 256_000)?)
            .map_err(|_| "sealed zero log is not UTF-8")?;
    exact_pass(
        &sealed_zero,
        "linux::acquisition::accounting::tests::sealed_zero_dispatch_distinguishes_empty_from_missing_private_payload",
    )?;
    let retained_publication = read_file(&directory.join("O08-retained-publication.log"), 256_000)?;
    exact_pass(
        std::str::from_utf8(&retained_publication)
            .map_err(|_| "retained publication log is not UTF-8")?,
        "custody::tests::exact_retained_publication_does_not_need_a_staging_file",
    )?;
    let evaluation = read_json(&directory.join("O08-evaluation-cases.json"), 64 * 1024)?;
    if evaluation["schema"] != "slopsearx-o08-synthetic-evaluation-proof/1"
        || evaluation["source_revision"] != source
        || evaluation["binary_sha256"] != selection["binary_sha256"]
        || evaluation["status"] != "passed"
        || evaluation["production_authority"] != false
        || [
            "all_nine_gates_recomputed",
            "known_failure",
            "unknown_observation",
            "independent_closeout",
            "exact_deadline_refused",
            "substituted_origin_refused",
            "placeholder_refused",
            "shortened_facets_refused",
            "retained_native_refused",
            "substituted_native_projection_refused",
            "non_loopback_ipv4_denied",
            "non_loopback_ipv6_denied",
        ]
        .iter()
        .any(|name| evaluation[*name] != true)
    {
        return Err(
            "O08 independent native evaluation and closeout proof missing exact case evidence"
                .into(),
        );
    }
    exact_pass(
        &protected_log,
        "positive::shipped_operator_executes_complete_registered_stage_with_synthetic_peers",
    )?;
    let profile2_dir = directory.join("O08-native-profile2");
    let profile2 = read_json(&profile2_dir.join("verification.json"), 64 * 1024)?;
    let projection_raw = read_file(
        &profile2_dir.join("retained-projection.json"),
        2 * 1024 * 1024,
    )?;
    let execution_raw = read_file(&profile2_dir.join("evaluation.json"), 2 * 1024 * 1024)?;
    let projection: Value = serde_json::from_slice(&projection_raw)
        .map_err(|_| "profile-2 retained projection JSON invalid")?;
    let execution: Value =
        serde_json::from_slice(&execution_raw).map_err(|_| "profile-2 evaluation JSON invalid")?;
    if profile2["schema"] != "slopsearx-o08-native-profile2-proof/1"
        || profile2["source_revision"] != source
        || profile2["binary_sha256"] != selection["binary_sha256"]
        || !sha256_value(&profile2["wire_before_sha256"])
        || profile2["wire_before_sha256"] != profile2["wire_after_sha256"]
        || profile2["resource_settlement"] != "not-established"
        || profile2["projection_sha256"] != super::o07::sha256_hex(&projection_raw)
        || profile2["evaluation_sha256"] != super::o07::sha256_hex(&execution_raw)
        || projection["source_revision"] != source
        || projection["stage_uuid"] != profile2["stage_uuid"]
        || projection["executable_sha256"] != selection["binary_sha256"]
        || projection["provider_requests"].as_u64() != Some(0)
        || projection["tasks"].as_array().map(Vec::len) != Some(8)
        || projection["answers"].as_array().map(Vec::len) != Some(16)
        || execution["source_revision"] != source
        || execution["stage_uuid"] != profile2["stage_uuid"]
        || execution["binary_sha256"] != selection["binary_sha256"]
        || execution["issuer_authenticated"].as_bool() != Some(true)
        || execution["production_authority"].as_bool() != Some(false)
        || execution["retained_execution"]["provider_requests"].as_u64() != Some(0)
        || execution["retained_execution"]["projection_sha256"] != profile2["projection_sha256"]
        || execution["retained_execution"]["native_resource_settlement"] != "not-established"
        || execution["gate_receipt"]["gates"].get("resource_and_terminal_guards")
            != Some(&Value::Null)
        || execution["gate_receipt"]["gates"]["reference_A_ranking"].as_bool() != Some(false)
        || execution["gate_receipt"]["gates"]["reference_B_ranking"].as_bool() != Some(false)
        || [
            "changed_order_refused",
            "shortened_scope_refused",
            "switched_grader_authority_refused",
            "resigned_swapped_answer_refused",
        ]
        .iter()
        .any(|name| profile2[*name].as_bool() != Some(true))
    {
        return Err(
            "O08 retained profile-2 proof incomplete or inconsistent with the exact run".into(),
        );
    }
    let frozen_dir = directory.join("O08-frozen-settlement");
    let frozen = read_json(&frozen_dir.join("proof.json"), 64 * 1024)?;
    let verification_raw = read_file(&frozen_dir.join("verified.json"), FROZEN_VERIFICATION_LIMIT)?;
    let verification: Value = serde_json::from_slice(&verification_raw)
        .map_err(|_| "O08 frozen-stage settlement verification JSON invalid")?;
    let requests = &verification["requests"];
    let dispatched = requests["dispatched"]
        .as_u64()
        .ok_or("O08 frozen-stage dispatch accounting missing")?;
    let reserved = requests["reserved"]
        .as_u64()
        .ok_or("O08 frozen-stage reservation count missing")?;
    let released = requests["released"]
        .as_u64()
        .ok_or("O08 frozen-stage release accounting missing")?;
    if frozen["schema"] != "slopsearx-o08-frozen-settlement-proof/1"
        || frozen["status"] != "passed"
        || frozen["source_revision"] != source
        || frozen["binary_sha256"] != selection["binary_sha256"]
        || !sha256_value(&frozen["wire_before_sha256"])
        || frozen["wire_before_sha256"] != frozen["wire_after_sha256"]
        || frozen["verified_sha256"] != super::o07::sha256_hex(&verification_raw)
        || frozen["authority_created"] != false
        || frozen["production_authority"] != false
        || [
            "one_shot_replay_refused",
            "substituted_request_refused",
            "unknown_wire_refused",
            "reordered_wire_refused",
            "missing_terminal_refused",
        ]
        .iter()
        .any(|name| frozen[*name] != true)
        || verification["schema"] != "slopsearx-o08-frozen-stage-verification/1"
        || verification["source_revision"] != source
        || verification["stage_uuid"] != profile2["stage_uuid"]
        || verification["executed_image_sha256"] != selection["binary_sha256"]
        || verification["outcome"] != "accepted"
        || verification["runtime"]["outcome"] != "accepted"
        || verification["qualification"]["outcome"] != "accepted"
        || verification["production_authority"] != false
        || verification["actual_cost"] != json!({"status":"known","microusd":0})
        || reserved != 751
        || dispatched == 0
        || frozen["request_count"] != dispatched
        || dispatched.checked_add(released) != Some(reserved)
        || requests["settled"] != dispatched
        || requests["unresolved"] != 0
    {
        return Err("O08 measured frozen-stage settlement proof incomplete or inconsistent".into());
    }
    let mut frozen_failure_cases = Vec::new();
    for (case, outcome, unresolved) in [
        ("health-failure", "failure", 0_u64),
        ("health-no-ack", "outcome_unknown", 1_u64),
    ] {
        let case_dir = frozen_dir.join(case);
        let bytes = read_file(&case_dir.join("verified.json"), FROZEN_VERIFICATION_LIMIT)?;
        let receipt: Value = serde_json::from_slice(&bytes)
            .map_err(|_| "O08 frozen health-stop verification JSON invalid")?;
        let requests = &receipt["requests"];
        let dispatched = requests["dispatched"]
            .as_u64()
            .ok_or("O08 health-stop dispatch accounting absent")?;
        let released = requests["released"]
            .as_u64()
            .ok_or("O08 health-stop released accounting absent")?;
        let settled = requests["settled"]
            .as_u64()
            .ok_or("O08 health-stop settlement accounting absent")?;
        if receipt["source_revision"] != source
            || receipt["executed_image_sha256"] != selection["binary_sha256"]
            || receipt["production_authority"] != false
            || receipt["qualification"]["outcome"] != outcome
            || receipt["runtime"]["outcome"] != outcome
            || receipt["runtime_outcome"] != outcome
            || requests["reserved"] != reserved
            || requests["unresolved"] != unresolved
            || !(1..751).contains(&dispatched)
            || settled.checked_add(unresolved) != Some(dispatched)
            || released.checked_add(dispatched) != Some(reserved)
            || (unresolved == 0
                && (receipt["failures"][0]["http_status"] != 503
                    || receipt["actual_cost"]["status"] != "known"))
            || (unresolved != 0
                && (receipt["actual_cost"]["status"] != "unknown"
                    || receipt["failures"] != json!([])))
        {
            return Err(format!(
                "O08 known-failure and unresolved frozen health-stop proof differs: {case}"
            ));
        }
        frozen_failure_cases.push(json!({"case":case,"outcome":outcome,"requests":requests,"sha256":super::o07::sha256_hex(&bytes)}));
    }
    Ok(
        json!({"evaluation":evaluation,"native_profile2":profile2,"acquisition_cases":accounting,
        "frozen_stage_settlement":frozen,"frozen_stage_failure_cases":frozen_failure_cases,
        "retained_publication_log_sha256":super::o07::sha256_hex(&retained_publication),
        "o07_target_counts":observed,"selector_binary_sha256":selection["binary_sha256"]}),
    )
}

pub(super) fn cli(args: &[String]) -> Result<()> {
    let mut args = args.iter();
    let mut subset = false;
    let mut values = BTreeMap::new();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--evaluation-only" if !subset=>subset=true,
            "--output"|"--evidence"|"--o07-receipt"=>{
                let value=args.next().ok_or("missing O08 option value")?;
                if values.insert(arg.as_str(),Path::new(value)).is_some() { return Err("duplicate O08 option".into()) }
            }
            _=>return Err("usage: cargo xtask check O08 [--evaluation-only --evidence DIRECTORY --o07-receipt PATH] [--output PATH]".into()),
        }
    }
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .map_err(|error| error.to_string())?;
    let mut records = Vec::new();
    let mut identity = Vec::new();
    let head = command(&root, "git", &["rev-parse", "HEAD"], &mut identity)?;
    let porcelain = command(
        &root,
        "git",
        &["status", "--porcelain=v1", "--untracked-files=all"],
        &mut identity,
    )?;
    let files = source_snapshot(&root, &mut identity)?;
    let mut unresolved = Vec::new();
    let result = (|| {
        if !porcelain.is_empty() {
            return Err("O08 requires a clean tracked source checkout".into());
        }
        unresolved = dispositions(&root)?;
        let toolchain = command(&root, "rustc", &["--version", "--verbose"], &mut identity)?;
        crate::check_toolchain(&root, &toolchain)?;
        let proof = values
            .get("--evidence")
            .ok_or("O08 protected execution evidence is missing")?;
        let o07 = values
            .get("--o07-receipt")
            .ok_or("O08 exact O07 evidence receipt is missing")?;
        let output = command(
            &root,
            "cargo",
            &[
                "test",
                "--locked",
                "--offline",
                "-p",
                "ssx-infra",
                "--bin",
                "ssx-coverage-evidence",
            ],
            &mut records,
        )?;
        for name in REQUIRED_TESTS {
            exact_pass(&output, name)?;
        }
        records.push(protected(&root, proof, o07, head.trim(), &files)?);
        if command(&root, "git", &["rev-parse", "HEAD"], &mut identity)? != head
            || !command(
                &root,
                "git",
                &["status", "--porcelain=v1", "--untracked-files=all"],
                &mut identity,
            )?
            .is_empty()
            || source_snapshot(&root, &mut identity)? != files
        {
            return Err("O08 source changed during native qualification".into());
        }
        if !subset && !unresolved.is_empty() {
            return Err(format!(
                "full O08 acceptance remains incomplete: {} tooling dispositions are unresolved",
                unresolved.len()
            ));
        }
        Ok::<_, String>(())
    })();
    let report = json!({"schema_version":1,"plan_id":"O08",
        "status":if result.is_ok() {if subset {"evaluation-passed"}else{"passed"}} else {"failed"},
        "acceptance_complete":result.is_ok()&&!subset&&unresolved.is_empty(),
        "scope":"frozen native evaluation, historical closeout readback, and independent synthetic acquisition, selector and frozen-stage settlement evidence",
        "source":{"head":head.trim(),"working_tree":porcelain,"files":files},"identity_commands":identity,
        "commands":records,"unresolved_dispositions":unresolved,"error":result.as_ref().err()});
    if let Some(output) = values.get("--output") {
        write_evidence(&root, output, &report)?;
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&report).map_err(|error| error.to_string())?
    );
    result
}
