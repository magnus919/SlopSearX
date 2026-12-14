use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

const LEDGER: &str =
    include_str!("../../../docs/rust-rewrite/o07/o07-command-evidence-ledger.json");
const O03: &str = include_str!("../../../docs/rust-rewrite/inventory/o03-active-tooling.json");
const O07_GATE: &str = include_str!("../../xtask/src/o07.rs");
const DRIVER_SOURCE: &str = include_str!("../src/bin/ssx-coverage-replay/main.rs");
const ROOT: &str = env!("CARGO_MANIFEST_DIR");

fn object_keys(value: &Value, expected: &[&str], label: &str) -> Result<(), String> {
    let object = value
        .as_object()
        .ok_or_else(|| format!("{label}-not-object"))?;
    let actual: BTreeSet<_> = object.keys().map(String::as_str).collect();
    let expected: BTreeSet<_> = expected.iter().copied().collect();
    if actual != expected {
        return Err(format!("{label}-field-inventory"));
    }
    Ok(())
}

fn string<'a>(value: &'a Value, label: &str) -> Result<&'a str, String> {
    value.as_str().ok_or_else(|| format!("{label}-not-string"))
}

fn validate(
    ledger: &Value,
    inventory: &Value,
    help: &str,
    driver_source: &str,
    o07_source: &str,
) -> Result<(), String> {
    object_keys(
        ledger,
        &[
            "schema",
            "source_inventory",
            "inventory_semantics",
            "baseline_revision",
            "owner",
            "entry_count",
            "python_retirement_accepted",
            "o08_accepted",
            "entries",
        ],
        "ledger",
    )?;
    if ledger["schema"] != "slopsearx-o07-command-evidence-ledger/1"
        || ledger["source_inventory"] != "docs/rust-rewrite/inventory/o03-active-tooling.json"
        || ledger["owner"] != "O07"
        || ledger["entry_count"] != 20
        || ledger["python_retirement_accepted"] != false
        || ledger["o08_accepted"] != false
    {
        return Err("ledger-scope-invalid".into());
    }
    let expected: BTreeMap<_, _> = inventory["scripts"]
        .as_array()
        .ok_or("o03-scripts-not-array")?
        .iter()
        .filter(|row| row["owner"] == "O07")
        .map(|row| (row["path"].as_str().unwrap_or_default().to_owned(), row))
        .collect();
    if expected.len() != 20 {
        return Err("o03-o07-owner-inventory-invalid".into());
    }
    let entries = ledger["entries"]
        .as_array()
        .ok_or("ledger-entries-not-array")?;
    if entries.len() != 20 {
        return Err("ledger-entry-count-invalid".into());
    }
    let mut seen = BTreeSet::new();
    for entry in entries {
        object_keys(
            entry,
            &[
                "legacy_path",
                "legacy_source_blob",
                "legacy_entrypoint_kind",
                "legacy_current_entrypoint",
                "legacy_symbols",
                "completion_claim",
                "native_surfaces",
                "required_o07_tests",
                "parity_boundary",
                "residual_gaps",
                "python_retirement_accepted",
                "o08_accepted",
            ],
            "entry",
        )?;
        let path = string(&entry["legacy_path"], "legacy-path")?;
        if !seen.insert(path.to_owned()) {
            return Err("duplicate-o07-script-row".into());
        }
        let frozen = expected.get(path).ok_or("unknown-o07-script-row")?;
        if entry["legacy_source_blob"] != frozen["source_blob"]
            || entry["legacy_entrypoint_kind"] != frozen["entrypoint_kind"]
            || entry["legacy_current_entrypoint"] != frozen["current_entrypoint"]
        {
            return Err("frozen-o03-row-drift".into());
        }
        let legacy_names: BTreeSet<String> = frozen["entrypoint_functions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .chain(
                frozen["api_signatures"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|row| row["name"].as_str()),
            )
            .map(str::to_owned)
            .collect();
        let symbols = entry["legacy_symbols"]
            .as_array()
            .ok_or("legacy-symbols-not-array")?;
        if symbols.is_empty()
            || symbols
                .iter()
                .any(|symbol| !legacy_names.contains(symbol.as_str().unwrap_or_default()))
        {
            return Err("legacy-api-link-invalid".into());
        }
        let status = string(&entry["completion_claim"], "completion-claim")?;
        let expected_parity = match status {
            "documented_native_successor" => "native-fixture-no-cross-language-golden",
            "exact_replay_fixture" => "independent-golden-fixture",
            "partial_native_subset" => "tested-subset-only",
            "no_native_successor" => "none",
            _ => return Err("unsupported-completion-claim".into()),
        };
        if entry["parity_boundary"] != expected_parity
            || entry["python_retirement_accepted"] != false
            || entry["o08_accepted"] != false
        {
            return Err("completion-boundary-overclaim".into());
        }
        let surfaces = entry["native_surfaces"]
            .as_array()
            .ok_or("native-surfaces-not-array")?;
        if status == "no_native_successor" && !surfaces.is_empty() {
            return Err("unported-row-has-native-surface".into());
        }
        let native_root = PathBuf::from(ROOT).join("../..");
        let mut native_commands = BTreeSet::new();
        for surface in surfaces {
            object_keys(
                surface,
                &[
                    "kind",
                    "executable",
                    "command",
                    "argument_contract",
                    "help_line",
                    "platform",
                    "components",
                ],
                "native-surface",
            )?;
            if surface["kind"] != "cli"
                || surface["executable"] != "ssx-coverage-replay"
                || !matches!(surface["platform"].as_str(), Some("any" | "unix" | "linux"))
            {
                return Err("native-cli-contract-invalid".into());
            }
            let command = string(&surface["command"], "native-command")?;
            if !native_commands.insert(command) {
                return Err("duplicate-native-command-link".into());
            }
            let help_line = string(&surface["help_line"], "native-help-line")?;
            let expected_prefix = format!("ssx-coverage-replay {command}");
            if !help_line.starts_with(&expected_prefix) {
                return Err("native-help-contract-command-mismatch".into());
            }
            let actual_arguments = help_line
                .strip_prefix(&expected_prefix)
                .ok_or("native-help-contract-command-mismatch")?
                .trim();
            if surface["argument_contract"] != actual_arguments {
                return Err("native-command-arguments-drift".into());
            }
            let normalized_help = help
                .lines()
                .map(|line| line.trim().strip_prefix("Usage: ").unwrap_or(line.trim()));
            if !normalized_help.into_iter().any(|line| line == help_line) {
                return Err("native-command-not-in-binary-help".into());
            }
            if !driver_source.contains(&format!("command == OsStr::new(\"{command}\")")) {
                return Err("native-command-not-dispatched".into());
            }
            let components = surface["components"]
                .as_array()
                .filter(|items| !items.is_empty())
                .ok_or("native-components-empty")?;
            for component in components {
                object_keys(component, &["path", "symbol"], "native-component")?;
                let path = Path::new(component["path"].as_str().ok_or("component-path-invalid")?);
                let symbol = string(&component["symbol"], "component-symbol")?;
                let source = std::fs::read_to_string(native_root.join(path))
                    .map_err(|_| "native-component-file-missing")?;
                if !source.contains(symbol) {
                    return Err("native-component-symbol-missing".into());
                }
            }
        }
        let tests = entry["required_o07_tests"]
            .as_array()
            .ok_or("required-tests-not-array")?;
        if status != "no_native_successor" && tests.is_empty() {
            return Err("native-row-without-test-links".into());
        }
        let mut test_names = BTreeSet::new();
        for test in tests {
            let test = string(test, "required-test-name")?;
            if !test_names.insert(test) {
                return Err("duplicate-required-test-link".into());
            }
            if o07_source.matches(&format!("\"{test}\"")).count() != 1 {
                return Err("required-test-not-uniquely-registered-in-o07".into());
            }
        }
        if entry["residual_gaps"].as_array().is_none_or(Vec::is_empty) {
            return Err("residual-gap-required".into());
        }
    }
    let expected_paths: BTreeSet<_> = expected.keys().cloned().collect();
    if seen != expected_paths {
        return Err("o07-owner-set-not-exact".into());
    }
    Ok(())
}

fn inputs() -> (Value, Value) {
    (
        serde_json::from_str(LEDGER).unwrap(),
        serde_json::from_str(O03).unwrap(),
    )
}

#[test]
fn o07_migration_ledger_matches_exact_frozen_owner_set_and_native_help() {
    let output = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
        .arg("--help")
        .output()
        .unwrap();
    assert!(output.status.success());
    let help = String::from_utf8(output.stdout).unwrap();
    let (ledger, inventory) = inputs();
    validate(&ledger, &inventory, &help, DRIVER_SOURCE, O07_GATE).unwrap();
}

#[test]
fn o07_migration_ledger_rejects_duplicate_unknown_and_unregistered_rows() {
    let output = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
        .arg("--help")
        .output()
        .unwrap();
    let help = String::from_utf8(output.stdout).unwrap();
    let (ledger, inventory) = inputs();
    let mut duplicate = ledger.clone();
    let duplicate_path = duplicate["entries"][0]["legacy_path"].clone();
    duplicate["entries"][1]["legacy_path"] = duplicate_path;
    assert_eq!(
        validate(&duplicate, &inventory, &help, DRIVER_SOURCE, O07_GATE).unwrap_err(),
        "duplicate-o07-script-row"
    );

    let mut unknown = ledger.clone();
    unknown["entries"][0]["legacy_path"] = json!("scripts/not-in-o03.py");
    assert_eq!(
        validate(&unknown, &inventory, &help, DRIVER_SOURCE, O07_GATE).unwrap_err(),
        "unknown-o07-script-row"
    );

    let mut unregistered = ledger;
    unregistered["entries"][0]["required_o07_tests"][0] = json!("test_not_in_o07_gate");
    assert_eq!(
        validate(&unregistered, &inventory, &help, DRIVER_SOURCE, O07_GATE).unwrap_err(),
        "required-test-not-uniquely-registered-in-o07"
    );
}

#[test]
fn o07_migration_ledger_rejects_overclaims_fake_cli_and_unknown_fields() {
    let output = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
        .arg("--help")
        .output()
        .unwrap();
    let help = String::from_utf8(output.stdout).unwrap();
    let (ledger, inventory) = inputs();
    let mut overclaim = ledger.clone();
    overclaim["entries"][0]["completion_claim"] = json!("complete");
    assert_eq!(
        validate(&overclaim, &inventory, &help, DRIVER_SOURCE, O07_GATE).unwrap_err(),
        "unsupported-completion-claim"
    );

    let mut fake_cli = ledger.clone();
    fake_cli["entries"][1]["native_surfaces"][0] = json!({
        "kind":"cli","executable":"ssx-coverage-replay","command":"prepare-inputs",
        "argument_contract":"--plan ID --input PATH --output PATH","help_line":"ssx-coverage-replay prepare-inputs --plan ID --input PATH --output PATH",
        "platform":"any","components":[{"path":"crates/ssx-infra/src/bin/ssx-coverage-replay/main.rs","symbol":"prepare-inputs"}]
    });
    assert_eq!(
        validate(&fake_cli, &inventory, &help, DRIVER_SOURCE, O07_GATE).unwrap_err(),
        "native-command-not-in-binary-help"
    );

    let mut duplicate_surface = ledger.clone();
    let surface = duplicate_surface["entries"][0]["native_surfaces"][0].clone();
    duplicate_surface["entries"][0]["native_surfaces"]
        .as_array_mut()
        .unwrap()
        .push(surface);
    assert_eq!(
        validate(
            &duplicate_surface,
            &inventory,
            &help,
            DRIVER_SOURCE,
            O07_GATE
        )
        .unwrap_err(),
        "duplicate-native-command-link"
    );

    let mut unknown_field = ledger;
    unknown_field["entries"][0]["accepted_for_retirement"] = json!(true);
    assert_eq!(
        validate(&unknown_field, &inventory, &help, DRIVER_SOURCE, O07_GATE).unwrap_err(),
        "entry-field-inventory"
    );
}

#[test]
fn o07_migration_ledger_cli_distinguishes_known_and_unknown_commands() {
    let known = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
        .arg("verify-operator-inputs")
        .output()
        .unwrap();
    assert!(!known.status.success());
    assert!(known.stdout.is_empty());
    assert!(String::from_utf8_lossy(&known.stderr).contains("usage: verify-operator-inputs"));

    let unknown = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
        .arg("not-a-registered-command")
        .output()
        .unwrap();
    assert!(!unknown.status.success());
    assert!(unknown.stdout.is_empty());
    assert!(String::from_utf8_lossy(&unknown.stderr).contains("Usage: ssx-coverage-replay"));
    assert!(!String::from_utf8_lossy(&unknown.stderr).contains("usage: verify-operator-inputs"));
}
