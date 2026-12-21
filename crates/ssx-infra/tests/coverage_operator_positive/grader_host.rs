use super::*;

const EVIDENCE_BINARY: &str = env!("CARGO_BIN_EXE_ssx-coverage-evidence");

#[test]
#[ignore = "requires the hosted disposable Linux network with verified no egress"]
fn shipped_grader_uses_one_shot_synthetic_host_with_terminal_controls() {
    assert_private_network();
    let scratch = Scratch::new();
    fs::set_permissions(&scratch.0, fs::Permissions::from_mode(0o700)).unwrap();
    let namespace = fs::read_link("/proc/self/ns/net").unwrap();
    let executable = sha256(&fs::read(EVIDENCE_BINARY).unwrap());
    let packet_id = sha256(b"synthetic-reference-source");
    let schema = json!({"type":"object","additionalProperties":false});
    let packet = |required| {
        json!({"schema":"coverage-assessment-model-packet/1","packet_id":packet_id,
        "role":"source","model_input":{"model_call_required":required},"output_schema":schema})
    };
    let response = scratch.0.join("response.json");
    let response_sha = write_private(&response, b"{ }");
    let policy = json!({"schema":"coverage-native-tool-policy/1",
        "disabled_features":[
            "apps","browser_use","browser_use_external","browser_use_full_cdp_access","code_mode",
            "code_mode_host","computer_use","goals","hooks","image_generation","in_app_browser","memories",
            "multi_agent","plugins","remote_plugin","shell_snapshot","shell_tool","skill_mcp_dependency_install",
            "skill_search","tool_call_mcp_elicitation","tool_suggest","unified_exec","workspace_dependencies"
        ],"disabled_mcp_server_ids":[],"dynamic_tools":[],
        "config_tool_controls":{"web_search":"disabled","tools.view_image":false}
    });
    let mut passed = serde_json::Map::new();
    for (mode, required, timeout, error) in [
        ("complete", true, 5_000, None),
        (
            "missing_final",
            true,
            5_000,
            Some("required host event missing"),
        ),
        (
            "duplicate_delivery",
            true,
            5_000,
            Some("duplicate host item"),
        ),
        ("wait", true, 50, Some("deadline exceeded")),
        ("complete", false, 5_000, None),
    ] {
        let name = if required { mode } else { "no_call" };
        let packet_path = scratch.0.join(format!("{name}-packet.json"));
        let packet_sha = write_private(&packet_path, &canonical(&packet(required)));
        let manifest_path = scratch.0.join(format!("{name}-manifest.json"));
        let manifest_sha = write_private(
            &manifest_path,
            &canonical(&json!({
                "schema":"slopsearx-o08-synthetic-host-operation/1","namespace":namespace,
                "packet":{"path":packet_path,"sha256":packet_sha},"response":{"path":response,"sha256":response_sha},
                "mode":mode,"timeout_ms":timeout,"expected":{
                    "stage_uuid":"00000000-0000-0000-0000-000000000001","phase":"references",
                    "packet_id":packet_id,"model":"gpt-6.1-sol","model_catalog_row_sha256":null,
                    "model_catalog_response_sha256":"1".repeat(64),"tool_policy":policy,"cli_executable_sha256":executable,
                    "cli_version":"synthetic-host-fixture/1","output_schema":schema
                }
            })),
        );
        let bundle = scratch.0.join(name);
        let invoke = || {
            Command::new(EVIDENCE_BINARY)
                .arg("run-synthetic-grader")
                .arg("--manifest")
                .arg(&manifest_path)
                .args(["--manifest-sha256", &manifest_sha])
                .arg("--bundle")
                .arg(&bundle)
                .output()
                .unwrap()
        };
        let run = invoke();
        match error {
            Some(error) => {
                assert!(!run.status.success());
                let diagnostic = String::from_utf8_lossy(&run.stderr);
                assert!(diagnostic.contains(error), "{name}: {diagnostic}");
                assert!(bundle.join("dispatch-claim.json").is_file());
                assert!(!bundle.join("result.json").exists());
            }
            None if required => {
                assert!(
                    run.status.success(),
                    "{name}: {}",
                    String::from_utf8_lossy(&run.stderr)
                );
                assert!(bundle.join("transcript.json").is_file());
                assert!(bundle.join("result.json").is_file());
            }
            None => {
                assert!(
                    run.status.success(),
                    "{name}: {}",
                    String::from_utf8_lossy(&run.stderr)
                );
                let result: Value = serde_json::from_slice(&run.stdout).unwrap();
                assert_eq!(result["process_created"], false);
                assert!(!bundle.exists());
            }
        }
        if required {
            assert!(
                !invoke().status.success(),
                "{name}: the invocation claim must be one-shot"
            );
        }
        passed.insert(name.into(), json!(true));
    }
    let evidence = PathBuf::from(std::env::var_os("SSX_O07_EVIDENCE").unwrap());
    write_private(
        &evidence.join("O08-synthetic-grader.json"),
        &canonical(&json!({
            "schema":"slopsearx-o08-synthetic-grader-proof/1","binary_sha256":executable,
            "private_network_verified":true,"controls":passed,"external_provider_calls":0
        })),
    );
}
