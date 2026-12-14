use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const LEDGER: &str =
    include_str!("../../../docs/rust-rewrite/o07/o07-command-evidence-ledger.json");
const O03: &str = include_str!("../../../docs/rust-rewrite/inventory/o03-active-tooling.json");
const O07_GATE: &str = include_str!("../../xtask/src/o07.rs");
const ROOT: &str = env!("CARGO_MANIFEST_DIR");
const EXPECTED_REGRESSION_TESTS: &[&str] = &[
    "o07_migration_ledger_matches_exact_frozen_owner_set_and_native_help",
    "o07_migration_ledger_rejects_duplicate_unknown_and_unregistered_rows",
    "o07_migration_ledger_rejects_overclaims_fake_cli_and_unknown_fields",
    "o07_migration_ledger_cli_distinguishes_known_and_unknown_commands",
    "o07_migration_ledger_rejects_unsafe_component_paths",
    "o07_migration_ledger_rejects_component_comment_symbols",
    "o07_migration_ledger_rejects_component_symlinks",
];

static SCRATCH_SEQUENCE: AtomicU64 = AtomicU64::new(0);

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let root = std::env::var_os("SLOPSEARX_TEST_TEMP_ROOT")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .expect("configure SLOPSEARX_TEST_TEMP_ROOT for migration ledger tests");
        assert!(root.is_absolute(), "test temp root must be absolute");
        let metadata = fs::symlink_metadata(&root).expect("inspect test temp root");
        assert!(metadata.is_dir() && !metadata.file_type().is_symlink());
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock after epoch")
            .as_nanos();
        let sequence = SCRATCH_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = root.join(format!(
            "ssx-o07-ledger-{}-{nonce}-{sequence}",
            std::process::id()
        ));
        fs::create_dir(&path).expect("create private test scratch");
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn checked_repo_source(root: &Path, source_path: &str, prefix: &str) -> Result<PathBuf, String> {
    if !source_path.starts_with(prefix)
        || source_path.contains('\\')
        || source_path
            .split('/')
            .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return Err("native-source-path-invalid".into());
    }
    let relative = Path::new(source_path);
    if relative.is_absolute()
        || relative
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err("native-source-path-invalid".into());
    }
    let canonical_root = root
        .canonicalize()
        .map_err(|_| "native-source-root-unavailable")?;
    let mut path = canonical_root.clone();
    let segments = source_path.split('/').collect::<Vec<_>>();
    for (index, segment) in segments.iter().enumerate() {
        path.push(segment);
        let metadata = fs::symlink_metadata(&path).map_err(|_| "native-source-file-missing")?;
        if metadata.file_type().is_symlink() {
            return Err("native-source-path-symlink".into());
        }
        let final_segment = index + 1 == segments.len();
        if (final_segment && !metadata.is_file()) || (!final_segment && !metadata.is_dir()) {
            return Err("native-source-path-type-invalid".into());
        }
    }
    let canonical_path = path
        .canonicalize()
        .map_err(|_| "native-source-file-missing")?;
    if !canonical_path.starts_with(&canonical_root) {
        return Err("native-source-path-invalid".into());
    }
    Ok(canonical_path)
}

fn declaration_line(line: &str, keyword: &str, name: &str) -> bool {
    let mut line = line.trim_start();
    if line.starts_with("//") || line.starts_with("/*") || line.starts_with('*') {
        return false;
    }
    for visibility in ["pub(super) ", "pub(crate) ", "pub "] {
        if let Some(rest) = line.strip_prefix(visibility) {
            line = rest;
            break;
        }
    }
    if keyword == "fn" {
        line = line.strip_prefix("async ").unwrap_or(line);
    }
    let Some(rest) = line.strip_prefix(keyword) else {
        return false;
    };
    if !rest.chars().next().is_some_and(char::is_whitespace) {
        return false;
    }
    let rest = rest.trim_start();
    let identifier_end = rest
        .find(|character: char| !(character.is_ascii_alphanumeric() || character == '_'))
        .unwrap_or(rest.len());
    if &rest[..identifier_end] != name {
        return false;
    }
    match keyword {
        "fn" => matches!(rest[identifier_end..].chars().next(), Some('(' | '<')),
        "const" | "static" => rest[identifier_end..].starts_with(':'),
        "struct" | "enum" | "type" | "trait" => matches!(
            rest[identifier_end..].chars().next(),
            Some(' ' | '\t' | '{' | '<' | ';')
        ),
        _ => false,
    }
}

fn declared_symbol(source: &str, symbol: &str) -> bool {
    let name = symbol.split_whitespace().last().unwrap_or_default();
    if name.is_empty()
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        return false;
    }
    let keyword = if symbol.contains(" fn ") || symbol.starts_with("fn ") {
        "fn"
    } else if symbol.starts_with("GUARDED_DRIVER_USAGE") {
        "const"
    } else {
        ""
    };
    let keywords: &[&str] = if !keyword.is_empty() {
        &[keyword]
    } else {
        &["fn", "struct", "enum", "const", "static", "type", "trait"]
    };
    let matches = source
        .lines()
        .filter(|line| {
            keywords
                .iter()
                .any(|keyword| declaration_line(line, keyword, name))
        })
        .count();
    if symbol.starts_with("pub(super) fn ") {
        source.lines().any(|line| {
            let line = line.trim_start();
            !line.starts_with("//")
                && line.starts_with(symbol)
                && matches!(line[symbol.len()..].chars().next(), Some('(' | '<'))
        })
    } else {
        matches > 0
    }
}

fn selected_targets(o07_source: &str) -> Result<BTreeSet<String>, String> {
    let marker = "const REPLAY_TEST_TARGETS: &[&str] = &[";
    let body = o07_source
        .split_once(marker)
        .ok_or("o07-replay-test-target-list-missing")?
        .1
        .split_once("];")
        .ok_or("o07-replay-test-target-list-unterminated")?
        .0;
    let mut targets = BTreeSet::new();
    for line in body.lines() {
        let line = line.trim().trim_end_matches(',').trim();
        if line.is_empty() {
            continue;
        }
        let target = line
            .strip_prefix('"')
            .and_then(|value| value.strip_suffix('"'))
            .ok_or("o07-replay-test-target-invalid")?;
        if !targets.insert(target.to_owned()) {
            return Err("duplicate-o07-replay-test-target".into());
        }
    }
    if o07_source.matches("GUARDED_DRIVER_TEST_TARGET_ARG").count() != 2
        || o07_source.matches("replay_test_target_args()").count() != 2
    {
        return Err("o07-guarded-driver-target-not-selected".into());
    }
    targets.insert("lib".to_owned());
    Ok(targets)
}

fn source_matches_target(source_path: &str, target: &str) -> bool {
    match target {
        "lib" => {
            source_path.starts_with("crates/ssx-infra/src/")
                && !source_path.starts_with("crates/ssx-infra/src/bin/")
        }
        "bin:ssx-coverage-replay" => {
            source_path.starts_with("crates/ssx-infra/src/bin/ssx-coverage-replay/")
        }
        target if target.starts_with("integration:") => {
            let target = &target[12..];
            source_path == format!("crates/ssx-infra/tests/{target}.rs")
                || source_path.starts_with(&format!("crates/ssx-infra/tests/{target}/"))
        }
        _ => false,
    }
}

fn source_test_platform(source: &str, name: &str) -> Result<&'static str, String> {
    let function_name = name
        .rsplit("::")
        .next()
        .ok_or("required-test-name-invalid")?;
    let lines = source.lines().collect::<Vec<_>>();
    let matches = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| declaration_line(line, "fn", function_name))
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    if matches.len() != 1 {
        return Err("required-test-function-not-unique-in-source".into());
    }
    let mut index = matches[0];
    let mut is_test = false;
    let mut cfg = None;
    while index > 0 {
        index -= 1;
        let attribute = lines[index].trim();
        if !attribute.starts_with("#[") {
            break;
        }
        is_test |= attribute == "#[test]" || attribute.starts_with("#[tokio::test");
        if attribute.starts_with("#[cfg(") {
            cfg = Some(attribute);
        }
    }
    if !is_test {
        return Err("required-test-function-is-not-a-test".into());
    }
    match cfg {
        None => Ok("any"),
        Some(value) if value.contains("target_os = \"linux\"") => Ok("linux"),
        Some(value) if value.contains("not(unix)") => Ok("non-unix"),
        Some(value) if value.contains("unix") => Ok("unix"),
        Some(_) => Err("required-test-platform-unsupported".into()),
    }
}

fn configured_platform(attribute: &str) -> Result<&'static str, String> {
    if attribute.contains("target_os = \"linux\"") {
        Ok("linux")
    } else if attribute.contains("not(unix)") {
        Ok("non-unix")
    } else if attribute.contains("unix") {
        Ok("unix")
    } else {
        Err("required-test-platform-unsupported".into())
    }
}

fn gate_test_platform(o07_source: &str, name: &str) -> Result<&'static str, String> {
    let registration = format!("\"{name}\"");
    let lines = o07_source.lines().collect::<Vec<_>>();
    let matches = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.contains(&registration))
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    if matches.len() != 1 {
        return Err("required-test-not-uniquely-registered-in-o07".into());
    }
    let index = matches[0];
    let container = lines[..index]
        .iter()
        .rposition(|line| {
            matches!(
                line.trim(),
                "const REQUIRED_TESTS: &[&str] = &[" | "const GUARDED_DRIVER_TESTS: &[&str] = &["
            )
        })
        .ok_or("required-test-registration-container-missing")?;
    for line in lines[container + 1..index].iter().rev() {
        let line = line.trim();
        if line.starts_with('"') {
            break;
        }
        if line.starts_with("#[cfg(") {
            return configured_platform(line);
        }
    }
    let declaration = lines[container].trim();
    if declaration.starts_with("const GUARDED_DRIVER_TESTS")
        && let Some(attribute) = lines[..container]
            .iter()
            .rev()
            .find(|line| !line.trim().is_empty())
            .map(|line| line.trim())
            .filter(|line| line.starts_with("#[cfg("))
    {
        return configured_platform(attribute);
    }
    Ok("any")
}

fn validate_test_link<'a>(
    test: &'a Value,
    o07_source: &str,
    targets: &BTreeSet<String>,
    native_root: &Path,
) -> Result<&'a str, String> {
    object_keys(
        test,
        &["name", "target", "source", "platform"],
        "required-test",
    )?;
    let name = string(&test["name"], "required-test-name")?;
    let target = string(&test["target"], "required-test-target")?;
    let source_path = string(&test["source"], "required-test-source")?;
    if !targets.contains(target) {
        return Err("required-test-target-not-selected".into());
    }
    if !source_matches_target(source_path, target) {
        return Err("required-test-source-target-mismatch".into());
    }
    if o07_source.matches(&format!("\"{name}\"")).count() != 1 {
        return Err("required-test-not-uniquely-registered-in-o07".into());
    }
    let prefix = match target {
        "lib" => "crates/ssx-infra/src/",
        "bin:ssx-coverage-replay" => "crates/ssx-infra/src/bin/ssx-coverage-replay/",
        target if target.starts_with("integration:") => "crates/ssx-infra/tests/",
        _ => return Err("required-test-target-not-selected".into()),
    };
    let source_path = checked_repo_source(native_root, source_path, prefix)?;
    let source =
        std::fs::read_to_string(source_path).map_err(|_| "required-test-source-missing")?;
    let source_platform = source_test_platform(&source, name)?;
    let gate_platform = gate_test_platform(o07_source, name)?;
    let source_supports_gate = match source_platform {
        "any" => true,
        "unix" => matches!(gate_platform, "unix" | "linux"),
        "linux" => gate_platform == "linux",
        "non-unix" => gate_platform == "non-unix",
        _ => false,
    };
    if test["platform"] != gate_platform || !source_supports_gate {
        return Err("required-test-platform-mismatch".into());
    }
    Ok(name)
}

fn validate_components(surface: &Value, native_root: &Path) -> Result<(), String> {
    let components = surface["components"]
        .as_array()
        .filter(|items| !items.is_empty())
        .ok_or("native-components-empty")?;
    for component in components {
        object_keys(component, &["path", "symbol"], "native-component")?;
        let path = string(&component["path"], "component-path")?;
        let symbol = string(&component["symbol"], "component-symbol")?;
        let path = checked_repo_source(native_root, path, "crates/ssx-infra/src/")?;
        let source = std::fs::read_to_string(path).map_err(|_| "native-component-file-missing")?;
        if !declared_symbol(&source, symbol) {
            return Err("native-component-symbol-missing".into());
        }
    }
    Ok(())
}

fn validate_regression_tests(
    ledger: &Value,
    o07_source: &str,
    native_root: &Path,
) -> Result<(), String> {
    let targets = selected_targets(o07_source)?;
    let tests = ledger["regression_tests"]
        .as_array()
        .ok_or("ledger-regression-tests-not-array")?;
    if tests.len() != EXPECTED_REGRESSION_TESTS.len() {
        return Err("ledger-regression-test-set-invalid".into());
    }
    let mut observed = BTreeSet::new();
    for test in tests {
        let name = validate_test_link(test, o07_source, &targets, native_root)?;
        if !observed.insert(name) {
            return Err("duplicate-ledger-regression-test".into());
        }
    }
    let expected = EXPECTED_REGRESSION_TESTS.iter().copied().collect();
    if observed != expected {
        return Err("ledger-regression-test-set-invalid".into());
    }
    Ok(())
}

fn probe_cli_surface(surface: &Value) -> Result<(), String> {
    let command = string(&surface["command"], "native-command")?;
    let args = command.split_whitespace().collect::<Vec<_>>();
    if args.is_empty() {
        return Err("native-command-empty".into());
    }
    let output = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
        .args(args)
        .output()
        .map_err(|_| "native-command-probe-failed")?;
    match surface["probe"].as_str() {
        Some("missing-arguments-refusal") => {
            if output.status.success() || !output.stdout.is_empty() || output.stderr.is_empty() {
                return Err("native-command-did-not-refuse-missing-arguments".into());
            }
        }
        Some("read-only-status") => {
            if !output.status.success() || !output.stderr.is_empty() {
                return Err("native-status-command-failed".into());
            }
            let value: Value = serde_json::from_slice(&output.stdout)
                .map_err(|_| "native-status-command-output-invalid")?;
            if value["status_scope"] != "coverage-guarded-driver-only"
                || value["provider_dispatch"] != false
            {
                return Err("native-status-command-output-invalid".into());
            }
        }
        Some("read-only-diagnostic") => {
            let output_text =
                String::from_utf8(output.stdout).map_err(|_| "native-diagnostic-output-invalid")?;
            if !output.status.success()
                || !output.stderr.is_empty()
                || output_text.trim().len() != 64
                || !output_text
                    .trim()
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit())
            {
                return Err("native-diagnostic-output-invalid".into());
            }
        }
        _ => return Err("native-command-probe-kind-invalid".into()),
    }
    Ok(())
}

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
    o07_source: &str,
    probe_commands: bool,
) -> Result<(), String> {
    object_keys(
        ledger,
        &[
            "schema",
            "source_inventory",
            "inventory_semantics",
            "owner",
            "entry_count",
            "python_retirement_accepted",
            "o08_accepted",
            "entries",
            "regression_tests",
        ],
        "ledger",
    )?;
    if ledger["schema"] != "slopsearx-o07-command-evidence-ledger/2"
        || ledger["source_inventory"] != "docs/rust-rewrite/inventory/o03-active-tooling.json"
        || ledger["owner"] != "O07"
        || ledger["entry_count"] != 20
        || ledger["python_retirement_accepted"] != false
        || ledger["o08_accepted"] != false
    {
        return Err("ledger-scope-invalid".into());
    }
    let owner_rows: Vec<_> = inventory["scripts"]
        .as_array()
        .ok_or("o03-scripts-not-array")?
        .iter()
        .filter(|row| row["owner"] == "O07")
        .collect();
    if owner_rows.len() != 20 {
        return Err("o03-o07-owner-inventory-invalid".into());
    }
    let expected: BTreeMap<_, _> = owner_rows
        .iter()
        .map(|row| (row["path"].as_str().unwrap_or_default().to_owned(), row))
        .collect();
    if expected.len() != 20 {
        return Err("o03-o07-owner-inventory-invalid".into());
    }
    let native_root = PathBuf::from(ROOT).join("../..");
    let targets = selected_targets(o07_source)?;
    let entries = ledger["entries"]
        .as_array()
        .ok_or("ledger-entries-not-array")?;
    if entries.len() != 20 {
        return Err("ledger-entry-count-invalid".into());
    }
    let mut seen = BTreeSet::new();
    let mut probed_commands = BTreeSet::new();
    for entry in entries {
        object_keys(
            entry,
            &[
                "legacy_path",
                "legacy_source_blob",
                "legacy_entrypoint_kind",
                "legacy_current_entrypoint",
                "legacy_symbols",
                "excluded_legacy_symbols",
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
        let mapped_symbols = symbols
            .iter()
            .map(|symbol| string(symbol, "legacy-symbol").map(str::to_owned))
            .collect::<Result<BTreeSet<_>, _>>()?;
        if symbols.is_empty()
            || mapped_symbols.len() != symbols.len()
            || mapped_symbols
                .iter()
                .any(|symbol| !legacy_names.contains(symbol))
        {
            return Err("legacy-api-link-invalid".into());
        }
        let exclusions = entry["excluded_legacy_symbols"]
            .as_array()
            .ok_or("legacy-symbol-exclusions-not-array")?;
        let mut excluded_symbols = BTreeSet::new();
        for exclusion in exclusions {
            object_keys(exclusion, &["name", "reason"], "legacy-symbol-exclusion")?;
            let name = string(&exclusion["name"], "excluded-legacy-symbol")?;
            let reason = string(&exclusion["reason"], "legacy-symbol-exclusion-reason")?;
            if !legacy_names.contains(name)
                || mapped_symbols.contains(name)
                || !excluded_symbols.insert(name.to_owned())
                || !matches!(
                    reason,
                    "private_supporting_callable_not_independent_workflow_entrypoint"
                        | "additional_public_callable_not_separately_mapped_in_this_ledger"
                )
            {
                return Err("legacy-symbol-exclusion-invalid".into());
            }
            if name.starts_with('_')
                != (reason == "private_supporting_callable_not_independent_workflow_entrypoint")
            {
                return Err("legacy-symbol-exclusion-reason-mismatch".into());
            }
        }
        if mapped_symbols
            .union(&excluded_symbols)
            .cloned()
            .collect::<BTreeSet<_>>()
            != legacy_names
            || mapped_symbols.len() + excluded_symbols.len() != legacy_names.len()
        {
            return Err("legacy-symbol-coverage-incomplete".into());
        }
        let status = string(&entry["completion_claim"], "completion-claim")?;
        let expected_parity = match status {
            "documented_native_successor" => "native-fixture-no-cross-language-golden",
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
        let mut native_commands = BTreeSet::new();
        for surface in surfaces {
            match surface["kind"].as_str() {
                Some("cli") => {
                    object_keys(
                        surface,
                        &[
                            "kind",
                            "executable",
                            "command",
                            "argument_contract",
                            "help_line",
                            "platform",
                            "probe",
                            "components",
                        ],
                        "native-cli-surface",
                    )?;
                    if surface["executable"] != "ssx-coverage-replay"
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
                    if probe_commands && probed_commands.insert(command.to_owned()) {
                        probe_cli_surface(surface)?;
                    }
                    validate_components(surface, &native_root)?;
                }
                Some("library") => {
                    object_keys(
                        surface,
                        &[
                            "kind",
                            "crate",
                            "path",
                            "symbol",
                            "platform",
                            "contract_boundary",
                        ],
                        "native-library-surface",
                    )?;
                    if surface["crate"] != "ssx-infra"
                        || !matches!(surface["platform"].as_str(), Some("any" | "unix" | "linux"))
                        || string(&surface["contract_boundary"], "library-boundary")?.is_empty()
                    {
                        return Err("native-library-contract-invalid".into());
                    }
                    let path = string(&surface["path"], "library-path")?;
                    let symbol = string(&surface["symbol"], "library-symbol")?;
                    let path = checked_repo_source(&native_root, path, "crates/ssx-infra/src/")?;
                    let source =
                        std::fs::read_to_string(path).map_err(|_| "native-library-file-missing")?;
                    if !declared_symbol(&source, symbol) {
                        return Err("native-library-symbol-missing".into());
                    }
                }
                _ => return Err("native-surface-kind-invalid".into()),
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
            let test = validate_test_link(test, o07_source, &targets, &native_root)?;
            if !test_names.insert(test) {
                return Err("duplicate-required-test-link".into());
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
    validate_regression_tests(ledger, o07_source, &native_root)?;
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
    validate(&ledger, &inventory, &help, O07_GATE, true).unwrap();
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
        validate(&duplicate, &inventory, &help, O07_GATE, false).unwrap_err(),
        "duplicate-o07-script-row"
    );

    let mut unknown = ledger.clone();
    unknown["entries"][0]["legacy_path"] = json!("scripts/not-in-o03.py");
    assert_eq!(
        validate(&unknown, &inventory, &help, O07_GATE, false).unwrap_err(),
        "unknown-o07-script-row"
    );

    let mut unregistered = ledger.clone();
    unregistered["entries"][0]["required_o07_tests"][0]["name"] = json!("test_not_in_o07_gate");
    assert_eq!(
        validate(&unregistered, &inventory, &help, O07_GATE, false).unwrap_err(),
        "required-test-not-uniquely-registered-in-o07"
    );

    let mut unselected = ledger.clone();
    unselected["regression_tests"][0]["target"] = json!("integration:not-selected");
    assert_eq!(
        validate(&unselected, &inventory, &help, O07_GATE, false).unwrap_err(),
        "required-test-target-not-selected"
    );

    let mut globally_registered_but_wrong_test = ledger.clone();
    globally_registered_but_wrong_test["regression_tests"][0]["target"] =
        json!("integration:coverage_engine_replay");
    globally_registered_but_wrong_test["regression_tests"][0]["source"] =
        json!("crates/ssx-infra/tests/coverage_engine_replay.rs");
    assert_eq!(
        validate(
            &globally_registered_but_wrong_test,
            &inventory,
            &help,
            O07_GATE,
            false
        )
        .unwrap_err(),
        "required-test-function-not-unique-in-source"
    );

    let mut incomplete_symbols = ledger.clone();
    incomplete_symbols["entries"][0]["excluded_legacy_symbols"]
        .as_array_mut()
        .unwrap()
        .pop();
    assert_eq!(
        validate(&incomplete_symbols, &inventory, &help, O07_GATE, false).unwrap_err(),
        "legacy-symbol-coverage-incomplete"
    );

    let mut duplicate_inventory = inventory.clone();
    let duplicate_row = duplicate_inventory["scripts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["owner"] == "O07")
        .unwrap()
        .clone();
    duplicate_inventory["scripts"]
        .as_array_mut()
        .unwrap()
        .push(duplicate_row);
    assert_eq!(
        validate(&ledger, &duplicate_inventory, &help, O07_GATE, false).unwrap_err(),
        "o03-o07-owner-inventory-invalid"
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
        validate(&overclaim, &inventory, &help, O07_GATE, false).unwrap_err(),
        "unsupported-completion-claim"
    );

    let mut fake_cli = ledger.clone();
    fake_cli["entries"][1]["native_surfaces"][0] = json!({
        "kind":"cli","executable":"ssx-coverage-replay","command":"prepare-inputs",
        "argument_contract":"--plan ID --input PATH --output PATH","help_line":"ssx-coverage-replay prepare-inputs --plan ID --input PATH --output PATH",
        "platform":"any","probe":"missing-arguments-refusal","components":[{"path":"crates/ssx-infra/src/bin/ssx-coverage-replay/main.rs","symbol":"prepare-inputs"}]
    });
    assert_eq!(
        validate(&fake_cli, &inventory, &help, O07_GATE, false).unwrap_err(),
        "native-command-not-in-binary-help"
    );

    let mut duplicate_surface = ledger.clone();
    let surface = duplicate_surface["entries"][0]["native_surfaces"][0].clone();
    duplicate_surface["entries"][0]["native_surfaces"]
        .as_array_mut()
        .unwrap()
        .push(surface);
    assert_eq!(
        validate(&duplicate_surface, &inventory, &help, O07_GATE, false).unwrap_err(),
        "duplicate-native-command-link"
    );

    let mut unknown_field = ledger;
    unknown_field["entries"][0]["accepted_for_retirement"] = json!(true);
    assert_eq!(
        validate(&unknown_field, &inventory, &help, O07_GATE, false).unwrap_err(),
        "entry-field-inventory"
    );

    let mut unsupported_golden = inputs().0;
    let ranking_entry = unsupported_golden["entries"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|entry| entry["legacy_path"] == "scripts/intent_ranking_replay.py")
        .unwrap();
    ranking_entry["completion_claim"] = json!("exact_replay_fixture");
    ranking_entry["parity_boundary"] = json!("independent-golden-fixture");
    assert_eq!(
        validate(&unsupported_golden, &inventory, &help, O07_GATE, false).unwrap_err(),
        "unsupported-completion-claim"
    );

    let mut invalid_revision = inputs().0;
    invalid_revision["baseline_revision"] = json!("not-a-commit");
    assert_eq!(
        validate(&invalid_revision, &inventory, &help, O07_GATE, false).unwrap_err(),
        "ledger-field-inventory"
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

#[test]
fn o07_migration_ledger_rejects_unsafe_component_paths() {
    let root = PathBuf::from(ROOT).join("../..");
    for path in [
        "crates/ssx-infra/src/../../../../Cargo.toml",
        "/etc/passwd",
        "crates\\ssx-infra\\src\\main.rs",
    ] {
        assert_eq!(
            checked_repo_source(&root, path, "crates/ssx-infra/src/").unwrap_err(),
            "native-source-path-invalid"
        );
    }
}

#[test]
fn o07_migration_ledger_rejects_component_comment_symbols() {
    let scratch = Scratch::new();
    let source = "crates/ssx-infra/src/bin/ssx-coverage-replay/comment_only.rs";
    let path = scratch.0.join(source);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(
        &path,
        "//! cli is only a comment, not a declaration.\npub struct OtherType;\n",
    )
    .unwrap();
    let surface = json!({"components":[{"path":source,"symbol":"cli"}]});
    assert_eq!(
        validate_components(&surface, &scratch.0).unwrap_err(),
        "native-component-symbol-missing"
    );
}

#[cfg(unix)]
#[test]
fn o07_migration_ledger_rejects_component_symlinks() {
    use std::os::unix::fs::symlink;

    let scratch = Scratch::new();
    let source = "crates/ssx-infra/src/bin/ssx-coverage-replay/linked.rs";
    let link = scratch.0.join(source);
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    let outside = scratch.0.join("outside.rs");
    fs::write(&outside, "pub(super) fn cli() {}\n").unwrap();
    symlink(&outside, &link).unwrap();
    let surface = json!({"components":[{"path":source,"symbol":"cli"}]});
    assert_eq!(
        validate_components(&surface, &scratch.0).unwrap_err(),
        "native-source-path-symlink"
    );
}
