//! Join the retained Python HTTP nodes to individually identified native proofs.
#[path = "../../ssx-infra/tests/support/packaged_loopback.rs"]
#[allow(dead_code)]
mod loopback;

use super::{array, artifact, field, sha, unchanged_source};
use crate::{Result, command, load_json, t08a};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    process::Command,
};

const SOURCE_MAP: &str = "docs/rust-rewrite/t02/original-bindings.json";
const SOURCE_SERVER: &str = "tests/test_server.py";
const SOURCE_CONTRACT: &str = "tests/test_searxng_api_contract.py";
const CANDIDATE_ROWS: usize = 162;
const HTTP_CASE: &str = "reviewed_http_cases_run_in_native_processes";
const GRANT_CASE: &str = "o05_grants::public_search_is_independent_of_workflow_grants";
const ASSIGNMENTS: &str = "docs/rust-rewrite/o05/http-successors.json";

fn execution(output: &str, marker: &str) -> Result<Value> {
    let mut receipts = output.lines().filter_map(|line| line.strip_prefix(marker));
    let receipt = receipts.next().ok_or("O05 native receipt missing")?;
    if receipts.next().is_some() {
        return Err("O05 duplicate native execution receipt".into());
    }
    serde_json::from_str(receipt).map_err(|error| error.to_string())
}

fn exact_case(output: &str, name: &str) -> Result<()> {
    let cases: Vec<_> = output
        .lines()
        .filter(|line| line.starts_with("test ") && !line.starts_with("test result: "))
        .collect();
    if cases == [format!("test {name} ... ok").as_str()]
        && output
            .lines()
            .any(|line| line.starts_with("test result: ok. 1 passed; 0 failed; 0 ignored;"))
    {
        Ok(())
    } else {
        Err(format!(
            "O05 requires one actual passing native test {name}"
        ))
    }
}

type Rows<'a> = BTreeMap<&'a str, &'a Value>;

fn keyed<'a>(rows: &'a [Value], key: &str) -> Result<Rows<'a>> {
    let mut indexed = BTreeMap::new();
    for row in rows {
        let id = field(row, key)?;
        if indexed.insert(id, row).is_some() {
            return Err(format!("O05 duplicate case {id}"));
        }
    }
    Ok(indexed)
}

fn current_sources(
    root: &Path,
    records: &mut Vec<Value>,
) -> Result<BTreeMap<&'static str, String>> {
    [
        SOURCE_MAP,
        SOURCE_SERVER,
        SOURCE_CONTRACT,
        "tests/fixtures/searxng_api_contract.json",
    ]
    .into_iter()
    .map(|path| unchanged_source(root, path, records).map(|id| (path, id)))
    .collect()
}

fn t02_proof(keys: &[Value], source: &Value, actual: &Rows<'_>) -> Result<Vec<Value>> {
    let frozen = array(source, "native_evidence")?;
    let id = field(source, "source_node")?;
    let mut evidence = Vec::new();
    let mut selected = BTreeSet::new();
    for key in keys {
        let key = key.as_str().ok_or("O05 invalid T02 receipt selection")?;
        if !selected.insert(key) || !frozen.iter().any(|item| item["native_completion"] == key) {
            return Err(format!("O05 duplicate or unmapped T02 receipt: {id} {key}"));
        }
        let binding = actual
            .get(key)
            .ok_or_else(|| format!("O05 missing T02 case {id} {key}"))?;
        evidence.push(json!({"case":key,"receipt_sha256":field(binding,"receipt_sha256")?}));
    }
    if evidence.is_empty() {
        return Err(format!("O05 empty T02 receipt selection for {id}"));
    }
    Ok(evidence)
}

fn scoped(
    original: &Value,
    assignments: &Value,
    http: &Value,
    grants: &Value,
    t02: &[Value],
) -> Result<Value> {
    let source = keyed(array(original, "bindings")?, "source_node")?;
    let rules = keyed(array(assignments, "cases")?, "source_node")?;
    if source.len() != CANDIDATE_ROWS || rules.keys().ne(source.keys()) {
        return Err("O05 source/assignment case inventory differs".into());
    }
    let http = http["records"]
        .as_object()
        .ok_or("O05 HTTP records missing")?;
    let grants = grants["records"]
        .as_object()
        .ok_or("O05 grant records missing")?;
    let mut t02_by_id = BTreeMap::new();
    for raw in t02 {
        let binding = &raw["binding"];
        let id = format!("{}:{}", field(binding, "kind")?, field(binding, "id")?);
        if t02_by_id.insert(id, binding).is_some() {
            return Err("O05 duplicate T02 receipt identity".into());
        }
    }
    let t02_refs = t02_by_id
        .iter()
        .map(|(id, binding)| (id.as_str(), *binding))
        .collect::<Rows<'_>>();
    let mut completed = Vec::new();
    let mut deferred = Vec::new();
    let mut http_keys = BTreeSet::new();
    let mut grant_keys = BTreeSet::new();
    for (id, rule) in rules {
        let row = source[id];
        let assertions = array(row, "assertions")?;
        if assertions.is_empty() {
            return Err(format!("O05 no original assertions for {id}"));
        }
        let route = field(rule, "proof")?;
        if route == "deferred" {
            deferred.push(
                json!({"source_node":id,"owner":row["owner"],"reason":field(rule,"reason")?}),
            );
            continue;
        }
        let proof = match route {
            "http" => {
                let name = id
                    .strip_prefix("tests/test_server.py::")
                    .ok_or("O05 wrong HTTP suite")?;
                http_keys.insert(name);
                let receipt = http
                    .get(name)
                    .ok_or_else(|| format!("O05 missing HTTP case {id}"))?;
                if !receipt["status"].is_u64() {
                    return Err(format!("O05 native HTTP case status missing for {id}"));
                }
                json!({"kind":"o05-http","case":name})
            }
            "grants" => {
                grant_keys.insert(id);
                let receipt = grants
                    .get(id)
                    .ok_or_else(|| format!("O05 missing grant case {id}"))?;
                if !receipt["status"].is_u64()
                    && !receipt["healthz"].is_string()
                    && !(receipt["disabled"]["joined"] == true
                        && receipt["enabled"]["joined"] == true)
                {
                    return Err(format!(
                        "O05 grant startup and request outcome missing for {id}"
                    ));
                }
                let supporting = if rule.get("t02_records").is_some() {
                    t02_proof(array(rule, "t02_records")?, row, &t02_refs)?
                } else {
                    Vec::new()
                };
                json!({"kind":"o05-grants","case":id,"supporting_t02_records":supporting})
            }
            "t02" => {
                json!({"kind":"t02","records":t02_proof(array(rule, "records")?, row, &t02_refs)?})
            }
            _ => return Err(format!("O05 unknown replacement proof {route} for {id}")),
        };
        completed
            .push(json!({"source_node":id,"source_assertions":assertions,"native_proof":proof}));
    }
    if http_keys != http.keys().map(String::as_str).collect()
        || grant_keys != grants.keys().map(String::as_str).collect()
        || completed.len()
            != assignments["completed"]
                .as_u64()
                .ok_or("O05 expected completion count")? as usize
    {
        return Err("O05 missing or extra executed proof rows".into());
    }
    Ok(json!({"completed":completed,"deferred":deferred,"source_case_count":CANDIDATE_ROWS}))
}

fn run_case(
    root: &Path,
    binary: &Path,
    name: &str,
    marker: &str,
    environment: Option<(&str, &Path)>,
    records: &mut Vec<Value>,
) -> Result<Value> {
    let args = [
        "--exact",
        name,
        "--show-output",
        "--test-threads=1",
        "--include-ignored",
    ];
    let mut command = Command::new(binary);
    command.args(args).current_dir(root);
    if let Some((key, value)) = environment {
        command.env(key, value);
    }
    let result = command.output().map_err(|error| error.to_string())?;
    let stdout = String::from_utf8_lossy(&result.stdout);
    records.push(json!({
        "program":binary, "args":args, "exit_code":result.status.code(),
        "stdout":stdout, "stderr":String::from_utf8_lossy(&result.stderr)
    }));
    if !result.status.success() {
        return Err(format!("O05 native test failed: {name}"));
    }
    exact_case(&stdout, name)?;
    execution(&stdout, marker)
}

pub(super) fn check(root: &Path, records: &mut Vec<Value>) -> Result<Value> {
    loopback::verify_current_isolation()?;
    let sources = current_sources(root, records)?;
    let original = load_json(&root.join(SOURCE_MAP))?;
    let assignments = load_json(&root.join(ASSIGNMENTS))?;
    // The complete source-bound native gate proves the current selected receipts
    // were produced by the literal HTTP corpus and its checked families.
    crate::t02::check(root, records)?;
    let fixture_build = command(
        root,
        "cargo",
        &[
            "build",
            "--locked",
            "-p",
            "ssx-http",
            "--example",
            "t02_fixture",
            "--message-format=json-render-diagnostics",
        ],
        records,
    )?;
    let fixture = artifact(&fixture_build, "t02_fixture", "example")?;
    let http_build = command(
        root,
        "cargo",
        &[
            "test",
            "--locked",
            "-p",
            "ssx-http",
            "--test",
            "o05_http",
            "--no-run",
            "--message-format=json-render-diagnostics",
        ],
        records,
    )?;
    let http_test = artifact(&http_build, "o05_http", "test")?;
    let grant_build = command(
        root,
        "cargo",
        &[
            "test",
            "--locked",
            "-p",
            "ssx-server",
            "--test",
            "o04_process",
            "--no-run",
            "--message-format=json-render-diagnostics",
        ],
        records,
    )?;
    let grant_test = artifact(&grant_build, "o04_process", "test")?;
    let server = artifact(&grant_build, "ssx-server", "bin")?;
    let images = [&fixture, &http_test, &grant_test, &server];
    let before = images
        .iter()
        .map(|path| sha(path))
        .collect::<Result<Vec<_>>>()?;
    for path in images {
        t08a::runtime_audit(root, path, records)?;
    }
    let http = run_case(
        root,
        &http_test,
        HTTP_CASE,
        "O05_HTTP ",
        Some(("T02_NATIVE_SERVER_BINARY", &fixture)),
        records,
    )?;
    let grants = run_case(root, &grant_test, GRANT_CASE, "O05_GRANTS ", None, records)?;
    if http["binary_sha256"] != before[0]
        || grants["server_binary"].as_str().map(Path::new) != Some(server.as_path())
        || array(&http, "processes")?.len() != 5
        || !array(&http, "processes")?
            .iter()
            .all(|row| row["joined"] == true)
        || current_sources(root, records)? != sources
        || images
            .iter()
            .map(|path| sha(path))
            .collect::<Result<Vec<_>>>()?
            != before
    {
        return Err("O05 native HTTP process, executable or source identity drift".into());
    }
    let t02 = records
        .iter()
        .find_map(|row| row["T02_actual_wire_receipts"].as_array())
        .ok_or("O05 missing validated T02 execution")?;
    let scope = scoped(&original, &assignments, &http, &grants, t02)?;
    Ok(json!({
        "role":"o05-executed-native-http-replacements",
        "source_identities":sources,
        "fixture_sha256":before[0],"http_test_sha256":before[1],
        "grant_test_sha256":before[2],"server_sha256":before[3],
        "case_scope":scope,
        "http_proof":http, "grant_proof":grants
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_only_the_explicit_record_for_the_source_case() {
        let source = json!({"source_node":"tests/test_server.py::test_contract",
            "native_evidence":[{"native_completion":"http:contract"}]});
        let valid = json!({"receipt_sha256":"valid"});
        let other = json!({"receipt_sha256":"other"});
        let actual = Rows::from([("http:contract", &valid), ("http:other", &other)]);
        let key = json!("http:contract");
        assert_eq!(
            t02_proof(std::slice::from_ref(&key), &source, &actual).unwrap(),
            [json!({"case":"http:contract","receipt_sha256":"valid"})]
        );
        assert!(t02_proof(&[json!("http:other")], &source, &actual).is_err());
        assert!(t02_proof(std::slice::from_ref(&key), &source, &Rows::new()).is_err());
        assert!(t02_proof(&[key.clone(), key], &source, &actual).is_err());
    }
}
