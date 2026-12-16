//! Serial execution of an independently verified answer handoff.
use super::{
    answer_pairs, answer_replay,
    answer_stage::{self, VerifiedAnswerHandoff},
    answer_wire,
    frozen_request_ledger::{canonical_document, write_capture_file},
    intent_replay::canonical,
    saved_package::{DIRECTORY_FLAGS, directory_stat},
    transport::digest,
};
use nix::{
    dir::Dir,
    sys::stat::{Mode, mkdirat},
    unistd::{fsync, geteuid},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    io::Read,
    path::Path,
    time::{Duration, Instant},
};
use url::Url;

/// Hash the running image, even if its pathname is replaced after exec.
fn running_executable_sha256() -> Result<String, String> {
    // Linux provides a descriptor to the executing inode. Never fall back to
    // current_exe on Linux, since that path can name a replacement image.
    #[cfg(target_os = "linux")]
    let file = std::fs::File::open("/proc/self/exe").map_err(|e| e.to_string())?;
    #[cfg(not(target_os = "linux"))]
    let file = std::fs::File::open(std::env::current_exe().map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;

    // Match the native acquisition executable bound.
    const LIMIT: u64 = 256 * 1024 * 1024;
    let metadata = file.metadata().map_err(|e| e.to_string())?;
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > LIMIT {
        return Err("answer executable exceeds its bound".into());
    }
    let mut reader = file.take(LIMIT + 1);
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 16 * 1024];
    loop {
        let n = reader.read(&mut buffer).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    if LIMIT + 1 - reader.limit() != metadata.len() {
        return Err("answer executable size changed".into());
    }
    Ok(hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

// Keep the flat binary source inventory explicit at compile time. The independent
// Python inventory test rejects missing, duplicate, nested, and unexpected files.
macro_rules! replay_sources {
    ($($name:literal),+ $(,)?) => {{
        let mut entries = serde_json::Map::new();
        $(entries.insert($name.to_owned(), json!(digest(include_bytes!($name))));)+
        Value::Object(entries)
    }};
}

/// Fingerprint the full replay binary source scope and its direct local inputs.
/// The separately pinned executable covers the compiled image and dependencies.
pub(super) fn source_sha256() -> Result<String, String> {
    let mut source = replay_sources!(
        "acquisition.rs",
        "acquisition_archive.rs",
        "acquisition_authority.rs",
        "acquisition_cooldown.rs",
        "acquisition_execution.rs",
        "acquisition_guard.rs",
        "acquisition_live_pools.rs",
        "acquisition_live_stage.rs",
        "acquisition_live_terminal.rs",
        "acquisition_stage.rs",
        "acquisition_wire.rs",
        "answer_authority.rs",
        "answer_coordinator.rs",
        "answer_pairs.rs",
        "answer_replay.rs",
        "answer_stage.rs",
        "answer_wire.rs",
        "capture_artifacts.rs",
        "capture_authority.rs",
        "capture_body.rs",
        "capture_contexts.rs",
        "capture_execution.rs",
        "capture_http.rs",
        "capture_live.rs",
        "capture_schedule.rs",
        "coverage_request.rs",
        "coverage_response.rs",
        "frozen_collection_receipts.rs",
        "frozen_collection_selector.rs",
        "frozen_pipeline.rs",
        "frozen_pools.rs",
        "frozen_request_ledger.rs",
        "guarded_driver.rs",
        "intent_replay.rs",
        "main.rs",
        "offline_stage.rs",
        "operator_checkout.rs",
        "operator_frozen_data.json",
        "operator_frozen_data.rs",
        "operator_inputs.rs",
        "owned_wire.rs",
        "response_archive.rs",
        "saved_package.rs",
        "selector_inputs.rs",
        "selector_stage.rs",
        "selector_wire.rs",
        "study_preflight.rs",
        "transport.rs",
        "w0_request.rs",
        "w0_response.rs",
    );
    let external: &[(&str, &[u8])] = &[
        (
            "crates/ssx-infra/src/coverage_collection.rs",
            include_bytes!("../../coverage_collection.rs"),
        ),
        (
            "crates/ssx-infra/src/coverage_collection/frozen_clock.rs",
            include_bytes!("../../coverage_collection/frozen_clock.rs"),
        ),
        (
            "crates/ssx-infra/src/coverage_guarded_driver.rs",
            include_bytes!("../../coverage_guarded_driver.rs"),
        ),
        (
            "docs/experiments/evidence/EXP-100/answerer-prompt.txt",
            include_bytes!("../../../../../docs/experiments/evidence/EXP-100/answerer-prompt.txt"),
        ),
        (
            "docs/experiments/evidence/coverage-first-study/draft-v2/selector-readiness-inputs.json",
            include_bytes!(
                "../../../../../docs/experiments/evidence/coverage-first-study/draft-v2/selector-readiness-inputs.json"
            ),
        ),
        (
            "docs/experiments/evidence/coverage-first-study/saved-development-method-materials/protocol.json",
            include_bytes!(
                "../../../../../docs/experiments/evidence/coverage-first-study/saved-development-method-materials/protocol.json"
            ),
        ),
    ];
    let entries = source
        .as_object_mut()
        .ok_or("answer source inventory invalid")?;
    for (key, bytes) in external {
        if entries
            .insert((*key).to_owned(), json!(digest(bytes)))
            .is_some()
        {
            return Err("duplicate answer source inventory key".into());
        }
    }
    Ok(digest(&canonical(&source)?))
}

fn open_root(path: &Path) -> Result<Dir, String> {
    let dir = Dir::open(path, DIRECTORY_FLAGS, Mode::empty()).map_err(|e| e.to_string())?;
    // directory_stat enforces mode 0700 on the opened directory.
    let stat = directory_stat(&dir)?;
    if stat.st_uid != geteuid().as_raw() {
        return Err("answer root owner mismatch".into());
    }
    Ok(dir)
}

fn child(parent: &Dir, name: &str, exclusive: bool) -> Result<Dir, String> {
    match mkdirat(parent, name, Mode::S_IRWXU) {
        Ok(()) => fsync(parent).map_err(|e| e.to_string())?,
        Err(nix::errno::Errno::EEXIST) if !exclusive => (),
        Err(e) => return Err(e.to_string()),
    }
    let dir =
        Dir::openat(parent, name, DIRECTORY_FLAGS, Mode::empty()).map_err(|e| e.to_string())?;
    let stat = directory_stat(&dir)?;
    if stat.st_uid != geteuid().as_raw() {
        return Err("answer directory owner mismatch".into());
    }
    Ok(dir)
}

fn select_private_address(
    addresses: &[std::net::SocketAddr],
    expected_pin: &str,
) -> Result<std::net::IpAddr, String> {
    if addresses.is_empty()
        || addresses
            .iter()
            .any(|a| !answer_wire::private_address(a.ip()))
    {
        return Err("answer destination not private".into());
    }
    for address in addresses {
        let pin = digest(&canonical(
            &json!({"address":address.ip().to_string(),"port":address.port()}),
        )?);
        if pin == expected_pin {
            return Ok(address.ip());
        }
    }
    Err("answer destination pin mismatch".into())
}

async fn destination(
    endpoint: &str,
    mode: &str,
    expected_pin: &str,
    budget: Duration,
) -> Result<(String, Option<String>, String), String> {
    let base = endpoint.trim_end_matches('/');
    let target = if base.ends_with("/chat/completions") {
        base.to_owned()
    } else if base.ends_with("/v1") {
        format!("{base}/chat/completions")
    } else {
        format!("{base}/v1/chat/completions")
    };
    let mut url = Url::parse(&target).map_err(|_| "answer endpoint invalid")?;
    if mode == "https-required" && url.scheme() == "https" {
        return Ok((
            url.to_string(),
            None,
            digest(&canonical(&json!({"mode":"https-required"}))?),
        ));
    }
    if mode != "trusted-private-http" || url.scheme() != "http" {
        return Err("answer endpoint mode mismatch".into());
    }
    let host = url
        .host_str()
        .ok_or("answer endpoint host missing")?
        .trim_matches(['[', ']']);
    let port = url
        .port_or_known_default()
        .ok_or("answer endpoint port missing")?;
    let addresses = tokio::time::timeout(
        Duration::from_secs(3).min(budget),
        tokio::net::lookup_host((host, port)),
    )
    .await
    .map_err(|_| "answer destination resolution timed out")?
    .map_err(|_| "answer destination resolution failed")?
    .collect::<Vec<_>>();
    let ip = select_private_address(&addresses, expected_pin)?;
    let authority = base
        .split_once("://")
        .and_then(|(_, tail)| tail.split('/').next())
        .ok_or("answer endpoint authority missing")?
        .to_owned();
    url.set_ip_host(ip)
        .map_err(|_| "answer destination invalid")?;
    let pin = digest(&canonical(&json!({"address":ip.to_string(),"port":port}))?);
    Ok((url.to_string(), Some(authority), pin))
}

pub(super) async fn execute(h: VerifiedAnswerHandoff) -> Result<Value, String> {
    // The handoff verifier compiles and binds this schedule once, before issuing the handoff.
    let operations = &h.operations;
    let manifest: Value =
        serde_json::from_slice(&h.manifest).map_err(|_| "answer manifest invalid")?;
    let rows = manifest["operations"]
        .as_array()
        .ok_or("answer manifest missing operations")?;
    let material: Value =
        serde_json::from_slice(&h.material).map_err(|_| "answer material invalid")?;
    let tasks = material["tasks"].as_array().ok_or("answer tasks missing")?;
    if operations.len() != answer_wire::MAX_CALLS
        || rows.len() != operations.len()
        || h.bindings.operation_ids.len() != operations.len()
        || tasks.len() * 2 + 2 != operations.len()
    {
        return Err("answer execution schedule count mismatch".into());
    }
    let permit = std::str::from_utf8(&h.permit).map_err(|_| "answer permit invalid")?;
    let manifest_text = std::str::from_utf8(&h.manifest).map_err(|_| "answer manifest invalid")?;
    let key_bytes = answer_stage::read_private_file(&h.key_path, 16_384, true)?;
    let key = std::str::from_utf8(&key_bytes)
        .map_err(|_| "answer key invalid")?
        .trim_end_matches(['\r', '\n']);
    if key.is_empty()
        || key.trim() != key
        || key.contains(['\r', '\n'])
        || h.manifest.windows(key.len()).any(|w| w == key.as_bytes())
        || operations.iter().any(|op| {
            op["request_json"]
                .as_str()
                .is_some_and(|body| body.contains(key))
        })
    {
        return Err("answer key invalid or reflected in material".into());
    }
    let budget = answer_stage::stage_remaining(&h.clock)?;
    let (dial, host, resolved_pin) = destination(
        &h.endpoint,
        &h.bindings.endpoint_security_mode,
        &h.bindings.resolved_destination_sha256,
        budget,
    )
    .await?;
    let producer_sha = source_sha256()?;
    let controls_sha = digest(include_bytes!("answer_wire.rs"));
    let executable_sha = running_executable_sha256()?;
    if resolved_pin != h.bindings.resolved_destination_sha256 {
        return Err("answer destination differs from issuer binding".into());
    }
    let root = |name: &str| {
        h.directories
            .get(name)
            .ok_or_else(|| format!("answer root {name} missing"))
    };
    let lease_path = root("lease_root")?;
    let leases = open_root(lease_path)?;
    let archives = open_root(root("answer_archive")?)?;
    let results = open_root(root("answer_results")?)?;
    answer_stage::stage_remaining(&h.clock)?;
    let stage_claim = canonical(&json!({"schema":"coverage-answer-one-shot-claim/1",
        "stage_uuid":h.bindings.stage_uuid,"permit_sha256":h.permit_sha256,
        "operation_manifest_sha256":digest(&h.manifest)}))?;
    write_capture_file(
        &leases,
        &format!("{}.answer-stage.claim.json", h.bindings.stage_uuid),
        &stage_claim,
    )?;
    let mut terminal = None;
    let mut output = Vec::new();
    let mut lease_pins = Vec::new();
    let mut calls = 0;
    let mut controls = Vec::new();
    for (index, (op, row)) in operations.iter().zip(rows).enumerate() {
        let id = op["operation_id"]
            .as_str()
            .ok_or("answer operation missing")?;
        if terminal.is_none() && answer_stage::stage_remaining(&h.clock).is_err() {
            terminal = Some("answer-stage-deadline");
        }
        if let Some(reason) = terminal {
            output.push(json!({"operation_id":id,"task_id":row["task_id"],"arm":row["arm"],
                "status":"not-invoked-after-terminal-stop","terminal_reason":reason,"usage_status":"unavailable"}));
            continue;
        }
        let body = op["request_json"]
            .as_str()
            .ok_or("answer request missing")?;
        let request_pin = digest(body.as_bytes());
        let lease_name = digest(&canonical(&json!([
            "answer-execution",
            h.bindings.stage_uuid,
            id
        ]))?);
        let lease = canonical(
            &json!({"schema":"coverage-local-one-shot-lease/1","scope":"answer-execution",
            "status":"consumed","stage_uuid":h.bindings.stage_uuid,"operation_id":id,
            "request_sha256":request_pin,"permit_sha256":h.permit_sha256}),
        )?;
        // A failed exclusive claim permanently stops the stage.
        if write_capture_file(&leases, &format!("{lease_name}.lease.json"), &lease).is_err() {
            terminal = Some("answer-operation-lease-failed");
            output.push(json!({"operation_id":id,"task_id":row["task_id"],"arm":row["arm"],
                "status":"lease-failed","terminal_reason":"answer-operation-lease-failed","usage_status":"unavailable"}));
            continue;
        }
        let lease_pin = digest(&lease);
        lease_pins.push(lease_pin.clone());
        let Ok(budget) = answer_stage::stage_remaining(&h.clock) else {
            terminal = Some("answer-stage-deadline");
            output.push(json!({"operation_id":id,"task_id":row["task_id"],"arm":row["arm"],
                "status":"not-invoked-after-terminal-stop","terminal_reason":"answer-stage-deadline","usage_status":"unavailable"}));
            continue;
        };
        let deadline = Instant::now()
            .checked_add(budget)
            .ok_or("answer deadline overflow")?;
        let result = answer_wire::coordinated(
            answer_wire::DispatchSpec {
                permit,
                permit_pin: &h.permit_sha256,
                manifest: manifest_text,
                operation: id,
                lease_pin: &lease_pin,
                body,
                endpoint: &h.endpoint,
                dial: &dial,
                host: host.as_deref(),
                key,
            },
            lease_path,
            deadline,
        )
        .await;
        let result = match result {
            Ok(result) => result,
            Err(_) => {
                terminal = Some("answer-wire-admission-failed");
                output.push(json!({"operation_id":id,"task_id":row["task_id"],"arm":row["arm"],
                    "status":"admission-failed","terminal_reason":"answer-wire-admission-failed","usage_status":"unavailable"}));
                continue;
            }
        };
        if result.dispatched {
            calls += 1;
            controls.push(
                json!({"operation_id":id,"sequence":index+1,"request_sha256":request_pin,
                "timeout_seconds_applied":result.timeout_milliseconds.map(|ms| ms as f64 / 1000.0),
                "transport_dispatch_count":1}),
            );
        }
        let complete = result.outcome == "complete";
        let receipt = json!({"schema":"intent-ranking-response-archive/1","stage_uuid":h.bindings.stage_uuid,
            "operation_id":id,"request_body_sha256":request_pin,"source_revision":h.bindings.source_revision,
            "complete":complete,"status":result.outcome,"http_status":result.status,
            "response_body_sha256":digest(&result.body),"response_body_bytes":result.body.len()});
        // Python archive receipts use a trailing newline.
        let receipt_bytes = canonical_document(&receipt)?;
        let archive_write = (|| -> Result<(), String> {
            let stage_dir = child(&archives, &h.bindings.stage_uuid, false)?;
            let slot = child(&stage_dir, id, true)?;
            write_capture_file(&slot, "response.bin", &result.body)?;
            write_capture_file(&slot, "receipt.json", &receipt_bytes)
        })();
        if archive_write.is_err() {
            terminal = Some("answer-archive-write-failed");
            output.push(
                json!({"operation_id":id,"task_id":row["task_id"],"arm":row["arm"],
                "status":"archive-failed","terminal_reason":"answer-archive-write-failed",
                "http_status":result.status,"usage_status":"unavailable"}),
            );
            continue;
        }
        let receipt_pin = digest(&receipt_bytes);
        let mut record = json!({"operation_id":id,"task_id":row["task_id"],"arm":row["arm"],
            "status":result.outcome,"http_status":result.status,"response_bytes":result.body.len(),
            "archive_receipt_sha256":receipt_pin,"usage_status":"unavailable"});
        if !complete {
            terminal = Some("answer-transport-or-response-error");
        } else {
            record["response_sha256"] = digest(&result.body).into();
            let task = if index < 2 {
                None
            } else {
                tasks.get((index - 2) / 2)
            };
            let arm = task.and_then(|t| t["answers"].get((index - 2) % 2));
            let replay = answer_replay::replay_registered(
                root("answer_archive")?,
                &receipt_pin,
                &h.bindings,
                id,
                &request_pin,
                task,
                arm,
            );
            let replay = match replay {
                Ok(replay) => replay,
                Err(_) => {
                    terminal = Some("answer-archive-replay-failed");
                    record["status"] = "invalid-answer-output".into();
                    record["terminal_reason"] = "answer-archive-replay-failed".into();
                    output.push(record);
                    continue;
                }
            };
            let status = replay["status"]
                .as_str()
                .ok_or("answer replay status missing")?;
            record["status"] = status.into();
            record["usage_status"] = replay["usage_status"].clone();
            if let Some(usage) = replay["provider_usage"]
                .as_object()
                .filter(|v| !v.is_empty())
            {
                // The replay protocol transports counts as decimal strings. The
                // shared result inventory carries JSON integers.
                let counts = usage
                    .iter()
                    .map(|(name, value)| {
                        let count = value
                            .as_str()
                            .and_then(|v| v.parse::<u64>().ok())
                            .ok_or("answer usage count outside native inventory range")?;
                        Ok((name.clone(), Value::from(count)))
                    })
                    .collect::<Result<serde_json::Map<_, _>, &str>>();
                match counts {
                    Ok(counts) => record["provider_usage"] = Value::Object(counts),
                    Err(_) => {
                        terminal = Some("answer-usage-outside-native-inventory-range");
                        record["status"] = "invalid-answer-output".into();
                        record["usage_status"] = "invalid".into();
                        record["terminal_reason"] =
                            "answer-usage-outside-native-inventory-range".into();
                        output.push(record);
                        continue;
                    }
                }
            }
            if status == "invalid-answer-output" || answer_stage::stage_remaining(&h.clock).is_err()
            {
                terminal = Some("answer-output-invalid-or-stage-expired");
                record["status"] = "invalid-answer-output".into();
            } else if let Some(answer) = replay["answer_json"].as_str() {
                if write_capture_file(
                    &results,
                    &format!("{}.{}.answer.json", h.bindings.stage_uuid, id),
                    answer.as_bytes(),
                )
                .is_err()
                {
                    terminal = Some("answer-result-write-failed");
                    record["status"] = "invalid-answer-output".into();
                    record["terminal_reason"] = "answer-result-write-failed".into();
                    output.push(record);
                    continue;
                }
                record["answer_sha256"] = digest(answer.as_bytes()).into();
                record["structural_receipt_sha256"] = replay["structural_receipt_sha256"].clone();
            }
        }
        output.push(record);
    }
    if answer_stage::stage_remaining(&h.clock).is_err() {
        terminal = Some("answer-stage-deadline-before-final-receipt");
    }
    let status = if terminal.is_none() {
        "complete-structurally-valid-not-semantically-graded"
    } else {
        "terminal-incomplete"
    };
    let usage = if output.iter().any(|r| r["usage_status"] == "reported") {
        "reported"
    } else if output.iter().any(|r| r["usage_status"] == "invalid") {
        "invalid"
    } else {
        "unavailable"
    };
    let all_dispatched = controls.len() == operations.len();
    let attestation = json!({"schema":"coverage-native-answer-execution-controls/1",
        "stage_uuid":h.bindings.stage_uuid,"source_revision":h.bindings.source_revision,
        "protocol_sha256":h.bindings.protocol_sha256,"cohorts_sha256":h.bindings.cohorts_sha256,
        "operation_plan_sha256":digest(&h.manifest),
        "producer_module_sha256":producer_sha,"execution_controls_module_sha256":controls_sha,
        "timeout_seconds_limit_configured":Duration::from_millis(answer_wire::MAX_MILLISECONDS).as_secs_f64(),
        "response_bytes_limit_applied":answer_wire::MAX_RESPONSE,
        "request_bytes_limit_applied":answer_wire::MAX_REQUEST,"output_tokens_limit_applied":answer_pairs::MAX_OUTPUT_TOKENS,
        "transport_retry_policy":"configured-zero-owned-reqwest-transport","transport_retries_configured":0,
        "native_transport_sha256":executable_sha,
        "application_retries_observed":if all_dispatched { Some(0) } else { None },
        "max_concurrent_requests_observed":if calls > 0 { Some(1) } else { None },
        "operations":controls});
    let document = json!({"schema":"coverage-answer-stage-result/1","status":status,
        "stage_uuid":h.bindings.stage_uuid,"source_revision":h.bindings.source_revision,
        "protocol_sha256":h.bindings.protocol_sha256,"cohorts_sha256":h.bindings.cohorts_sha256,
        "answer_manifest_sha256":digest(&h.manifest),"endpoint_sha256":h.bindings.endpoint_sha256,
        "resolved_destination_sha256":h.bindings.resolved_destination_sha256,"endpoint_security_mode":h.bindings.endpoint_security_mode,
        "permit_sha256":h.permit_sha256,"stage_claim_sha256":digest(&stage_claim),
        "operation_lease_receipt_sha256":lease_pins,"owned_http_calls":calls,
        "usage_status":usage,"execution_control_attestation":attestation,
        "semantic_grade":false,"terminal_reason":terminal,"operations":output});
    let bytes = canonical(&document)?;
    write_capture_file(
        &results,
        &format!("{}.answer-terminal-inventory.json", h.bindings.stage_uuid),
        &bytes,
    )?;
    let mut final_status = status;
    if status == "complete-structurally-valid-not-semantically-graded"
        && answer_stage::stage_remaining(&h.clock).is_err()
    {
        let correction = canonical(&json!({"schema":"coverage-answer-stage-correction/1",
            "stage_uuid":h.bindings.stage_uuid,"terminal_receipt_sha256":digest(&bytes),"status":"terminal-incomplete",
            "terminal_reason":"answer-stage-deadline-during-final-receipt-fsync",
            "acceptance_authority":"terminal-inventory-and-correction"}))?;
        write_capture_file(
            &results,
            &format!("{}.answer-terminal-correction.json", h.bindings.stage_uuid),
            &correction,
        )?;
        final_status = "terminal-incomplete";
    }
    Ok(
        json!({"result_sha256":digest(&bytes),"status":final_status,"owned_http_calls":calls,"semantic_grade":false}),
    )
}

#[cfg(test)]
mod destination_tests {
    use super::*;

    #[test]
    fn selects_only_the_pinned_address_after_validating_all_answers() {
        let a: std::net::SocketAddr = "127.0.0.1:8080".parse().unwrap();
        let b: std::net::SocketAddr = "10.0.0.2:8080".parse().unwrap();
        let public: std::net::SocketAddr = "8.8.8.8:8080".parse().unwrap();
        let pin =
            digest(&canonical(&json!({"address":b.ip().to_string(),"port":b.port()})).unwrap());
        assert_eq!(select_private_address(&[a, b], &pin).unwrap(), b.ip());
        assert_eq!(select_private_address(&[b, a], &pin).unwrap(), b.ip());
        assert!(select_private_address(&[a], &pin).is_err());
        assert!(select_private_address(&[], &pin).is_err());
        assert!(select_private_address(&[b, public], &pin).is_err());
        assert!(select_private_address(&[public, b], &pin).is_err());
    }
}

#[cfg(all(test, target_os = "linux"))]
mod executable_tests {
    use super::running_executable_sha256;
    use std::{
        fs,
        os::unix::fs::DirBuilderExt,
        path::{Path, PathBuf},
        process::Command,
        time::{Duration, Instant},
    };

    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn wait_for(path: &Path) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !path.exists() {
            assert!(
                Instant::now() < deadline,
                "executable test synchronization timed out"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn hashes_running_image_after_path_replacement() {
        const CHILD: &str = "SSX_TEST_EXECUTABLE_REPLACEMENT_DIR";
        if let Some(root) = std::env::var_os(CHILD) {
            let root = PathBuf::from(root);
            fs::write(root.join("ready"), b"ready").unwrap();
            wait_for(&root.join("replaced"));
            let expected = fs::read_to_string(root.join("expected")).unwrap();
            assert_eq!(running_executable_sha256().unwrap(), expected);
            assert_eq!(fs::read(root.join("child")).unwrap(), b"replacement");
            return;
        }

        let temp_root = std::env::var_os("SLOPSEARX_TEST_TEMP_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let root = temp_root.join(format!("ssx-answer-exe-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        let scratch = Scratch(root);
        let executable = scratch.0.join("child");
        fs::copy("/proc/self/exe", &executable).unwrap();
        fs::write(
            scratch.0.join("expected"),
            running_executable_sha256().unwrap(),
        )
        .unwrap();
        let mut child = Command::new(&executable)
            .args([
                "--exact",
                "answer_coordinator::executable_tests::hashes_running_image_after_path_replacement",
                "--nocapture",
            ])
            .env(CHILD, &scratch.0)
            .spawn()
            .unwrap();
        wait_for(&scratch.0.join("ready"));
        let replacement = scratch.0.join("replacement");
        fs::write(&replacement, b"replacement").unwrap();
        fs::rename(replacement, &executable).unwrap();
        fs::write(scratch.0.join("replaced"), b"replaced").unwrap();
        assert!(child.wait().unwrap().success());
    }
}
