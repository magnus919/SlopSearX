//! Verify the specific native witnesses for the final eight HTTP source nodes.
use super::{artifact, execution, field, run_case, sha, sha256};
use crate::{Result, command, load_json, t08a};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

const PORTAL_CASE: &str = "inherited_scope_and_date_journeys_cover_all_16_literal_assertions";
const PACKAGED_CASE: &str = "o05_tail::packaged_startup_credential_budget_and_publication_dates";
const HANDLER_CASE: &str = "native_payload_and_abnormal_search_accounting";
const FROZEN_SOURCE: &str = "docs/rust-rewrite/t02/original-bindings.json";

fn compile(
    root: &Path,
    cargo_args: &[&str],
    name: &str,
    kind: &str,
    records: &mut Vec<Value>,
) -> Result<PathBuf> {
    let stdout = command(root, "cargo", cargo_args, records)?;
    let binary = artifact(&stdout, name, kind)?;
    t08a::runtime_audit(root, &binary, records)?;
    Ok(binary)
}

fn local_file(path: &Path) -> Result<Vec<u8>> {
    let metadata = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !metadata.is_file() || metadata.len() > 256 * 1024 {
        return Err(format!(
            "O05 portal receipt is not a bounded regular file: {}",
            path.display()
        ));
    }
    fs::read(path).map_err(|e| e.to_string())
}

fn portal_evidence(
    root: &Path,
    output: &str,
    temp: &Path,
    binary: &Path,
    digest: &str,
) -> Result<Value> {
    let terminal = execution(output, "T03_TERMINAL ")?;
    let terminal_path = Path::new(field(&terminal, "path")?);
    let directory = terminal_path
        .parent()
        .ok_or("O05 portal receipt directory missing")?;
    if terminal_path.file_name().and_then(|name| name.to_str()) != Some("terminal.json")
        || directory.parent() != Some(temp)
        || !directory
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("t03-inherited-"))
        || directory.canonicalize().map_err(|e| e.to_string())? != directory
    {
        return Err("O05 portal receipt did not originate in the owned fixture directory".into());
    }
    let raw = local_file(terminal_path)?;
    let joined: Value = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
    if sha256(&raw) != field(&terminal, "sha256")?
        || joined != json!({"child_joined":true,"child_exit_success":true,"engine_calls":3})
    {
        return Err("O05 portal fixture did not preserve its verified terminal receipt".into());
    }
    let startup: Value =
        serde_json::from_slice(&local_file(&directory.join("process-start.json"))?)
            .map_err(|e| e.to_string())?;
    if Path::new(field(&startup, "binary")?) != binary
        || startup["binary_sha256"] != digest
        || startup["startup"]["mode"] != "offline-t03-fixture"
        || startup["startup"]["renderer"] != "PublicPortal"
    {
        return Err("O05 portal process binary or renderer identity differs".into());
    }

    let captured = output
        .lines()
        .filter_map(|line| line.strip_prefix("T03_BINDING "))
        .map(|line| serde_json::from_str::<Value>(line).map_err(|e| e.to_string()))
        .collect::<Result<Vec<_>>>()?;
    let [scope, date] = captured.as_slice() else {
        return Err("O05 portal must return exactly two original request receipts".into());
    };
    let mut wire = BTreeMap::new();
    for (binding, id, target) in [
        (
            scope,
            "inherited-scope",
            "/search?q=test&categories=general&pageno=2&time_range=month",
        ),
        (
            date,
            "inherited-date",
            "/search?q=climate&engines=openalex&date_from=2024-02-29",
        ),
    ] {
        let path = directory.join(format!("{id}.json"));
        if field(binding, "id")? != id || Path::new(field(binding, "receipt")?) != path {
            return Err(format!(
                "O05 portal receipt does not name the exact request {id}"
            ));
        }
        let raw = local_file(&path)?;
        let observed: Value = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
        if sha256(&raw) != field(binding, "sha256")?
            || observed["id"] != id
            || observed["target"] != target
            || observed["method"] != "GET"
            || observed["status"] != 200
            || binding["status"] != observed["status"]
            || binding["engine_call_delta"] != observed["engine_call_delta"]
            || !field(&observed["headers"], "content-type")?.starts_with("text/html")
        {
            return Err(format!("O05 portal wire identity differs for {id}"));
        }
        wire.insert(id, observed);
    }
    if wire
        .values()
        .filter_map(|value| value["engine_call_delta"].as_u64())
        .sum::<u64>()
        != 3
    {
        return Err("O05 portal request call counts do not match the joined process".into());
    }

    let recorded: Value =
        serde_json::from_slice(&local_file(&directory.join("source-assertions.json"))?)
            .map_err(|e| e.to_string())?;
    let frozen = load_json(&root.join(FROZEN_SOURCE))?;
    let expected = frozen["bindings"]
        .as_array()
        .ok_or("O05 frozen T03 source rows missing")?
        .iter()
        .filter(|row| row["owner"] == "T03")
        .collect::<Vec<_>>();
    if expected.len() != 2 || recorded != json!(expected) {
        return Err("O05 portal did not execute the two original T03 source bindings".into());
    }
    Ok(
        json!({"case":PORTAL_CASE,"startup":startup,"terminal":joined,"wire":wire,"frozen":recorded}),
    )
}

fn metric_delta(value: &Value) -> bool {
    if value["propagated"] != true {
        return false;
    }
    let (Some(before), Some(after)) = (value["before"].as_array(), value["after"].as_array())
    else {
        return false;
    };
    before.len() == 2
        && after.len() == 2
        && before.iter().zip(after).all(|(before, after)| {
            before
                .as_u64()
                .and_then(|count| count.checked_add(1))
                .is_some_and(|expected| after.as_u64() == Some(expected))
        })
}

fn handler_evidence(result: &Value) -> Result<()> {
    let payload = &result["payload"];
    if !metric_delta(&result["panic"])
        || !metric_delta(&result["abort"])
        || result["panic"]["after"] != result["abort"]["before"]
        || payload
            != &json!({
                "status":200,"source_codepoint":0xd800,"dispatch_count":1,
                "ordinary_projection_rejected":true,"listener_joined":true,
                "payload":{"domain":"security","type":"vulnerability","data":{"note":"\u{fffd}"}}
            })
    {
        return Err("O05 raw payload or separate panic/abort HTTP metric proof differs".into());
    }
    Ok(())
}

fn packaged_evidence(result: &Value, server: &Path) -> Result<()> {
    let date = &result["date"];
    let credential = &result["credential"];
    let budget = &result["budget"];
    if Path::new(field(result, "server_binary")?) != server
        || result["graceful_joins"] != 1
        || date
            != &json!({
                "status":200,"published_dates":["2024-02-29"],"engine_status":"ok","enforcement":"enforced",
                "input_dates":["2024-02-28","2024-02-29","2024-03-01",null,"bad"],
                "outbound":{"engine":"openalex","query":"climate","path":"/scholarly/works",
                    "filter":"from_publication_date:2024-02-29,to_publication_date:2024-02-29","matching_credential":false}
            })
        || credential
            != &json!({
                "status":200,"engine_status":"ok","public_output_redacted":true,
                "outbound":{"engine":"brave","query":"brave-credential","path":"/res/v1/web/search",
                    "filter":null,"matching_credential":true}
            })
        || budget["startup"] != json!([5, "free", 2])
        || budget["changed"] != json!([1, "paid", 0])
        || budget["before"] != json!({"status":200,"engine":"openalex","coverage_warning":true})
        || budget["after"] != budget["before"]
        || budget["source_reads"] != 1
        || budget["in_process_joins"] != 2
        || budget["context_before"] != json!({"engines":["openalex"],"coverage_warning":true})
        || budget["context_after"] != budget["context_before"]
        || budget["context_restart"] != json!({"engines":["brave"],"coverage_warning":false})
        || budget["live_reresolve_engines"] != json!(["brave"])
        || budget["restart"] != json!({"status":200,"engine":"brave","coverage_warning":false})
        || budget["outbound"]
            != json!([
                {"engine":"openalex","query":"budget-before","path":"/scholarly/works","filter":null,"matching_credential":false},
                {"engine":"openalex","query":"budget-after","path":"/scholarly/works","filter":null,"matching_credential":false},
                {"engine":"brave","query":"budget-restarted","path":"/res/v1/web/search","filter":null,"matching_credential":true}
            ])
    {
        return Err(
            "O05 packaged date, credential, routing budget or shutdown proof differs".into(),
        );
    }
    Ok(())
}

pub(super) fn check(
    root: &Path,
    packaged_test: &Path,
    server: &Path,
    records: &mut Vec<Value>,
) -> Result<Value> {
    let t03_fixture = compile(
        root,
        &[
            "build",
            "--locked",
            "-p",
            "ssx-http",
            "--example",
            "t03_fixture",
            "--message-format=json-render-diagnostics",
        ],
        "t03_fixture",
        "example",
        records,
    )?;
    let t03_test = compile(
        root,
        &[
            "test",
            "--locked",
            "-p",
            "ssx-http",
            "--test",
            "t03",
            "--no-run",
            "--message-format=json-render-diagnostics",
        ],
        "t03",
        "test",
        records,
    )?;
    let handler_test = compile(
        root,
        &[
            "test",
            "--locked",
            "-p",
            "ssx-http",
            "--test",
            "o05_handler",
            "--no-run",
            "--message-format=json-render-diagnostics",
        ],
        "o05_handler",
        "test",
        records,
    )?;
    let images = [&t03_fixture, &t03_test, &handler_test];
    let before = images
        .iter()
        .map(|path| sha(path))
        .collect::<Result<Vec<_>>>()?;
    let temp = PathBuf::from(
        std::env::var_os("SLOPSEARX_TEST_TEMP_ROOT")
            .ok_or("O05 owned portal evidence root required")?,
    );
    let temp = temp.canonicalize().map_err(|e| e.to_string())?;
    let portal = portal_evidence(
        root,
        &run_case(
            root,
            &t03_test,
            PORTAL_CASE,
            &[
                ("T03_NATIVE_SERVER_BINARY", &t03_fixture),
                ("T03_EVIDENCE_DIR", &temp),
            ],
            records,
        )?,
        &temp,
        &t03_fixture,
        &before[0],
    )?;
    let packaged = execution(
        &run_case(root, packaged_test, PACKAGED_CASE, &[], records)?,
        "O05_PACKAGED_TAIL ",
    )?;
    packaged_evidence(&packaged, server)?;
    let handler = execution(
        &run_case(root, &handler_test, HANDLER_CASE, &[], records)?,
        "O05_HANDLER ",
    )?;
    handler_evidence(&handler)?;
    if images
        .iter()
        .map(|path| sha(path))
        .collect::<Result<Vec<_>>>()?
        != before
    {
        return Err("O05 tail executable identity changed during execution".into());
    }

    let rows = BTreeMap::from([
        (
            "tests/test_server.py::TestSearchEndpoint::test_html_results_expose_capability_aware_scope_and_pagination",
            json!({"kind":"o05-portal","receipt":"inherited-scope"}),
        ),
        (
            "tests/test_server.py::test_portal_keeps_absolute_bounds_in_forms_and_machine_links",
            json!({"kind":"o05-portal","receipt":"inherited-date"}),
        ),
        (
            "tests/test_server.py::test_http_dates_reach_real_openalex_and_preserve_publication_dates",
            json!({"kind":"o05-startup","receipt":"date"}),
        ),
        (
            "tests/test_server.py::TestEngineConfigPropagation::test_env_var_api_key_flows_to_adapter",
            json!({"kind":"o05-startup","receipt":"credential"}),
        ),
        (
            "tests/test_server.py::TestRoutingBudgetFrozen::test_runtime_env_change_does_not_alter_budget",
            json!({"kind":"o05-startup","receipt":"budget"}),
        ),
        (
            "tests/test_server.py::TestSearchEndpoint::test_lone_surrogate_payload_does_not_500",
            json!({"kind":"o05-handler","receipt":"payload"}),
        ),
        (
            "tests/test_server.py::test_completed_search_records_unhandled_failure_without_swallowing[False]",
            json!({"kind":"o05-handler","receipt":"panic"}),
        ),
        (
            "tests/test_server.py::test_completed_search_records_unhandled_failure_without_swallowing[True]",
            json!({"kind":"o05-handler","receipt":"abort"}),
        ),
    ]);
    Ok(json!({
        "records":rows,"portal":portal,"packaged":packaged,"handler":handler,
        "t03_fixture_sha256":before[0],"t03_test_sha256":before[1],"handler_test_sha256":before[2]
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abnormal_metrics_cannot_share_an_aggregate_or_swallow_failure() {
        let good = json!({"propagated":true,"before":[2,2],"after":[3,3]});
        assert!(metric_delta(&good));
        for bad in [
            json!({"propagated":false,"before":[2,2],"after":[3,3]}),
            json!({"propagated":true,"before":[2,2],"after":[4,4]}),
            json!({"propagated":true,"before":[2,2],"after":[3,2]}),
            json!({"propagated":true,"before":[2],"after":[3]}),
        ] {
            assert!(!metric_delta(&bad));
        }
    }
}
