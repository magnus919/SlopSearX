//! Complete workflow qualification from native tests on the current source.
use super::{Result, command, load_json, source_snapshot};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, path::Path};

const LEDGER: &str = "docs/rust-rewrite/w09/behavior.json";
const T01: &str = "target/rust-evidence/T01.json";
const LEDGER_TEST: &str = "behavior_ledger_maps_every_f01_capability_to_an_existing_transport_case";
const MCP_PACKAGE_TEST: [&str; 4] = ["test", "--locked", "-p", "ssx-mcp"];
const TARGETS: [&str; 5] = ["t06_transport", "w03", "w05", "w07_mcp", "w09"];
const SCOPE: &str = "F01 capability-to-transport ledger, installed HTTP and gateway descriptors and behavior, and native stdio workflow contracts with private fixtures";

pub(super) fn scope() -> &'static str {
    SCOPE
}

fn test_names(ledger: &Value) -> Result<BTreeSet<&str>> {
    let cases = ledger["cases"].as_object().ok_or("missing W09 cases")?;
    if ledger["schema"] != 1 || cases.is_empty() {
        return Err("invalid W09 ledger".into());
    }
    let mut names = BTreeSet::from([LEDGER_TEST]);
    let mut targets = BTreeSet::from(["w09"]);
    for case in cases.values() {
        let target = case["target"].as_str().ok_or("missing W09 test target")?;
        if !TARGETS.contains(&target) {
            return Err(format!("unsupported W09 test target {target}"));
        }
        targets.insert(target);
        let name = case["test"]
            .as_str()
            .filter(|value| !value.is_empty())
            .ok_or("missing W09 test name")?;
        names.insert(name);
    }
    if targets != BTreeSet::from(TARGETS) {
        return Err("W09 test target inventory changed".into());
    }
    Ok(names)
}

fn completed(stdout: &str, names: &BTreeSet<&str>) -> Result<()> {
    for name in names {
        let expected = format!("test {name} ... ok");
        if stdout.lines().filter(|line| *line == expected).count() != 1 {
            return Err(format!("W09 expected one passing execution of {name}"));
        }
    }
    Ok(())
}

fn t01_mcp_output<'a>(
    receipt: &'a Value,
    head: &str,
    sources: &[Value],
    toolchain: &str,
) -> Result<&'a str> {
    if receipt["schema_version"] != 1
        || receipt["plan_id"] != "T01"
        || receipt["status"] != "passed"
        || receipt["source"]["head"] != head
        || receipt["source"]["working_tree"] != ""
        || receipt["source"]["diff"] != ""
        || receipt["source"]["files"].as_array().map(Vec::as_slice) != Some(sources)
        || receipt["toolchain"] != toolchain
    {
        return Err(
            "W09 requires a passing T01 receipt for this clean source and toolchain".into(),
        );
    }
    let commands = receipt["commands"]
        .as_array()
        .ok_or("T01 command evidence missing")?;
    let mut tests = commands.iter().filter(|row| {
        row["program"] == "cargo"
            && row["args"].as_array().is_some_and(|args| {
                args.iter()
                    .map(Value::as_str)
                    .eq(MCP_PACKAGE_TEST.map(Some))
            })
    });
    let command = tests.next().ok_or("T01 native MCP test evidence missing")?;
    if tests.next().is_some() || command["exit_code"] != 0 {
        return Err("T01 native MCP test command must have passed exactly once".into());
    }
    command["stdout"]
        .as_str()
        .ok_or_else(|| "T01 native MCP test output missing".into())
}

fn reuse_t01(root: &Path, names: &BTreeSet<&str>, records: &mut Vec<Value>) -> Result<()> {
    let mut identity = Vec::new();
    let head = command(root, "git", &["rev-parse", "HEAD"], &mut identity)?;
    let status = command(
        root,
        "git",
        &["status", "--porcelain=v1", "--untracked-files=all"],
        &mut identity,
    )?;
    if !status.is_empty() {
        return Err("W09 T01 receipt reuse requires a clean checkout".into());
    }
    let toolchain = command(root, "rustc", &["--version", "--verbose"], &mut identity)?;
    let sources = source_snapshot(root, &mut identity)?;
    let (bytes, _) = crate::t08a::source_custody::bounded_read(root, T01, 16 * 1024 * 1024)?;
    let receipt = serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
    let stdout = t01_mcp_output(&receipt, head.trim(), &sources, &toolchain)?;
    completed(stdout, names)?;
    let sha256: String = Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    records.push(json!({
        "reused_qualification": "T01",
        "path": T01,
        "sha256": sha256,
        "source_head": head.trim(),
        "test_command": MCP_PACKAGE_TEST,
        "completed_cases": names
    }));
    Ok(())
}

pub(super) fn check(root: &Path, records: &mut Vec<Value>) -> Result<()> {
    let ledger = load_json(&root.join(LEDGER))?;
    let names = test_names(&ledger)?;
    if let Some(reuse) = std::env::var_os("SLOPSEARX_W09_REUSE_T01") {
        if reuse != "1" {
            return Err("SLOPSEARX_W09_REUSE_T01 must be 1 when enabled".into());
        }
        reuse_t01(root, &names, records)?;
    } else {
        let mut args = MCP_PACKAGE_TEST.to_vec();
        for target in TARGETS {
            args.extend(["--test", target]);
        }
        let stdout = command(root, "cargo", &args, records)?;
        completed(&stdout, &names)?;
        records.push(json!({"completed_cases": names}));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_named_test_must_pass_once() {
        let names = BTreeSet::from(["one", "two"]);
        assert!(completed("test one ... ok\ntest two ... ok\n", &names).is_ok());
        assert!(completed("test one ... ok\ntest two ... ignored\n", &names).is_err());
        assert!(
            completed(
                "test one ... ok\ntest one ... ok\ntest two ... ok\n",
                &names
            )
            .is_err()
        );
    }

    #[test]
    fn reuse_rejects_unrelated_or_stale_evidence() {
        let sources = vec![json!({"path":"source.rs","git_blob":"exact"})];
        let receipt = json!({
            "schema_version":1,"plan_id":"T01","status":"passed",
            "source":{"head":"now","working_tree":"","diff":"","files":sources},
            "toolchain":"compiler",
            "commands":[{"program":"cargo","args":MCP_PACKAGE_TEST,"exit_code":0,"stdout":"test one ... ok\n"}]
        });
        assert!(t01_mcp_output(&receipt, "now", &sources, "compiler").is_ok());
        assert!(t01_mcp_output(&receipt, "previous", &sources, "compiler").is_err());
        assert!(t01_mcp_output(&receipt, "now", &sources, "other compiler").is_err());
        assert!(t01_mcp_output(&receipt, "now", &[], "compiler").is_err());
        for (key, value) in [("working_tree", " M changed"), ("diff", "changed")] {
            let mut altered = receipt.clone();
            altered["source"][key] = json!(value);
            assert!(t01_mcp_output(&altered, "now", &sources, "compiler").is_err());
        }
        let mut wrong = receipt.clone();
        wrong["commands"][0]["args"] = json!(["test", "--locked", "-p", "ssx-mcp", "--", "--list"]);
        assert!(t01_mcp_output(&wrong, "now", &sources, "compiler").is_err());
    }
}
