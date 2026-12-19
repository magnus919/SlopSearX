//! Join the retained Python HTTP nodes to individually identified native proofs.
#[path = "../../ssx-infra/tests/support/packaged_loopback.rs"]
#[allow(dead_code)]
mod loopback;
#[path = "o05_http_tail.rs"]
mod tail;

use super::{array, artifact, field, sha, sha256, unchanged_source};
use crate::{Result, command, load_json, t08a};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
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

fn verified_assignment_bytes(
    blob: &str,
    tree: &str,
    stage: &str,
    committed: &[u8],
    worktree: &[u8],
) -> Result<(Value, Value)> {
    if tree != format!("100644 blob {blob}\t{ASSIGNMENTS}\0")
        || stage != format!("100644 {blob} 0\t{ASSIGNMENTS}\0")
        || worktree != committed
    {
        return Err(
            "O05 HTTP successor map differs from the committed stage-zero assignment".into(),
        );
    }
    let assignments = serde_json::from_slice(worktree).map_err(|error| error.to_string())?;
    let identity = json!({"path":ASSIGNMENTS,"git_blob":blob,"sha256":sha256(worktree),"bytes":worktree.len(),
        "mode":"0644","index_stage":0});
    Ok((assignments, identity))
}

fn checked_assignments(root: &Path, records: &mut Vec<Value>) -> Result<(Value, Value)> {
    let path = root.join(ASSIGNMENTS);
    let metadata = fs::symlink_metadata(&path).map_err(|error| error.to_string())?;
    if !metadata.is_file() || metadata.len() > 128 * 1024 {
        return Err("O05 HTTP successor map must be a bounded regular file".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o777 != 0o644 {
            return Err("O05 HTTP successor map mode differs from the committed map".into());
        }
    }
    let blob = command(
        root,
        "git",
        &["rev-parse", &format!("HEAD:{ASSIGNMENTS}")],
        records,
    )?;
    let blob = blob.trim();
    let tree = command(
        root,
        "git",
        &["ls-tree", "-z", "HEAD", "--", ASSIGNMENTS],
        records,
    )?;
    let stage = command(
        root,
        "git",
        &["ls-files", "--stage", "-z", "--", ASSIGNMENTS],
        records,
    )?;
    let committed = command(root, "git", &["cat-file", "blob", blob], records)?;
    let worktree = fs::read(path).map_err(|error| error.to_string())?;
    verified_assignment_bytes(blob, &tree, &stage, committed.as_bytes(), &worktree)
}

fn method_receipt(id: &str) -> Option<&'static str> {
    let variant = id.strip_prefix(
        "tests/test_server.py::TestSearchEndpoint::test_searxng_routes_and_methods",
    )?;
    match variant {
        "[get-/]" => Some("http:root_get_json"),
        "[post-/]" => Some("http:root_post_json"),
        "[get-/search]" => Some("http:search_get_json"),
        "[post-/search]" => Some("http:search_post_json"),
        _ => None,
    }
}

fn archived_receipt(archive: &Value) -> Result<Value> {
    let raw = field(archive, "raw_receipt_utf8")?;
    if sha256(raw.as_bytes()) != field(&archive["binding"], "receipt_sha256")? {
        return Err("O05 T02 raw receipt digest drift".into());
    }
    serde_json::from_str(raw).map_err(|error| error.to_string())
}

fn health_predicates(receipt: &Value) -> Result<()> {
    if receipt["status"] != 200 {
        return Err("O05 expected an HTTP 200 for the health successor".into());
    }
    let health: Value =
        serde_json::from_str(field(receipt, "body")?).map_err(|error| error.to_string())?;
    field(&health, "status")?;
    field(&health, "version")?;
    if !health["engines"]["contract"].is_object() {
        return Err("O05 unobserved health engine is missing".into());
    }
    Ok(())
}

fn healthz_predicates(receipt: &Value) -> Result<()> {
    if receipt["status"] != 200
        || !field(&receipt["headers"], "content-type")?.starts_with("text/plain")
        || receipt["body"] != "OK"
    {
        return Err(
            "O05 healthz successor must return HTTP 200 and the exact plain-text OK body".into(),
        );
    }
    Ok(())
}

fn source_cache_predicates(receipts: &[Value]) -> Result<()> {
    let [cold, warm] = receipts else {
        return Err("O05 cache successor requires an exact response pair".into());
    };
    let mut urls = Vec::new();
    for (receipt, cached, calls) in [(cold, false, 1), (warm, true, 0)] {
        if receipt["status"] != 200 || receipt["engine_calls"] != calls {
            return Err("O05 canonical cache response or dispatch count differs".into());
        }
        let body = field(receipt, "body")?;
        let media = field(&receipt["headers"], "content-type")?;
        let data: Value = if media.starts_with("application/json") {
            serde_json::from_str(body).map_err(|error| error.to_string())?
        } else if media.starts_with("text/vnd.yaml+markdown") && body.contains("## Results Summary")
        {
            let (yaml, _) = body
                .split_once("---\n")
                .ok_or("O05 cache YAML summary boundary missing")?;
            serde_saphyr::from_str(yaml).map_err(|error| error.to_string())?
        } else {
            return Err("O05 canonical cache response media or YAML summary differs".into());
        };
        if data["meta"]["cached"].as_bool() != Some(cached) {
            return Err("O05 canonical cache hit marker differs".into());
        }
        let links = array(&data, "results")?
            .iter()
            .map(|result| field(result, "url").map(str::to_owned))
            .collect::<Result<Vec<_>>>()?;
        urls.push(links);
    }
    if urls[0].is_empty() || urls[0] != urls[1] {
        return Err("O05 canonical cache cold and warm result URLs differ".into());
    }
    Ok(())
}

fn parsed_url_predicate(receipt: &Value) -> Result<()> {
    let body: Value =
        serde_json::from_str(field(receipt, "body")?).map_err(|error| error.to_string())?;
    let contract: Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/searxng_api_contract.json"
    ))
    .map_err(|error| error.to_string())?;
    if receipt["status"] != 200
        || body["results"][0]["parsed_url"] != contract["config"]["parsed_url"]
    {
        return Err("O05 legacy result parsed URL differs from the pinned source".into());
    }
    Ok(())
}

fn t02_proof(keys: &[Value], source: &Value, actual: &Rows<'_>) -> Result<Vec<Value>> {
    let frozen = array(source, "native_evidence")?;
    let id = field(source, "source_node")?;
    if id.starts_with("tests/test_server.py::TestSearchEndpoint::test_searxng_routes_and_methods") {
        let expected = method_receipt(id).ok_or("O05 unknown source method/path case")?;
        if !matches!(keys, [key] if key.as_str() == Some(expected)) {
            return Err(format!(
                "O05 expected exact method/path receipt {expected} for {id}"
            ));
        }
    }
    let mut evidence = Vec::new();
    let mut receipts = Vec::new();
    let mut selected = BTreeSet::new();
    for key in keys {
        let key = key.as_str().ok_or("O05 invalid T02 receipt selection")?;
        if !selected.insert(key) || !frozen.iter().any(|item| item["native_completion"] == key) {
            return Err(format!("O05 duplicate or unmapped T02 receipt: {id} {key}"));
        }
        let archive = actual
            .get(key)
            .ok_or_else(|| format!("O05 missing T02 case {id} {key}"))?;
        receipts.push(archived_receipt(archive)?);
        evidence.push(
            json!({"case":key,"receipt_sha256":field(&archive["binding"],"receipt_sha256")?}),
        );
    }
    if evidence.is_empty() {
        return Err(format!("O05 empty T02 receipt selection for {id}"));
    }
    if id == "tests/test_server.py::TestHealthEndpoint::test_health_ok" {
        health_predicates(&receipts[0])?;
    } else if id == "tests/test_server.py::TestHealthEndpoint::test_healthz_is_searxng_compatible" {
        healthz_predicates(&receipts[0])?;
    } else if id.starts_with("tests/test_server.py::TestSearchEndpoint::test_cached_format[") {
        source_cache_predicates(&receipts)?;
    } else if id.starts_with("tests/test_searxng_api_contract.py::test_result_fields_are_required_but_slopsearx_extensions_are_allowed[") {
        parsed_url_predicate(&receipts[0])?;
    }
    Ok(evidence)
}

fn scoped(
    original: &Value,
    assignments: &Value,
    http: &Value,
    grants: &Value,
    tail: &Value,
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
    let tail = tail["records"]
        .as_object()
        .ok_or("O05 tail records missing")?;
    let mut t02_by_id = BTreeMap::new();
    for raw in t02 {
        let binding = &raw["binding"];
        let id = format!("{}:{}", field(binding, "kind")?, field(binding, "id")?);
        if t02_by_id.insert(id, raw).is_some() {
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
    let mut tail_keys = BTreeSet::new();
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
            "tail" => {
                tail_keys.insert(id);
                let receipt = tail
                    .get(id)
                    .ok_or_else(|| format!("O05 missing tail case {id}"))?;
                json!({"kind":field(receipt,"kind")?,"case":id,"receipt":field(receipt,"receipt")?})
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
        || tail_keys != tail.keys().map(String::as_str).collect()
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
    environment: &[(&str, &Path)],
    records: &mut Vec<Value>,
) -> Result<String> {
    let args = [
        "--exact",
        name,
        "--show-output",
        "--test-threads=1",
        "--include-ignored",
    ];
    let mut command = Command::new(binary);
    command.args(args).current_dir(root);
    command.envs(environment.iter().copied());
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
    Ok(stdout.into_owned())
}

pub(super) fn check(root: &Path, records: &mut Vec<Value>) -> Result<Value> {
    loopback::verify_current_isolation()?;
    let sources = current_sources(root, records)?;
    let original = load_json(&root.join(SOURCE_MAP))?;
    let (assignments, assignment_identity) = checked_assignments(root, records)?;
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
    let http = execution(
        &run_case(
            root,
            &http_test,
            HTTP_CASE,
            &[("T02_NATIVE_SERVER_BINARY", &fixture)],
            records,
        )?,
        "O05_HTTP ",
    )?;
    let grants = execution(
        &run_case(root, &grant_test, GRANT_CASE, &[], records)?,
        "O05_GRANTS ",
    )?;
    let tail = tail::check(root, &grant_test, &server, records)?;
    if http["binary_sha256"] != before[0]
        || grants["server_binary"].as_str().map(Path::new) != Some(server.as_path())
        || array(&http, "processes")?.len() != 5
        || !array(&http, "processes")?
            .iter()
            .all(|row| row["joined"] == true)
        || current_sources(root, records)? != sources
        || checked_assignments(root, records)? != (assignments.clone(), assignment_identity.clone())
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
    let scope = scoped(&original, &assignments, &http, &grants, &tail, t02)?;
    Ok(json!({
        "role":"o05-executed-native-http-replacements",
        "source_identities":sources,
        "assignment_map":assignment_identity,
        "fixture_sha256":before[0],"http_test_sha256":before[1],
        "grant_test_sha256":before[2],"server_sha256":before[3],
        "case_scope":scope,
        "http_proof":http, "grant_proof":grants, "tail_proof":tail
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn archive(receipt: &Value) -> Value {
        let raw = receipt.to_string();
        json!({"binding":{"receipt_sha256":sha256(raw.as_bytes())},"raw_receipt_utf8":raw})
    }

    #[test]
    fn refuses_health_with_missing_top_level_status_or_version_even_with_valid_digest() {
        let key = json!("family:mock3:unobserved-health");
        let source = json!({"source_node":"tests/test_server.py::TestHealthEndpoint::test_health_ok",
            "native_evidence":[{"native_completion":key}]});
        let valid =
            json!({"status":"ok","version":"0.1.0","engines":{"contract":{"status":"unknown"}}});
        let observed = |body: &Value| archive(&json!({"status":200,"body":body.to_string()}));
        let complete = observed(&valid);
        let rules = std::slice::from_ref(&key);
        assert!(
            t02_proof(
                rules,
                &source,
                &Rows::from([(key.as_str().unwrap(), &complete)])
            )
            .is_ok()
        );
        for field in ["status", "version"] {
            let mut body = valid.clone();
            body.as_object_mut().unwrap().remove(field);
            let missing = observed(&body);
            assert!(
                t02_proof(
                    rules,
                    &source,
                    &Rows::from([(key.as_str().unwrap(), &missing)])
                )
                .is_err()
            );
        }
    }

    #[test]
    fn refuses_cache_receipts_with_mutated_pair_identity_or_dispatch() {
        let receipt = |cached: bool, url: &str, calls: u64| {
            json!({"status":200,"engine_calls":calls,
                "headers":{"content-type":"application/json"},
                "body":json!({"meta":{"cached":cached},"results":[{"url":url}]}).to_string()
            })
        };
        let cold = receipt(false, "https://example.test/source", 1);
        let warm = receipt(true, "https://example.test/source", 0);
        assert!(source_cache_predicates(&[cold.clone(), warm]).is_ok());
        for bad in [
            receipt(false, "https://example.test/source", 0),
            receipt(true, "https://example.test/source", 1),
            receipt(true, "https://example.test/changed", 0),
        ] {
            assert!(source_cache_predicates(&[cold.clone(), bad]).is_err());
        }
    }

    #[test]
    fn healthz_rejects_wrong_mime_or_nonliteral_body() {
        let receipt =
            |media, body| json!({"status":200,"headers":{"content-type":media},"body":body});
        assert!(healthz_predicates(&receipt("text/plain; charset=utf-8", "OK")).is_ok());
        assert!(healthz_predicates(&receipt("text/html", "OK")).is_err());
        assert!(healthz_predicates(&receipt("text/plain", "OK\n")).is_err());
    }

    #[test]
    fn rejects_a_different_method_path_even_if_present_in_frozen_mapping() {
        let get = json!("http:root_get_json");
        let post = json!("http:search_post_json");
        let source = json!({"source_node":"tests/test_server.py::TestSearchEndpoint::test_searxng_routes_and_methods[get-/]",
            "native_evidence":[{"native_completion":get},{"native_completion":post}]});
        let get_archive = archive(&json!({"id":"root_get_json","status":200}));
        let post_archive = archive(&json!({"id":"search_post_json","status":200}));
        let actual = Rows::from([
            ("http:root_get_json", &get_archive),
            ("http:search_post_json", &post_archive),
        ]);
        assert!(t02_proof(std::slice::from_ref(&get), &source, &actual).is_ok());
        assert!(t02_proof(std::slice::from_ref(&post), &source, &actual).is_err());
        assert!(t02_proof(&[get, post], &source, &actual).is_err());
    }

    #[test]
    fn rejects_worktree_and_index_assignment_drift() {
        let blob = "original-map";
        let tree = format!("100644 blob {blob}\t{ASSIGNMENTS}\0");
        let index = format!("100644 {blob} 0\t{ASSIGNMENTS}\0");
        let source = br#"{"completed":162}"#;
        let replacement = br#"{"completed":162,"added":true}"#;
        let (_, identity) = verified_assignment_bytes(blob, &tree, &index, source, source).unwrap();
        assert_eq!(identity["sha256"], sha256(source));
        assert!(verified_assignment_bytes(blob, &tree, &index, source, replacement).is_err());
        let amended_index = format!("100644 new-map 0\t{ASSIGNMENTS}\0");
        assert!(
            verified_assignment_bytes(blob, &tree, &amended_index, source, replacement).is_err()
        );
        let unmerged = index.replace(" 0\t", " 2\t");
        assert!(verified_assignment_bytes(blob, &tree, &unmerged, source, source).is_err());
    }

    #[test]
    fn verifies_only_the_explicit_record_for_the_source_case() {
        let source = json!({"source_node":"tests/test_server.py::test_contract",
            "native_evidence":[{"native_completion":"http:contract"}]});
        let valid = archive(&json!({"status":200}));
        let other = archive(&json!({"status":400}));
        let actual = Rows::from([("http:contract", &valid), ("http:other", &other)]);
        let key = json!("http:contract");
        assert_eq!(
            t02_proof(std::slice::from_ref(&key), &source, &actual).unwrap(),
            [json!({"case":"http:contract","receipt_sha256":valid["binding"]["receipt_sha256"]})]
        );
        assert!(t02_proof(&[json!("http:other")], &source, &actual).is_err());
        assert!(t02_proof(std::slice::from_ref(&key), &source, &Rows::new()).is_err());
        assert!(t02_proof(&[key.clone(), key], &source, &actual).is_err());
    }
}
