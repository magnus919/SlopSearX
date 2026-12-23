//! Scoped native replacement evidence. Unresolved source rows prevent completion.
#[path = "o05_http.rs"]
mod http;

use crate::{Result, command, load_json, source_check, t08a};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::{Path, PathBuf},
};

const BASE: &str = "80a39718041c9a47b722ca626af3f10fbd53e8da";
const F01_DISPOSITIONS: &str = "docs/rust-rewrite/inventory/python-disposition.json";
const F01_CONTRACTS: &str = "docs/rust-rewrite/inventory/core-contracts.json";
const A06_HANDOFFS: &str = "docs/rust-rewrite/a06/source-regression-inventory.json";
const W00_COVERAGE: &str = "docs/rust-rewrite/w00/coverage.json";
const CONFIG_SOURCE: &str = "tests/test_config.py";
const CONFIG_NATIVE_CASE: &str = "original_layered_configuration_predicates";
const CONFIG_CHILD_CASE: &str = "SSX_O05_CONFIG_CHILD_CASE";
const CONFIG_CASE_COUNT: usize = 13;
const MERGER_SOURCE: &str = "tests/test_merger.py";
const SAVED_SOURCE: &str = "tests/test_workflow_recent_indexes.py";
const SAVED_SOURCE_CASE: &str = "tests/test_workflow_recent_indexes.py::test_console_real_store_fills_past_fifty_policy_revoked_definitions";
pub(super) const REVOKED_SAVED_CASE: &str =
    "w10_saved::index::w10_saved_index_skips_policy_revoked_definitions";

struct ReviewedTestSource<'a> {
    path: &'a str,
    baseline_blob: &'a str,
    current_blob: &'a str,
    current_sha256: &'a str,
    current_bytes: usize,
}

const RETAINED_PAIR_ORACLE: ReviewedTestSource<'static> = {
    let (path, current_sha256, current_bytes) =
        crate::snapshot_fixture_amendment::o07_study_test_afterimage();
    ReviewedTestSource {
        path,
        baseline_blob: "a963c31cf430b13f996aa80c7fc4ee5092ded336",
        current_blob: "5f09b567f36c4ddc8743dd5e811736b075871272",
        current_sha256,
        current_bytes,
    }
};

const SAVED_SELECTOR_ORACLE: ReviewedTestSource<'static> = {
    let (path, current_sha256, current_bytes) =
        crate::snapshot_fixture_amendment::o07_saved_selector_test_afterimage();
    ReviewedTestSource {
        path,
        baseline_blob: "9c036359650da34a3a63893008c920eb5799fe3c",
        current_blob: "485e0a5e9fb0e1eee66be97ca4bd82bd62ac264a",
        current_sha256,
        current_bytes,
    }
};

fn verify_test_successor(
    root: &Path,
    baseline_ref: &str,
    source: &ReviewedTestSource<'_>,
    records: &mut Vec<Value>,
) -> Result<Value> {
    let path = source.path;
    let baseline = command(
        root,
        "git",
        &["ls-tree", "-z", baseline_ref, "--", path],
        records,
    )?;
    if baseline != format!("100644 blob {}\t{path}\0", source.baseline_blob) {
        return Err(format!("O05 reviewed baseline source differs: {path}"));
    }
    let index = command(
        root,
        "git",
        &["ls-files", "--stage", "-z", "--", path],
        records,
    )?;
    if index != format!("100644 {} 0\t{path}\0", source.current_blob) {
        return Err(format!(
            "O05 reviewed test successor differs in index: {path}"
        ));
    }
    let raw =
        crate::snapshot_fixture_amendment::regular_with_bound(root, path, source.current_bytes)?;
    if raw.len() != source.current_bytes || sha256(&raw) != source.current_sha256 {
        return Err(format!(
            "O05 reviewed test successor differs in worktree: {path}"
        ));
    }
    Ok(json!({
        "path":path,
        "baseline_git_blob":source.baseline_blob,
        "current_git_blob":source.current_blob,
        "current_sha256":source.current_sha256,
        "current_bytes":source.current_bytes,
        "mode":"0644",
    }))
}

fn python_source(path: &str) -> bool {
    path.ends_with(".py") || path.ends_with(".pyi") || path.ends_with(".pyw")
}

fn path_set(output: &str) -> BTreeSet<&str> {
    output
        .split('\0')
        .filter(|path| python_source(path))
        .collect()
}

fn test_inventory(
    root: &Path,
    baseline_ref: &str,
    reviewed_sources: &[ReviewedTestSource<'_>],
    records: &mut Vec<Value>,
) -> Result<BTreeSet<String>> {
    let baseline = command(
        root,
        "git",
        &[
            "ls-tree",
            "-rz",
            "--name-only",
            baseline_ref,
            "--",
            "tests",
            "scripts/tests",
        ],
        records,
    )?;
    let indexed = command(
        root,
        "git",
        &["ls-files", "-z", "--cached", "--", "tests", "scripts/tests"],
        records,
    )?;
    let untracked = command(
        root,
        "git",
        &[
            "ls-files",
            "-z",
            "--others",
            "--exclude-standard",
            "--",
            "tests",
            "scripts/tests",
        ],
        records,
    )?;
    let changed = command(
        root,
        "git",
        &[
            "diff",
            "--name-only",
            "-z",
            "--diff-filter=MT",
            baseline_ref,
            "--",
            "tests",
            "scripts/tests",
        ],
        records,
    )?;
    let staged = command(
        root,
        "git",
        &[
            "diff",
            "--cached",
            "--name-only",
            "-z",
            "--diff-filter=MT",
            baseline_ref,
            "--",
            "tests",
            "scripts/tests",
        ],
        records,
    )?;
    let baseline = path_set(&baseline);
    let indexed = path_set(&indexed);
    let untracked = path_set(&untracked);
    let candidates: BTreeSet<_> = indexed.union(&untracked).copied().collect();
    let mut present = BTreeSet::new();
    for &path in baseline.union(&candidates) {
        match fs::symlink_metadata(root.join(path)) {
            Ok(metadata) if !metadata.is_dir() => {
                present.insert(path);
            }
            Ok(_) => (),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            Err(error) => return Err(format!("O05 inspect source {path}: {error}")),
        }
    }
    let actual: BTreeSet<_> = candidates.intersection(&present).copied().collect();
    let missing_in_index: BTreeSet<_> = baseline.difference(&indexed).copied().collect();
    let missing_in_worktree: BTreeSet<_> = baseline.difference(&present).copied().collect();
    let changed: BTreeSet<_> = path_set(&changed)
        .into_iter()
        .chain(path_set(&staged))
        .collect();
    let added: Vec<_> = candidates.difference(&baseline).copied().collect();
    let missing: Vec<_> = missing_in_index
        .union(&missing_in_worktree)
        .copied()
        .collect();
    let mut reviewed_successors = Vec::new();
    let mut unreviewed_changed = changed.clone();
    let mut successor_errors = BTreeMap::new();
    for source in reviewed_sources {
        match verify_test_successor(root, baseline_ref, source, records) {
            Ok(successor) => {
                unreviewed_changed.remove(source.path);
                reviewed_successors.push(successor);
            }
            Err(error) => {
                successor_errors.insert(source.path, error);
            }
        }
    }
    records.push(json!({
        "role":"o05-current-python-test-inventory",
        "baseline":baseline_ref,
        "paths": actual,
        "added":added,
        "missing":missing,
        "missing_in_index":missing_in_index,
        "missing_in_worktree":missing_in_worktree,
        "changed":changed,
        "reviewed_successors":reviewed_successors,
        "unreviewed_changed":unreviewed_changed,
        "reviewed_successor_errors":successor_errors,
    }));
    if baseline.is_empty()
        || !added.is_empty()
        || !missing.is_empty()
        || !unreviewed_changed.is_empty()
        || !successor_errors.is_empty()
    {
        return Err("O05 Python test source drift requires a reviewed successor map".into());
    }
    Ok(actual.into_iter().map(str::to_owned).collect())
}

fn unchanged_source(root: &Path, path: &str, records: &mut Vec<Value>) -> Result<String> {
    let baseline = command(
        root,
        "git",
        &["rev-parse", &format!("{BASE}:{path}")],
        records,
    )?;
    let actual = command(root, "git", &["hash-object", "--", path], records)?;
    if baseline.trim() != actual.trim() {
        return Err(format!("O05 source identity drift: {path}"));
    }
    Ok(actual.trim().to_owned())
}

fn array<'a>(value: &'a Value, key: &str) -> Result<&'a [Value]> {
    value[key]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| format!("O05 missing {key}"))
}

fn field<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value[key]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("O05 missing {key}"))
}

fn classified_paths(f01: &Value, live: &BTreeSet<String>) -> Result<Value> {
    let mut files = BTreeMap::new();
    for row in array(f01, "files")? {
        let path = field(row, "path")?;
        if files.insert(path, row).is_some() {
            return Err(format!("O05 duplicate Python disposition: {path}"));
        }
    }
    let wire_only: BTreeSet<_> = array(f01, "client_only_files")?
        .iter()
        .map(|row| row.as_str().ok_or("O05 invalid wire-only path"))
        .collect::<std::result::Result<_, _>>()?;
    if wire_only != BTreeSet::from(["ssx", "tests/test_native_html_theme_browser.py"])
        || !wire_only.iter().all(|path| {
            files
                .get(path)
                .is_some_and(|row| row["classification"] == "client-only")
        })
    {
        return Err("O05 F01 wire-client boundary drift".into());
    }
    let paths = live.iter().map(|path| {
        let row = files.get(path.as_str()).ok_or_else(|| format!("O05 missing F01 disposition for {path}"))?;
        let completion = if path == "tests/test_native_html_theme_browser.py" {
            "wire-only-reference-with-separate-native-browser-successor"
        } else if matches!(path.as_str(), "tests/test_server.py" | "tests/test_searxng_api_contract.py") {
            "case-level-http-reconciliation-requires-native-execution"
        } else if path == SAVED_SOURCE {
            "one-source-case-linked-other-cases-require-mapping"
        } else {
            "native-or-reviewed-redundancy-mapping-open"
        };
        Ok(json!({"path":path,"classification":field(row,"classification")?,"migration_owner":field(row,"migration_owner")?,"completion":completion}))
    }).collect::<Result<Vec<_>>>()?;
    Ok(json!({"modules":paths,"wire_clients":wire_only}))
}

fn handoffs(a06: &Value, w00: &Value) -> Result<Value> {
    let mut source_nodes = BTreeMap::new();
    for row in array(a06, "cross_surface_handoffs")?
        .iter()
        .filter(|row| row["owner"] == "O05")
    {
        let source = field(row, "source_identity")?;
        let path = field(row, "path")?;
        let completion = if path.starts_with("tests/test_coverage_") {
            "coverage-owner-evidence-reconciliation-open"
        } else {
            "native-or-reviewed-redundancy-mapping-open"
        };
        let residual = json!({"source":source,"path":path,"source_function_sha256":field(row,"function_sha256")?,"completion":completion});
        if source_nodes.insert(source, residual).is_some() {
            return Err(format!("O05 duplicate source handoff: {source}"));
        }
    }
    if source_nodes.is_empty() {
        return Err("O05 A06 handoff inventory unexpectedly empty".into());
    }
    let saved = array(w00, "source_test_mappings")?
        .iter()
        .filter(|row| row["source_test"] == SAVED_SOURCE_CASE)
        .collect::<Vec<_>>();
    if saved.len() != 1
        || saved[0]["remaining_owner"] != "W10/O05 portal workflow composition and policy filtering"
        || saved[0]["native_tests"]
            .as_array()
            .is_none_or(|cases| !cases.is_empty())
    {
        return Err("O05 W00 source case does not match its original gap".into());
    }
    Ok(
        json!({"a06_residuals":source_nodes.into_values().collect::<Vec<_>>(), "w00_source_case":SAVED_SOURCE_CASE}),
    )
}

fn wire_lanes(inventory: &Value) -> Result<Value> {
    let key = "rust-ci-successors.yml:optional-python-client";
    let optional = &inventory[key]["job"];
    let run = array(optional, "steps")?
        .iter()
        .filter_map(|step| step["run"].as_str())
        .collect::<Vec<_>>();
    if optional["if"] != "github.event_name == 'workflow_dispatch'"
        || run != ["python -I -m py_compile ssx\npython -I ssx --help\n"]
        || inventory
            .as_object()
            .ok_or("O05 invalid O06 workflow inventory")?
            .iter()
            .filter(|(name, _)| name.starts_with("rust-ci-successors.yml:"))
            .any(|(_, entry)| {
                let needs = &entry["job"]["needs"];
                needs == "optional-python-client"
                    || needs
                        .as_array()
                        .is_some_and(|deps| deps.iter().any(|dep| dep == "optional-python-client"))
            })
    {
        return Err("O05 optional Python wire lane is no longer isolated".into());
    }
    let theme = &inventory["ci.yml:native-portal-theme-browser"]["job"];
    let theme_runs_python = array(theme, "steps")?.iter().any(|step| {
        step["run"].as_str().is_some_and(|run| {
            run.contains("python -m pytest")
                && run.contains("tests/test_native_html_theme_browser.py")
        })
    });
    let integration_needs = array(&inventory["ci.yml:integration-ci"]["job"], "needs")?;
    if !theme_runs_python
        || !integration_needs
            .iter()
            .any(|name| name == "native-portal-theme-browser")
    {
        return Err("O05 native-theme legacy gate changed and needs reconciliation".into());
    }
    let browser = &inventory["ci.yml:native-t03-browser"]["job"];
    let browser_steps = array(browser, "steps")?;
    let native_theme = browser_steps
        .iter()
        .enumerate()
        .filter(|(_, step)| step["name"] == "Reconcile native O05 portal browser successors")
        .collect::<Vec<_>>();
    let [(index, step)] = native_theme.as_slice() else {
        return Err("O05 requires exactly one hosted native browser successor".into());
    };
    if step.get("if").is_some()
        || !step["run"]
            .as_str()
            .is_some_and(|run| run.contains("o05-browser.mjs") && run.contains("O05-browser.json"))
        || !browser_steps[..*index]
            .iter()
            .any(|step| step["name"] == "Run native Rust portal HTTP and browser acceptance")
        || !browser_steps[*index + 1..]
            .iter()
            .any(|step| step["name"] == "Retain T03 browser and Rust evidence")
        || !integration_needs
            .iter()
            .any(|name| name == "native-t03-browser")
    {
        return Err("O05 native browser successor lost its required evidence boundary".into());
    }
    Ok(json!({
        "standalone_wire_client": key,
        "standalone_executable": "ssx",
        "standalone_disposition": "manual-only client",
        "required_legacy_theme": "ci.yml:native-portal-theme-browser",
        "required_legacy_theme_disposition": "retained pending the O09 required CI switch",
        "native_theme_successor": "ci.yml:native-t03-browser",
        "native_theme_evidence": "O05-browser.json in the separate same-revision hosted T03 artifact"
    }))
}

fn interpreter_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let name = lower.strip_suffix(".exe").unwrap_or(&lower);
    ["python", "pypy"].into_iter().any(|prefix| {
        name.strip_prefix(prefix)
            .is_some_and(|suffix| suffix.is_empty() || suffix.as_bytes()[0].is_ascii_digit())
    })
}

fn no_python_path(records: &mut Vec<Value>) -> Result<()> {
    let setting = env::var_os("PATH").ok_or("O05 requires a Python-free build PATH")?;
    let dirs: Vec<PathBuf> = env::split_paths(&setting).collect();
    if dirs.is_empty() || dirs.iter().any(|path| !path.is_absolute()) {
        return Err("O05 PATH must contain only absolute tool directories".into());
    }
    for dir in &dirs {
        for entry in fs::read_dir(dir).map_err(|e| format!("O05 PATH {}: {e}", dir.display()))? {
            let entry = entry.map_err(|e| e.to_string())?;
            if entry.file_name().to_str().is_some_and(interpreter_name) {
                return Err(format!(
                    "O05 Python interpreter candidate in build PATH: {}",
                    entry.path().display()
                ));
            }
        }
    }
    records.push(json!({"role":"o05-python-free-path","directories":dirs}));
    Ok(())
}

fn artifact(stdout: &str, target: &str, kind: &str) -> Result<PathBuf> {
    let images = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|row| row["reason"] == "compiler-artifact" && row["target"]["name"] == target)
        .filter(|row| {
            row["target"]["kind"]
                .as_array()
                .is_some_and(|kinds| kinds.iter().any(|entry| entry == kind))
        })
        .filter_map(|row| row["executable"].as_str().map(PathBuf::from))
        .collect::<Vec<_>>();
    let [image] = images.as_slice() else {
        return Err(format!("O05 expected one compiler executable for {target}"));
    };
    if !image.is_absolute() || !image.is_file() {
        return Err(format!("O05 missing compiler executable for {target}"));
    }
    Ok(image.clone())
}

fn config_receipt(stdout: &str, image: &Path) -> Result<Value> {
    let expected = format!("test {CONFIG_NATIVE_CASE} ... ok");
    let mut named = stdout
        .lines()
        .enumerate()
        .filter(|(_, line)| line.starts_with("test ") && !line.starts_with("test result:"));
    let mut terminals = stdout
        .lines()
        .enumerate()
        .filter(|(_, line)| line.starts_with("test result:"));
    let passed = named.next().filter(|(_, line)| *line == expected);
    let terminal = terminals.next().filter(|(_, line)| {
            line.strip_prefix("test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in ")
                .and_then(|time| time.strip_suffix('s'))
                .and_then(|time| time.split_once('.'))
                .is_some_and(|(seconds, decimals)| !seconds.is_empty()
                    && seconds.bytes().all(|byte| byte.is_ascii_digit())
                    && decimals.len() == 2
                    && decimals.bytes().all(|byte| byte.is_ascii_digit()))
    });
    if !matches!((passed, terminal), (Some((test, _)), Some((end, _))) if test < end)
        || named.next().is_some()
        || terminals.next().is_some()
    {
        return Err("O05 configuration requires the exact passing native test and terminal".into());
    }
    if stdout
        .lines()
        .filter(|line| line.starts_with("O05_CONFIG "))
        .count()
        != CONFIG_CASE_COUNT
        || stdout
            .lines()
            .any(|line| line.starts_with("O05_CONFIG_CHILD "))
    {
        return Err("O05 configuration requires thirteen parent test observations".into());
    }
    Ok(json!({
        "role":"o05-executed-native-config",
        "test_executable_sha256":sha(image)?,
        "stdout_sha256":sha256(stdout.as_bytes()),
    }))
}

fn exact_case(stdout: &str) -> Result<()> {
    let expected = format!("test {REVOKED_SAVED_CASE} ... ok");
    let executed: Vec<_> = stdout
        .lines()
        .filter(|line| line.starts_with("test ") && !line.starts_with("test result: "))
        .collect();
    if executed != [expected.as_str()]
        || !stdout
            .lines()
            .any(|line| line.starts_with("test result: ok. 1 passed; 0 failed; 0 ignored;"))
    {
        return Err("O05 expected one actual passing W10 source successor".into());
    }
    Ok(())
}

fn sha256(raw: &[u8]) -> String {
    Sha256::digest(raw)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn sha(image: &Path) -> Result<String> {
    let raw = fs::read(image).map_err(|e| format!("O05 image {}: {e}", image.display()))?;
    Ok(sha256(&raw))
}

pub(super) const INCOMPLETE: &str =
    "O05 remains incomplete. The scoped native replacement passed and unresolved rows remain.";

pub(super) fn check(root: &Path, records: &mut Vec<Value>) -> Result<()> {
    if env::var_os(CONFIG_CHILD_CASE).is_some() {
        return Err(format!(
            "O05 cannot inherit the child-only selector {CONFIG_CHILD_CASE}"
        ));
    }
    let inventory = |records: &mut Vec<Value>| {
        test_inventory(
            root,
            BASE,
            &[RETAINED_PAIR_ORACLE, SAVED_SELECTOR_ORACLE],
            records,
        )
    };
    let live = inventory(records)?;
    source_check(root, "F01", records)?;
    let f01 = load_json(&root.join(F01_DISPOSITIONS))?;
    let paths = classified_paths(&f01, &live)?;
    let wire_lanes = wire_lanes(&crate::o06::inventory(root)?)?;
    let a06 = load_json(&root.join(A06_HANDOFFS))?;
    let w00 = load_json(&root.join(W00_COVERAGE))?;
    let source_handoffs = handoffs(&a06, &w00)?;
    let contracts = load_json(&root.join(F01_CONTRACTS))?;
    let mut source_contracts = Vec::new();
    for row in array(&contracts, "records")? {
        for item in array(row, "mandatory_regressions")? {
            let reference = item
                .as_str()
                .ok_or("O05 invalid F01 regression reference")?;
            if live.contains(reference.split("::").next().unwrap_or(reference)) {
                source_contracts.push(json!({"contract":field(row,"id")?,"reference":reference,"owner":field(row,"owner")?,"existing_native_successor":row.get("native_successor")}));
            }
        }
    }
    let source_identities = |records: &mut Vec<Value>| {
        [
            A06_HANDOFFS,
            W00_COVERAGE,
            SAVED_SOURCE,
            MERGER_SOURCE,
            CONFIG_SOURCE,
            "ssx",
            "tests/test_native_html_theme_browser.py",
        ]
        .into_iter()
        .map(|path| unchanged_source(root, path, records).map(|id| (path, id)))
        .collect::<Result<BTreeMap<_, _>>>()
    };
    let identities = source_identities(records)?;
    records.push(json!({
        "role":"o05-coverage-reconciliation", "completion":"incomplete",
        "current_source_identities":identities,
        "python_tests":paths,
        "python_wire_lanes":wire_lanes,
        "source_handoffs":source_handoffs,
        "f01_contract_references":source_contracts,
        "remaining":[
            "complete reviewed native or redundancy mapping for remaining Python capability cases",
            "reconcile remaining public portal predicates and switch the required Python native-theme browser client in O09",
            "separate Python baseline launchers and qualify the full native replacement set",
        ]
    }));

    no_python_path(records)?;
    let http_receipt = http::check(root, records)?;
    let merger = command(
        root,
        "cargo",
        &[
            "test",
            "--locked",
            "-p",
            "ssx-application",
            "--test",
            "o05_merger",
            "--message-format=json-render-diagnostics",
            "--",
            "--show-output",
            "--color=never",
        ],
        records,
    )?;
    let merger_image = artifact(&merger, "o05_merger", "test")?;
    t08a::runtime_audit(root, &merger_image, records)?;
    let config = command(
        root,
        "cargo",
        &[
            "test",
            "--locked",
            "-p",
            "ssx-config",
            "--test",
            "o05_config",
            "--message-format=json-render-diagnostics",
            "--",
            "--include-ignored",
            "--show-output",
            "--color=never",
        ],
        records,
    )?;
    let config_image = artifact(&config, "o05_config", "test")?;
    let config_receipt = config_receipt(&config, &config_image)?;
    t08a::runtime_audit(root, &config_image, records)?;
    let stdout = command(
        root,
        "cargo",
        &[
            "build",
            "--locked",
            "-p",
            "ssx-server",
            "--message-format=json-render-diagnostics",
        ],
        records,
    )?;
    let server = artifact(&stdout, "ssx-server", "bin")?;
    t08a::runtime_audit(root, &server, records)?;
    let test = command(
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
            "--message-format=json-render-diagnostics",
            REVOKED_SAVED_CASE,
            "--",
            "--exact",
            "--include-ignored",
        ],
        records,
    )?;
    exact_case(&test)?;
    let image = artifact(&test, "t09", "test")?;
    t08a::runtime_audit(root, &image, records)?;
    if inventory(records)? != live || source_identities(records)? != identities {
        return Err("O05 source identities changed during native execution".into());
    }
    crate::partial_evidence::defer_all(
        [
            http_receipt,
            config_receipt,
            json!({
                "role":"o05-executed-native-merger",
                "test_executable_sha256":sha(&merger_image)?,
                "stdout_sha256":sha256(merger.as_bytes()),
            }),
            json!({
                "role":"o05-executed-native-replacement",
                "source_case":SAVED_SOURCE_CASE, "native_case":REVOKED_SAVED_CASE,
                "scope":"real direct TLS, private Valkey, current policy over sixty retained revoked definitions",
                "server_executable_sha256":sha(&server)?, "test_executable_sha256":sha(&image)?,
            }),
        ],
        records,
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configuration_receipt_requires_one_named_passing_test() {
        let image = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let actual = "test original_layered_configuration_predicates ... ok";
        let terminal = "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s";
        let observations: String = (0..CONFIG_CASE_COUNT)
            .map(|i| format!("O05_CONFIG {{\"case\":{i}}}\n"))
            .collect();
        let good = format!("running 1 test\n{actual}\n{observations}{terminal}\n");
        let receipt = config_receipt(&good, &image).unwrap();
        assert_eq!(receipt["role"], "o05-executed-native-config");
        for invalid in [
            good.replace("... ok", "... ignored")
                .replace("1 passed", "0 passed")
                .replace("0 ignored", "1 ignored"),
            format!(
                "running 0 tests\n{}\n",
                terminal.replace("1 passed", "0 passed")
            ),
            good.replace(CONFIG_NATIVE_CASE, "another_test"),
            good.replace(terminal, ""),
            good.replace("0.00s", "nans"),
            format!("{terminal}\n{actual}\n"),
            format!("{good}{terminal}\n"),
            format!("{good}{actual}\n"),
            good.replace(&observations, "O05_CONFIG_CHILD {}\n"),
            good.replace(&observations, ""),
            good.replace("O05_CONFIG {\"case\":0}\n", ""),
            good.replace(terminal, &format!("O05_CONFIG_CHILD {{}}\n{terminal}")),
        ] {
            assert!(config_receipt(&invalid, &image).is_err(), "{invalid}");
        }
    }

    #[test]
    fn records_staged_and_unstaged_python_test_deletions_with_reappearance() {
        let root = env::temp_dir().join(format!("ssx-o05-deletion-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let git = |args: &[&str]| command(&root, "git", args, &mut vec![]).unwrap();
        git(&["init", "-q"]);
        fs::create_dir(root.join("tests")).unwrap();
        let deleted_path = "tests/test_deleted.py";
        let content = "def test_inventory_fixture(): pass\n";
        fs::write(root.join(deleted_path), content).unwrap();
        git(&["add", "--", deleted_path]);
        git(&[
            "-c",
            "user.name=O05 test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=.git/no-hooks",
            "commit",
            "-qm",
            "test baseline",
        ]);
        let baseline = git(&["rev-parse", "HEAD"]);
        let baseline = baseline.trim();
        assert_eq!(
            test_inventory(&root, baseline, &[], &mut vec![]).unwrap(),
            BTreeSet::from([deleted_path.into()])
        );
        let expect_missing = |indexed: bool, present: bool| {
            let mut records = Vec::new();
            assert_eq!(
                test_inventory(&root, baseline, &[], &mut records).unwrap_err(),
                "O05 Python test source drift requires a reviewed successor map"
            );
            let record = records.last().unwrap();
            let paths = |present| {
                if present {
                    json!([deleted_path])
                } else {
                    json!([])
                }
            };
            assert_eq!(record["role"], "o05-current-python-test-inventory");
            assert_eq!(record["paths"], paths(present));
            assert_eq!(record["added"], json!([]));
            assert_eq!(record["changed"], json!([]));
            assert_eq!(record["missing"], json!([deleted_path]));
            assert_eq!(record["missing_in_index"], paths(!indexed));
            assert_eq!(record["missing_in_worktree"], paths(!present));
        };

        fs::remove_file(root.join(deleted_path)).unwrap();
        expect_missing(true, false);
        fs::create_dir(root.join(deleted_path)).unwrap();
        expect_missing(true, false);
        fs::remove_dir(root.join(deleted_path)).unwrap();
        git(&["add", "-u", "--", deleted_path]);
        expect_missing(false, false);
        fs::write(root.join(deleted_path), content).unwrap();
        assert_eq!(
            git(&["ls-files", "--others", "--", deleted_path]).trim(),
            deleted_path
        );
        expect_missing(false, true);
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn admits_only_the_exact_reviewed_python_test_successor() {
        use std::os::unix::fs::PermissionsExt;

        let root = env::temp_dir().join(format!("ssx-o05-successor-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        struct Scratch(PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let scratch = Scratch(root);
        let root = &scratch.0;
        let git = |args: &[&str]| command(root, "git", args, &mut vec![]).unwrap();
        git(&["init", "-q"]);
        fs::create_dir(root.join("tests")).unwrap();
        let path = "tests/test_reviewed.py";
        let file = root.join(path);
        let original = b"def test_original(): pass\n";
        let current = b"def test_original(): pass\ndef test_differential(): pass\n";
        fs::write(&file, original).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        git(&["add", "--", path]);
        git(&[
            "-c",
            "user.name=O05 test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=.git/no-hooks",
            "commit",
            "-qm",
            "test baseline",
        ]);
        let baseline = git(&["rev-parse", "HEAD"]);
        let baseline = baseline.trim();
        let baseline_blob = git(&["rev-parse", &format!("{baseline}:{path}")]);
        fs::write(&file, current).unwrap();
        let current_blob = git(&["hash-object", "--", path]);
        let current_sha256 = sha256(current);
        let reviewed = [ReviewedTestSource {
            path,
            baseline_blob: baseline_blob.trim(),
            current_blob: current_blob.trim(),
            current_sha256: &current_sha256,
            current_bytes: current.len(),
        }];
        let require_drift = |key: &str, expected: Value| {
            let mut records = Vec::new();
            assert_eq!(
                test_inventory(root, baseline, &reviewed, &mut records).unwrap_err(),
                "O05 Python test source drift requires a reviewed successor map",
            );
            let record = records.pop().unwrap();
            assert_eq!(record[key], expected);
            record
        };

        require_drift("unreviewed_changed", json!([path]));
        git(&["add", "--", path]);
        let mut records = Vec::new();
        assert_eq!(
            test_inventory(root, baseline, &reviewed, &mut records).unwrap(),
            BTreeSet::from([path.to_owned()]),
        );
        let record = records.last().unwrap();
        assert_eq!(record["changed"], json!([path]));
        assert_eq!(record["unreviewed_changed"], json!([]));
        assert_eq!(
            record["reviewed_successors"],
            json!([{
                "path":path,
                "baseline_git_blob":baseline_blob.trim(),
                "current_git_blob":current_blob.trim(),
                "current_sha256":current_sha256,
                "current_bytes":current.len(),
                "mode":"0644",
            }]),
        );

        // An approved index cannot authenticate different physical bytes or mode.
        let mut changed = current.to_vec();
        changed[0] ^= 1;
        fs::write(&file, changed).unwrap();
        require_drift("unreviewed_changed", json!([path]));
        fs::write(&file, current).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        require_drift("unreviewed_changed", json!([path]));
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();

        let extra = "tests/test_unreviewed.py";
        fs::write(root.join(extra), current).unwrap();
        require_drift("added", json!([extra]));
        fs::remove_file(root.join(extra)).unwrap();

        // Restoring the reviewed predecessor removes both Git diff entries.
        fs::write(&file, original).unwrap();
        git(&["add", "--", path]);
        let reverted = require_drift("changed", json!([]));
        assert_eq!(reverted["reviewed_successors"], json!([]));
        assert_eq!(reverted["unreviewed_changed"], json!([]));
        assert_eq!(
            reverted["reviewed_successor_errors"][path],
            format!("O05 reviewed test successor differs in index: {path}"),
        );
        fs::write(&file, current).unwrap();
        git(&["add", "--", path]);

        git(&["rm", "--cached", "-f", "--", path]);
        require_drift("missing_in_index", json!([path]));
    }

    #[test]
    fn detects_python_interpreter_candidates_including_versioned_names() {
        for name in ["python", "python3", "python3.13", "python2.7", "PyPy3.exe"] {
            assert!(interpreter_name(name), "{name}");
        }
        for name in ["cargo", "node", "valkey-server", "python-config"] {
            assert!(!interpreter_name(name), "{name}");
        }
    }

    #[test]
    fn exact_completion_rejects_missing_ignored_or_extra_cases() {
        let stats = "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured;";
        let passing = format!("test {REVOKED_SAVED_CASE} ... ok\n{stats}");
        exact_case(&passing).unwrap();
        assert!(exact_case(stats).is_err());
        assert!(exact_case(&passing.replace(" ... ok", " ... ignored")).is_err());
        assert!(exact_case(&format!("{passing}\ntest unrelated ... ok")).is_err());
    }

    #[test]
    fn client_only_lane_must_stay_manual_and_independent() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let inventory = crate::o06::inventory(&root).unwrap();
        wire_lanes(&inventory).unwrap();
        let mut required = inventory.clone();
        required["rust-ci-successors.yml:successors"]["job"]["needs"] =
            json!(["optional-python-client"]);
        assert!(wire_lanes(&required).is_err());
        let mut skipped = inventory.clone();
        let theme_step = skipped["ci.yml:native-t03-browser"]["job"]["steps"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|step| step["name"] == "Reconcile native O05 portal browser successors")
            .unwrap();
        theme_step["if"] = json!("false");
        assert!(wire_lanes(&skipped).is_err());
        let mut invoked = inventory;
        invoked["rust-ci-successors.yml:optional-python-client"]["job"]["if"] =
            json!("github.event_name == 'pull_request'");
        assert!(wire_lanes(&invoked).is_err());
    }

    #[test]
    fn duplicate_handoffs_and_unclassified_tests_fail_closed() {
        let duplicate = json!({"source_identity":"tests/test_one.py::test_case","path":"tests/test_one.py","function_sha256":"fixture","owner":"O05"});
        let a06 = json!({"cross_surface_handoffs":[duplicate.clone(),duplicate]});
        assert!(
            handoffs(&a06, &json!({}))
                .unwrap_err()
                .contains("duplicate")
        );
        let f01 = json!({
            "client_only_files":["ssx","tests/test_native_html_theme_browser.py"],
            "files":[{"path":"ssx","classification":"client-only"},{"path":"tests/test_native_html_theme_browser.py","classification":"client-only"}]
        });
        assert!(
            classified_paths(&f01, &BTreeSet::from(["tests/test_unmapped.py".into()])).is_err()
        );
    }
}
