//! Compose the native, offline stages for a registered frozen-pool study.
//!
//! This coordinator consumes pinned replay fixtures only. It never starts a
//! provider, imports Python, issues a gate receipt, or grants study authority.
use super::{
    MAX_ARTIFACT_INVENTORY_TOTAL_BYTES, operator_inputs, read_bounded, registered_stage,
    transport::{MAX_BUNDLE_BYTES, digest, is_digest},
};
use serde::Deserialize;
use serde_json::{Value, json};
use ssx_application::normalise_url;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{OsStr, OsString},
    fs::{self, DirBuilder, OpenOptions},
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const FIXTURE_SCHEMA: &str = "slopsearx-coverage-offline-stage-fixture/1";
const REGISTERED_SCHEMA: &str = "slopsearx-coverage-registered-stage-offline-input/1";
const MAX_FIXTURE_BYTES: usize = 1_000_000;
const MAX_STEP_STDOUT: usize = 64 * 1024 * 1024;
const MAX_STEP_STDERR: usize = 64 * 1024;
const MAX_ANSWER_OPERATIONS: usize = 18;
const MAX_OUTPUT_FILES: usize = 8_192;
const MAX_STEP_RUNTIME: Duration = Duration::from_secs(120);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fixture {
    schema: String,
    provenance: String,
    stage_uuid: String,
    source_revision: String,
    acquisition: AcquisitionFixture,
    selector: SelectorFixture,
    capture: CaptureFixture,
    answers: AnswerFixture,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum AcquisitionFixture {
    Replay(ReplayFixture),
    Retained(RetainedCollection),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReplayFixture {
    replay_index: FixtureFile,
    replay_index_sha256: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RetainedCollection {
    collection: String,
    admission_sha256: String,
    evidence_sha256: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SelectorFixture {
    archive: String,
    archive_template: FixtureFile,
    archive_template_sha256: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SelectorArchiveTemplate {
    schema: String,
    stage_uuid: String,
    source_revision: String,
    registration_sha256: String,
    operations: Vec<SelectorArchiveTemplateSlot>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SelectorArchiveTemplateSlot {
    operation_id: String,
    receipt_sha256: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CaptureFixture {
    manifest: Option<FixtureFile>,
    fixture: Option<FixtureFile>,
    fixture_sha256: Option<String>,
    retained_contexts: Option<FixtureFile>,
    synthetic_candidate_endpoint_sha256: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AnswerFixture {
    pairs_input: Option<FixtureFile>,
    pairs_input_sha256: Option<String>,
    archive: String,
    response_receipt_sha256: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FixtureFile {
    path: String,
    sha256: String,
}

struct Step {
    value: Value,
    exit_success: bool,
    stderr_sha256: String,
    in_process: bool,
}

impl Step {
    fn composed(value: Value, exit_success: bool) -> Self {
        Self {
            value,
            exit_success,
            stderr_sha256: digest(b""),
            in_process: true,
        }
    }
}

fn usage() -> String {
    "usage: replay-registered-frozen-stage --config PATH --config-sha256 SHA256 --checkout PATH --fixture PATH --fixture-sha256 SHA256 --output-directory PATH".into()
}

fn parse_options(args: &[OsString], registered: bool) -> Result<BTreeMap<String, PathBuf>, String> {
    let usage = || {
        if registered {
            format!("usage: {}", super::REGISTERED_STAGE_USAGE)
        } else {
            usage()
        }
    };
    let mut parsed = BTreeMap::new();
    let mut iter = args.iter();
    while let Some(flag) = iter.next() {
        let value = iter.next().ok_or_else(usage)?;
        let key = match (registered, flag.to_str().ok_or_else(usage)?) {
            (true, "--offline-input") => "--fixture",
            (true, "--offline-input-sha256") => "--fixture-sha256",
            (true, "--fixture" | "--fixture-sha256")
            | (false, "--offline-input" | "--offline-input-sha256") => return Err(usage()),
            (_, key) => key,
        };
        if ![
            "--config",
            "--config-sha256",
            "--checkout",
            "--fixture",
            "--fixture-sha256",
            "--output-directory",
        ]
        .contains(&key)
            || parsed
                .insert(key.to_owned(), PathBuf::from(value))
                .is_some()
        {
            return Err(usage());
        }
    }
    if parsed.len() != 6 {
        return Err(usage());
    }
    Ok(parsed)
}

fn option_text<'a>(options: &'a BTreeMap<String, PathBuf>, name: &str) -> Result<&'a str, String> {
    options
        .get(name)
        .and_then(|value| value.to_str())
        .ok_or_else(usage)
}

fn read_fixture_file(root: &Path, file: &FixtureFile, limit: usize) -> Result<Vec<u8>, String> {
    if !is_digest(&file.sha256) {
        return Err("offline stage fixture file pin invalid".into());
    }
    let relative = Path::new(&file.path);
    if relative.as_os_str().is_empty()
        || relative.is_absolute()
        || relative
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err("offline stage fixture path invalid".into());
    }
    let mut current = root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return Err("offline stage fixture path invalid".into());
        };
        current.push(name);
        let metadata =
            fs::symlink_metadata(&current).map_err(|_| "offline stage fixture file unavailable")?;
        if metadata.file_type().is_symlink() {
            return Err("offline stage fixture path contains symlink".into());
        }
    }
    let bytes = read_bounded(&current, limit)?;
    if digest(&bytes) != file.sha256 {
        return Err("offline stage fixture file digest mismatch".into());
    }
    Ok(bytes)
}

fn resolve_directory(root: &Path, relative: &str) -> Result<PathBuf, String> {
    let relative = Path::new(relative);
    if relative.as_os_str().is_empty()
        || relative.is_absolute()
        || relative
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err("offline stage fixture directory path invalid".into());
    }
    let mut path = root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return Err("offline stage fixture directory path invalid".into());
        };
        path.push(name);
        let metadata = fs::symlink_metadata(&path)
            .map_err(|_| "offline stage fixture directory unavailable")?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err("offline stage fixture directory invalid".into());
        }
    }
    Ok(path)
}

fn read_pipe<R: Read>(mut reader: R, limit: usize) -> Result<(Vec<u8>, bool), String> {
    let mut captured = Vec::new();
    let mut chunk = [0; 16 * 1024];
    let mut over_limit = false;
    loop {
        let count = reader
            .read(&mut chunk)
            .map_err(|_| "stage subprocess pipe failed")?;
        if count == 0 {
            break;
        }
        let remaining = limit.saturating_sub(captured.len());
        captured.extend_from_slice(&chunk[..count.min(remaining)]);
        over_limit |= count > remaining;
    }
    Ok((captured, over_limit))
}

fn run_step(arguments: &[OsString]) -> Result<Step, String> {
    run_step_with_timeout(arguments, MAX_STEP_RUNTIME)
}

fn run_step_with_timeout(arguments: &[OsString], timeout: Duration) -> Result<Step, String> {
    let executable =
        std::env::current_exe().map_err(|_| "cannot locate native replay executable")?;
    let mut child = Command::new(executable)
        .env_clear()
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| "cannot start native offline replay step")?;
    let stdout = child
        .stdout
        .take()
        .ok_or("native replay stdout unavailable")?;
    let stderr = child
        .stderr
        .take()
        .ok_or("native replay stderr unavailable")?;
    let (stdout_sender, stdout_receiver) = mpsc::channel();
    let stdout_thread = thread::spawn(move || {
        stdout_sender.send(read_pipe(stdout, MAX_STEP_STDOUT)).ok();
    });
    let (stderr_sender, stderr_receiver) = mpsc::channel();
    let stderr_thread = thread::spawn(move || {
        stderr_sender.send(read_pipe(stderr, MAX_STEP_STDERR)).ok();
    });
    let started = Instant::now();
    let (status, timed_out, wait_failed) = loop {
        match child.try_wait() {
            Ok(Some(status)) => break (Some(status), false, false),
            Ok(None) if started.elapsed() < timeout => {
                thread::sleep(Duration::from_millis(10));
            }
            Ok(None) => {
                let _ = child.kill();
                match child.wait() {
                    Ok(status) => break (Some(status), true, false),
                    Err(_) => break (None, true, true),
                }
            }
            Err(_) => {
                let _ = child.kill();
                break (child.wait().ok(), false, true);
            }
        }
    };
    stdout_thread
        .join()
        .map_err(|_| "native replay output reader failed")?;
    stderr_thread
        .join()
        .map_err(|_| "native replay diagnostic reader failed")?;
    let (stdout_bytes, stdout_overflow) = stdout_receiver
        .recv()
        .map_err(|_| "native replay output reader failed")??;
    let (stderr_bytes, stderr_overflow) = stderr_receiver
        .recv()
        .map_err(|_| "native replay diagnostic reader failed")??;
    if wait_failed {
        return Err("cannot collect native replay process".into());
    }
    if timed_out {
        return Err("native offline replay step timed out and was terminated".into());
    }
    if stdout_overflow {
        return Err("native replay output exceeds coordinator bound".into());
    }
    if stderr_overflow {
        return Err("native replay diagnostics exceed coordinator bound".into());
    }
    let step_name = arguments
        .first()
        .and_then(|value| value.to_str())
        .unwrap_or("unknown-step");
    let step_stderr_sha256 = digest(&stderr_bytes);
    let value = serde_json::from_slice(&stdout_bytes).map_err(|_| {
        format!(
            "native replay step {step_name} did not emit a JSON receipt (exit_success={}; stderr_sha256={step_stderr_sha256})",
            status.is_some_and(|status| status.success())
        )
    })?;
    Ok(Step {
        value,
        exit_success: status.is_some_and(|status| status.success()),
        stderr_sha256: step_stderr_sha256,
        in_process: false,
    })
}

fn child_args(values: &[&OsStr]) -> Vec<OsString> {
    values.iter().map(|value| value.to_os_string()).collect()
}

fn write_once(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|_| "offline stage output already exists or unavailable")?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|_| "cannot persist offline stage evidence".to_string())
}

fn create_output_directory(path: &Path) -> Result<(), String> {
    if !path.is_absolute() || path.file_name().is_none() {
        return Err("offline stage output directory must be absolute".into());
    }
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or("offline stage output parent invalid")?;
    let parent_metadata =
        fs::symlink_metadata(parent).map_err(|_| "offline stage output parent unavailable")?;
    if !parent_metadata.is_dir() || parent_metadata.file_type().is_symlink() {
        return Err("offline stage output parent must be a real directory".into());
    }
    let mut builder = DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(path)
        .map_err(|_| "offline stage output directory must be fresh")?;
    Ok(())
}

fn validate_fixture(raw: &[u8], pin: &str, registered: bool) -> Result<Fixture, String> {
    if !is_digest(pin) || digest(raw) != pin || raw.len() > MAX_FIXTURE_BYTES {
        return Err("offline stage fixture digest or size invalid".into());
    }
    super::capture_schedule::validate_unique_json_keys(raw)
        .map_err(|_| "offline stage fixture JSON invalid")?;
    let fixture: Fixture =
        serde_json::from_slice(raw).map_err(|_| "offline stage fixture schema invalid")?;
    let replay_pins_valid = fixture.capture.fixture.as_ref().is_some_and(|file| {
        fixture.capture.fixture_sha256.as_deref() == Some(&file.sha256) && is_digest(&file.sha256)
    });
    let valid = match (
        registered,
        &fixture.acquisition,
        fixture.provenance.as_str(),
    ) {
        (
            false,
            AcquisitionFixture::Replay(replay),
            "synthetic-offline-test" | "pinned-recorded-offline",
        ) => {
            fixture.schema == FIXTURE_SCHEMA
                && is_digest(&replay.replay_index_sha256)
                && replay_pins_valid
                && fixture
                    .capture
                    .manifest
                    .as_ref()
                    .is_some_and(|file| is_digest(&file.sha256))
                && fixture.capture.retained_contexts.is_none()
                && fixture
                    .capture
                    .synthetic_candidate_endpoint_sha256
                    .is_none()
                && fixture.answers.pairs_input.as_ref().is_some_and(|file| {
                    fixture.answers.pairs_input_sha256.as_deref() == Some(&file.sha256)
                        && is_digest(&file.sha256)
                })
        }
        (true, AcquisitionFixture::Replay(replay), "synthetic-offline-test") => {
            fixture.schema == REGISTERED_SCHEMA
                && is_digest(&replay.replay_index_sha256)
                && replay_pins_valid
                && fixture.capture.retained_contexts.is_none()
                && fixture
                    .capture
                    .synthetic_candidate_endpoint_sha256
                    .as_deref()
                    .is_some_and(is_digest)
                && fixture.capture.manifest.is_none()
                && fixture.answers.pairs_input.is_none()
                && fixture.answers.pairs_input_sha256.is_none()
        }
        (true, AcquisitionFixture::Retained(retained), "retained-native-collection") => {
            fixture.schema == REGISTERED_SCHEMA
                && is_digest(&retained.admission_sha256)
                && is_digest(&retained.evidence_sha256)
                && fixture
                    .capture
                    .retained_contexts
                    .as_ref()
                    .is_some_and(|file| is_digest(&file.sha256))
                && fixture.capture.manifest.is_none()
                && fixture.capture.fixture.is_none()
                && fixture.capture.fixture_sha256.is_none()
                && fixture
                    .capture
                    .synthetic_candidate_endpoint_sha256
                    .is_none()
                && fixture.answers.pairs_input.is_none()
                && fixture.answers.pairs_input_sha256.is_none()
        }
        _ => false,
    };
    if !valid || !is_digest(&fixture.selector.archive_template_sha256) {
        return Err("offline stage fixture schema or pins invalid".into());
    }
    if fixture.answers.response_receipt_sha256.len() > MAX_ANSWER_OPERATIONS
        || fixture
            .answers
            .response_receipt_sha256
            .values()
            .any(|pin| !is_digest(pin))
    {
        return Err("offline stage answer receipt inventory invalid".into());
    }
    Ok(fixture)
}

fn write_value(path: &Path, value: &Value) -> Result<String, String> {
    let raw = super::frozen_pools::document(value)?;
    write_once(path, &raw)?;
    Ok(digest(&raw))
}

fn with_fixture_provenance(mut value: Value, provenance: &str) -> Value {
    let fields = value
        .as_object_mut()
        .expect("coordinator provenance attaches to object receipts");
    fields.insert("fixture_provenance".into(), json!(provenance));
    fields.insert(
        "fixture_provenance_basis".into(),
        json!(if provenance == "retained-native-collection" {
            "collection-bytes-reverified-downstream-origin-not-independently-verified"
        } else {
            "declared-only-not-independently-verified"
        }),
    );
    fields.insert(
        "synthetic_fixture".into(),
        json!(provenance == "synthetic-offline-test"),
    );
    value
}

fn step_summary(step: &Step, provenance: &str) -> Value {
    with_fixture_provenance(
        json!({
            "receipt": step.value,
            "process_exit_success": (!step.in_process).then_some(step.exit_success),
            "stderr_sha256": (!step.in_process).then_some(&step.stderr_sha256),
            "in_process":step.in_process,
        }),
        provenance,
    )
}

fn collect_output_files(
    root: &Path,
    current: &Path,
    files: &mut BTreeMap<String, String>,
    total_bytes: &mut u64,
) -> Result<(), String> {
    let mut entries = fs::read_dir(current)
        .map_err(|_| "offline stage output inventory unavailable")?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| "offline stage output inventory unavailable")?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path)
            .map_err(|_| "offline stage output inventory unavailable")?;
        if metadata.file_type().is_symlink() {
            return Err("offline stage output inventory contains symlink".into());
        }
        if metadata.is_dir() {
            collect_output_files(root, &path, files, total_bytes)?;
            continue;
        }
        if !metadata.is_file() || files.len() >= MAX_OUTPUT_FILES {
            return Err("offline stage output inventory file limit or type invalid".into());
        }
        let relative = path
            .strip_prefix(root)
            .map_err(|_| "offline stage output path escaped root")?
            .to_str()
            .ok_or("offline stage output path is not UTF-8")?
            .replace(std::path::MAIN_SEPARATOR, "/");
        let limit = 64 * 1024 * 1024;
        let bytes = read_bounded(&path, limit)?;
        let file_bytes = u64::try_from(bytes.len())
            .map_err(|_| "offline stage output inventory byte limit exceeded")?;
        *total_bytes = total_bytes
            .checked_add(file_bytes)
            .filter(|size| *size <= MAX_ARTIFACT_INVENTORY_TOTAL_BYTES)
            .ok_or("offline stage output inventory byte limit exceeded")?;
        if files.insert(relative, digest(&bytes)).is_some() {
            return Err("offline stage output path duplicated".into());
        }
    }
    Ok(())
}

fn output_inventory(root: &Path) -> Result<Value, String> {
    let mut files = BTreeMap::new();
    let mut total_bytes = 0;
    collect_output_files(root, root, &mut files, &mut total_bytes)?;
    let file_count = files.len();
    Ok(json!({
        "schema": "slopsearx-coverage-offline-stage-artifact-inventory/1",
        "files": files,
        "file_count": file_count,
        "total_bytes": total_bytes,
    }))
}

fn emit_inconclusive(
    output_root: &Path,
    result: Value,
    fixture_provenance: &str,
) -> Result<(), String> {
    emit_result(output_root, result, fixture_provenance, false)
}

fn emit_result(
    output_root: &Path,
    mut result: Value,
    fixture_provenance: &str,
    complete: bool,
) -> Result<(), String> {
    let registered = result["schema"] == "slopsearx-coverage-registered-stage-execution/1";
    if registered {
        let phases = registered_stage::publish_phases(output_root, &mut result)?;
        result["phases"] = phases;
    }
    let inventory = output_inventory(output_root)?;
    let inventory_sha256 = write_value(&output_root.join("artifact-inventory.json"), &inventory)?;
    result["artifact_inventory"] = json!({
        "path": "artifact-inventory.json",
        "sha256": inventory_sha256,
        "file_count": inventory["file_count"],
        "total_bytes": inventory["total_bytes"],
    });
    let result = with_fixture_provenance(result, fixture_provenance);
    let filename = if registered {
        "registered-stage-execution.json"
    } else {
        "offline-stage-replay.json"
    };
    write_value(&output_root.join(filename), &result)?;
    if registered {
        super::frozen_pools::sync_directory(output_root)
            .and_then(|()| {
                super::frozen_pools::sync_directory(
                    output_root.parent().expect("verified output parent"),
                )
            })
            .map_err(|_| "registered stage cannot sync output directory")?;
    }
    let stdout = std::io::stdout();
    serde_json::to_writer(stdout.lock(), &result)
        .map_err(|_| "offline stage result serialization failed")?;
    if complete {
        Ok(())
    } else {
        Err("offline frozen stage replay inconclusive".into())
    }
}

fn inconclusive_summary(base: &Value, boundary: &str) -> Value {
    let mut result = base.clone();
    let fields = result.as_object_mut().expect("summary base is an object");
    for stage in [
        "acquisition",
        "selector_inputs",
        "selector_replay",
        "capture_schedule",
        "capture_replay",
        "capture_contexts",
        "answer_pairs",
        "answer_requests",
        "answer_replays",
    ] {
        fields.entry(stage.to_owned()).or_insert_with(|| {
            if stage == "answer_replays" {
                json!([])
            } else {
                json!({"status": format!("not-run-after-{boundary}")})
            }
        });
    }
    fields.insert(
        "downstream".to_owned(),
        json!({"status": format!("not-run-after-{boundary}")}),
    );
    result
}

fn check_stage_binding(
    value: &Value,
    stage_uuid: &str,
    source_revision: &str,
) -> Result<(), String> {
    if value.get("stage_uuid").and_then(Value::as_str) != Some(stage_uuid)
        || value.get("source_revision").and_then(Value::as_str) != Some(source_revision)
    {
        return Err("offline stage component identity mismatch".into());
    }
    Ok(())
}

fn check_no_authority_claims(value: &Value) -> Result<(), String> {
    match value {
        Value::Object(fields) => {
            for (name, child) in fields {
                if name == "provider_requests" && child.as_u64() != Some(0) {
                    return Err("offline stage component reported provider dispatch".into());
                }
                if matches!(
                    name.as_str(),
                    "fresh_execution_authorized"
                        | "execution_authorized"
                        | "quality_credit"
                        | "product_authorized"
                        | "admission_created"
                ) && child == true
                {
                    return Err(
                        "offline stage component claimed authority or quality credit".into(),
                    );
                }
                check_no_authority_claims(child)?;
            }
        }
        Value::Array(values) => {
            for child in values {
                check_no_authority_claims(child)?;
            }
        }
        _ => (),
    }
    Ok(())
}

fn validate_pair_bindings(
    pairs_input: &Value,
    selector_inputs: &Value,
    selector_result: &Value,
    capture_contexts: &Value,
) -> Result<(), String> {
    let tasks = pairs_input
        .as_array()
        .ok_or("offline answer pair input must be a task array")?;
    let operations = selector_inputs["operations"]
        .as_array()
        .ok_or("offline selector input inventory missing")?;
    let selected_orders = selector_result["research_orders"]
        .as_object()
        .ok_or("offline selector replay order inventory missing")?;
    let captured_tasks = capture_contexts["tasks"]
        .as_object()
        .ok_or("offline capture context task inventory missing")?;
    let mut seen = BTreeSet::new();
    if tasks.is_empty() || tasks.len() > 8 {
        return Err("offline answer pair task count invalid".into());
    }
    for task in tasks {
        let task_id = task["task_id"]
            .as_str()
            .ok_or("offline answer pair task identity missing")?;
        if !seen.insert(task_id) {
            return Err("offline answer pair task identity duplicated".into());
        }
        let result = selected_orders
            .get(task_id)
            .ok_or("offline answer pairs do not bind a completed selector task")?;
        let expected_capture_inventory_sha256 = digest(
            &serde_json::to_vec(&task["captures"])
                .map_err(|_| "offline answer pair capture inventory invalid")?,
        );
        if task["orders"]["w0"] != result["w0"]
            || task["orders"]["candidate"] != result["candidate"]
            || task["expected_capture_inventory_sha256"] != expected_capture_inventory_sha256
            || task["captures"] != captured_tasks[task_id]
        {
            return Err("offline answer pair selector or capture binding mismatch".into());
        }
        let source_map = task["source_id_by_card_id"]
            .as_object()
            .ok_or("offline answer pair source map invalid")?;
        let card_ids = task["card_ids"]
            .as_array()
            .ok_or("offline answer pair card inventory invalid")?;
        let mapped = source_map.keys().cloned().collect::<BTreeSet<_>>();
        let cards = card_ids
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .map(str::to_owned)
                    .ok_or("offline answer pair card inventory invalid")
            })
            .collect::<Result<BTreeSet<_>, _>>()?;
        if mapped != cards {
            return Err("offline answer pair card/source inventory mismatch".into());
        }
        let operation = operations
            .iter()
            .find(|row| row["operation_id"] == task_id)
            .ok_or("offline answer pair task absent from frozen selector inputs")?;
        let candidate_ids = operation["selector_input"]["candidates"]
            .as_array()
            .ok_or("offline answer pair candidates unavailable")?
            .iter()
            .filter_map(|candidate| candidate["id"].as_str())
            .map(str::to_owned)
            .collect::<BTreeSet<_>>();
        if candidate_ids != cards {
            return Err(
                "offline answer pair card inventory differs from frozen acquisition".into(),
            );
        }
    }
    Ok(())
}

pub(super) fn registered_cohort(acquisition_manifest: &Value) -> Result<Vec<Value>, String> {
    let cases = acquisition_manifest["research_cases"]
        .as_array()
        .filter(|cases| cases.len() == 8)
        .ok_or("offline verified cohort research inventory missing")?;
    let mut seen = BTreeSet::new();
    let mut ordered = Vec::with_capacity(cases.len());
    for (index, case) in cases.iter().enumerate() {
        let id = case["task_id"]
            .as_str()
            .ok_or("offline verified cohort task identity missing")?;
        if !seen.insert(id) {
            return Err("offline verified cohort task identity duplicated".into());
        }
        let facets = case["critical_facets"]
            .as_array()
            .ok_or("offline verified cohort critical facets missing")?;
        if facets.len() != 2 {
            return Err("offline verified cohort critical facet count invalid".into());
        }
        let mut expected_checks = Vec::new();
        for facet in facets {
            let facet_id = facet["facet_id"]
                .as_str()
                .ok_or("offline verified cohort facet identity missing")?;
            let checks = facet["critical_checks"]
                .as_array()
                .ok_or("offline verified cohort critical checks missing")?;
            if checks.len() != 2 {
                return Err("offline verified cohort critical check count invalid".into());
            }
            for (index, description) in checks.iter().enumerate() {
                let description = description
                    .as_str()
                    .ok_or("offline verified cohort critical check invalid")?;
                expected_checks.push(json!({
                    "id": format!("{facet_id}-C{}", index + 1),
                    "description": description,
                }));
            }
        }
        let expected_purpose = format!(
            "{}\n{}",
            case["task_question"]
                .as_str()
                .ok_or("offline verified cohort task question missing")?,
            case["purpose"]
                .as_str()
                .ok_or("offline verified cohort purpose missing")?,
        );
        ordered.push(json!({
            "task_index":index + 1, "task_id":id, "task_question":case["search_query"],
            "purpose":expected_purpose, "critical_checks":expected_checks,
        }));
    }
    Ok(ordered)
}

fn validate_pair_cohort_bindings(pairs_input: &Value, cohort: &[Value]) -> Result<(), String> {
    let pairs = pairs_input
        .as_array()
        .filter(|pairs| pairs.len() == cohort.len())
        .ok_or("offline answer pair cohort inventory mismatch")?;
    for (pair, expected) in pairs.iter().zip(cohort) {
        if pair["task_id"] != expected["task_id"] || pair["task_index"] != expected["task_index"] {
            return Err("offline answer task order differs from verified cohort".into());
        }
        if ["task_question", "purpose", "critical_checks"]
            .into_iter()
            .any(|field| pair[field] != expected[field])
        {
            return Err("offline answer task text or checks differ from verified cohort".into());
        }
    }
    Ok(())
}

fn validate_capture_source_bindings(
    snapshots: &Path,
    selector_inputs: &Value,
    capture_manifest: &Value,
    pairs_input: &Value,
) -> Result<(), String> {
    let selector_operations = selector_inputs["operations"]
        .as_array()
        .ok_or("offline selector input inventory missing")?;
    let capture_sources = capture_manifest["sources"]
        .as_array()
        .ok_or("offline capture source inventory missing")?;
    let pair_tasks = pairs_input
        .as_array()
        .ok_or("offline answer pair input must be a task array")?;
    let pair_by_task = pair_tasks
        .iter()
        .map(|task| {
            let task_id = task["task_id"]
                .as_str()
                .ok_or("offline answer pair task identity missing")?;
            Ok((task_id, task))
        })
        .collect::<Result<BTreeMap<_, _>, String>>()?;
    if pair_by_task.len() != pair_tasks.len() {
        return Err("offline answer pair task identity duplicated".into());
    }
    let mut expected_sources = Vec::new();
    for (operation_index, operation) in selector_operations.iter().enumerate() {
        if operation["kind"] != "research" {
            continue;
        }
        let task_id = operation["operation_id"]
            .as_str()
            .ok_or("offline selector operation identity missing")?;
        let pair = pair_by_task
            .get(task_id)
            .ok_or("offline selector research task missing from answer pairs")?;
        let map = pair["source_id_by_card_id"]
            .as_object()
            .ok_or("offline answer pair source map invalid")?;
        let snapshot_path =
            snapshots.join(super::frozen_pools::operation_filename(operation_index));
        let snapshot_raw = read_bounded(&snapshot_path, super::frozen_pools::MAX_SNAPSHOT_BYTES)?;
        if digest(&snapshot_raw) != operation["snapshot_sha256"].as_str().unwrap_or_default() {
            return Err("offline selector input snapshot pin mismatch".into());
        }
        let snapshot: Value = serde_json::from_slice(&snapshot_raw)
            .map_err(|_| "offline frozen snapshot JSON invalid")?;
        let results = snapshot["operation"]["canonical_response"]["results"]
            .as_array()
            .ok_or("offline frozen research results unavailable")?;
        let mut task_sources = BTreeSet::new();
        for (card_index, result) in results.iter().enumerate() {
            let url = result["url"]
                .as_str()
                .ok_or("offline frozen result URL missing")?;
            let parsed = url::Url::parse(url).map_err(|_| "offline frozen result URL invalid")?;
            if !matches!(parsed.scheme(), "http" | "https")
                || parsed.host_str().is_none()
                || !parsed.username().is_empty()
                || parsed.password().is_some()
            {
                return Err("offline frozen result URL is not public".into());
            }
            let source_id = format!("s-{}", digest(normalise_url(url).as_bytes()));
            let title = result["title"]
                .as_str()
                .filter(|title| title.chars().count() <= 4096)
                .ok_or("offline frozen result title invalid")?;
            let engine = result["engine"]
                .as_str()
                .filter(|engine| !engine.is_empty() && engine.chars().count() <= 64)
                .ok_or("offline frozen result engine invalid")?;
            if map.get(&format!("c{card_index}")) != Some(&json!(source_id))
                || !task_sources.insert(source_id.clone())
            {
                return Err(
                    "offline answer source map differs from registered frozen results".into(),
                );
            }
            expected_sources.push((
                task_id.to_owned(),
                source_id,
                url.to_owned(),
                card_index + 1,
                title.to_owned(),
                engine.to_owned(),
            ));
        }
    }
    if expected_sources.len() != capture_sources.len() {
        return Err("offline capture inventory differs from frozen result count".into());
    }
    for (expected, observed) in expected_sources.iter().zip(capture_sources) {
        if observed["task_id"].as_str() != Some(expected.0.as_str())
            || observed["source_id"].as_str() != Some(expected.1.as_str())
            || observed["url"].as_str() != Some(expected.2.as_str())
            || observed["result_index"].as_u64() != Some(expected.3 as u64)
            || observed["title"].as_str() != Some(expected.4.as_str())
            || observed["engine"].as_str() != Some(expected.5.as_str())
        {
            return Err(
                "offline capture source does not bind to the registered frozen result".into(),
            );
        }
    }
    Ok(())
}

fn make_answer_replay_input(
    fixture: &AnswerFixture,
    requests: &Value,
    pairs: &Value,
    pairs_input: &Value,
    operation: &Value,
    stage_uuid: &str,
    source_revision: &str,
) -> Result<Value, String> {
    let operation_id = operation["operation_id"]
        .as_str()
        .ok_or("offline answer request identity missing")?;
    let receipt_sha256 = fixture
        .response_receipt_sha256
        .get(operation_id)
        .ok_or("offline answer response receipt pin missing")?;
    let assignment = if operation_id.starts_with("answer-") {
        let body = operation_id
            .strip_prefix("answer-")
            .ok_or("offline answer request identity invalid")?;
        let (task_id, arm) = body
            .rsplit_once('-')
            .ok_or("offline answer request identity invalid")?;
        let pair = pairs["pairs"]
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["task_id"] == task_id))
            .ok_or("offline answer pair is missing")?;
        let answer = pair["answers"]
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["arm"] == arm))
            .ok_or("offline answer arm is missing")?;
        let task = pairs_input
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["task_id"] == task_id))
            .ok_or("offline answer task is missing")?;
        let critical_check_ids = task["critical_checks"]
            .as_array()
            .ok_or("offline answer critical checks missing")?
            .iter()
            .map(|row| {
                row["id"]
                    .as_str()
                    .map(str::to_owned)
                    .ok_or("offline answer critical check invalid")
            })
            .collect::<Result<Vec<_>, _>>()?;
        Some(json!({
            "critical_check_ids": critical_check_ids,
            "delivered_source_ids": answer["delivered_source_ids"],
            "delivered_evidence_ids": answer["delivered_evidence_ids"],
            "catalog_json": serde_json::to_string(&pair["catalog"]).map_err(|_| "offline answer catalog invalid")?,
            "catalog_sha256": pair["catalog_sha256"],
        }))
    } else {
        None
    };
    if !operation_id.starts_with("readiness-") && assignment.is_none() {
        return Err("offline answer operation identity invalid".into());
    }
    if operation["request_sha256"]
        .as_str()
        .is_none_or(|pin| !is_digest(pin))
    {
        return Err("offline answer request pin invalid".into());
    }
    let _ = requests;
    Ok(json!({
        "stage_uuid": stage_uuid,
        "source_revision": source_revision,
        "operation_id": operation_id,
        "request_sha256": operation["request_sha256"],
        "archive_receipt_sha256": receipt_sha256,
        "assignment": assignment,
    }))
}

fn read_optional_json(root: &Path, file: Option<&FixtureFile>) -> Result<Option<Value>, String> {
    file.map(|file| {
        let raw = read_fixture_file(root, file, 32 * 1024 * 1024)?;
        serde_json::from_slice(&raw).map_err(|_| "invalid offline stage pinned JSON".into())
    })
    .transpose()
}

fn verify_replay_fixture(
    root: &Path,
    replay: &ReplayFixture,
    provenance: &str,
) -> Result<(), String> {
    let raw = read_fixture_file(root, &replay.replay_index, 16 * 1024)?;
    if digest(&raw) != replay.replay_index_sha256 {
        return Err("offline stage fixture child pin mismatch".into());
    }
    let index: Value =
        serde_json::from_slice(&raw).map_err(|_| "offline acquisition replay index invalid")?;
    let rows = index["operations"]
        .as_array()
        .ok_or("offline acquisition replay operation inventory missing")?;
    let mode = if provenance == "synthetic-offline-test" {
        "synthetic-scenario"
    } else {
        "recorded-replay"
    };
    for operation in rows {
        let pin = operation["bundle_sha256"]
            .as_str()
            .filter(|pin| is_digest(pin))
            .ok_or("offline acquisition bundle pin invalid")?;
        let bundle = read_fixture_file(
            root,
            &FixtureFile {
                path: format!("{pin}.json"),
                sha256: pin.to_owned(),
            },
            MAX_BUNDLE_BYTES,
        )?;
        let document: Value =
            serde_json::from_slice(&bundle).map_err(|_| "offline acquisition bundle invalid")?;
        if document["mode"] != mode {
            return Err("offline acquisition bundle provenance mismatch".into());
        }
    }
    Ok(())
}

fn load_retained(
    directory: &Path,
    manifest_pin: &str,
    retained: &RetainedCollection,
) -> Result<Value, String> {
    #[cfg(unix)]
    {
        super::frozen_collection_selector::prepare_registered_stage(
            directory,
            manifest_pin,
            &retained.admission_sha256,
            &retained.evidence_sha256,
        )
    }
    #[cfg(not(unix))]
    {
        let _ = (directory, manifest_pin, retained);
        Err("registered stage retained native collection requires Unix".into())
    }
}

pub(super) async fn cli(args: &[OsString]) -> Result<(), String> {
    run(args, false).await
}

pub(super) async fn registered_cli(args: &[OsString]) -> Result<(), String> {
    run(args, true).await
}

async fn run(args: &[OsString], registered: bool) -> Result<(), String> {
    let options = parse_options(args, registered)?;
    let config_path = options.get("--config").ok_or_else(usage)?;
    let config_pin = option_text(&options, "--config-sha256")?;
    let checkout_path = options.get("--checkout").ok_or_else(usage)?;
    let fixture_path = options.get("--fixture").ok_or_else(usage)?;
    let fixture_pin = option_text(&options, "--fixture-sha256")?;
    let output_root = options.get("--output-directory").ok_or_else(usage)?;
    let verified = operator_inputs::verify(config_path, config_pin)?;
    let config = verified
        .config
        .as_object()
        .ok_or("operator-config-schema-invalid")?;
    let stage_uuid = config["stage_uuid"]
        .as_str()
        .ok_or("operator-config-stage-identity-invalid")?;
    let source_revision = config["source_revision"]
        .as_str()
        .ok_or("operator-config-source-revision-invalid")?;
    if !verified.checkout.frozen_pool_mode {
        return Err("offline stage coordinator requires frozen-pool/1".into());
    }
    let fixture_metadata =
        fs::symlink_metadata(fixture_path).map_err(|_| "offline stage fixture unavailable")?;
    if !fixture_metadata.is_file() || fixture_metadata.file_type().is_symlink() {
        return Err("offline stage fixture must be a non-symlink regular file".into());
    }
    let fixture_raw = read_bounded(fixture_path, MAX_FIXTURE_BYTES)?;
    let fixture = validate_fixture(&fixture_raw, fixture_pin, registered)?;
    if fixture.stage_uuid != stage_uuid || fixture.source_revision != source_revision {
        return Err("offline stage fixture does not bind registered operator config".into());
    }
    let development_receipt = operator_inputs::verify_development_receipt(&verified)?;
    let checkout = super::operator_checkout::verify_checkout_sources_with_pins(
        checkout_path,
        &verified.checkout.source_revision,
        &verified.checkout.paths,
        &verified.checkout.material_bytes,
        verified.checkout.frozen_pool_mode,
        verified.checkout.source_pins.as_ref(),
    )
    .map_err(str::to_string)?;
    if checkout.source_revision != source_revision {
        return Err("offline stage checkout revision mismatch".into());
    }
    let private_roots =
        super::operator_checkout::inspect_private_directories(&verified.checkout.directories)
            .map_err(str::to_string)?
            .roots
            .into_iter()
            .map(|(name, state)| {
                let state = match state {
                    super::operator_checkout::PrivateRootState::Missing => "missing",
                    super::operator_checkout::PrivateRootState::Verified => "verified",
                };
                (name, state)
            })
            .collect::<BTreeMap<_, _>>();
    let fixture_root = fixture_path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .ok_or("offline stage fixture parent invalid")?;
    let fixture_root_metadata = fs::symlink_metadata(fixture_root)
        .map_err(|_| "offline stage fixture parent unavailable")?;
    if !fixture_root_metadata.is_dir() || fixture_root_metadata.file_type().is_symlink() {
        return Err("offline stage fixture parent must be a real directory".into());
    }
    let replay = match &fixture.acquisition {
        AcquisitionFixture::Replay(replay) => {
            verify_replay_fixture(fixture_root, replay, &fixture.provenance)?;
            Some(replay)
        }
        AcquisitionFixture::Retained(_) => None,
    };
    let selector_index_template_raw =
        read_fixture_file(fixture_root, &fixture.selector.archive_template, 16 * 1024)?;
    if digest(&selector_index_template_raw) != fixture.selector.archive_template_sha256 {
        return Err("offline stage fixture child pin mismatch".into());
    }
    if let Some(file) = &fixture.capture.fixture {
        read_fixture_file(fixture_root, file, 32 * 1024 * 1024)?;
    }
    let selector_archive = resolve_directory(fixture_root, &fixture.selector.archive)?;
    let answer_archive = resolve_directory(fixture_root, &fixture.answers.archive)?;
    let protocol = verified
        .artifacts
        .get("protocol")
        .ok_or("operator-protocol-document-unavailable")?;
    let identity = verified
        .artifacts
        .get("candidate_identity")
        .ok_or("operator-candidate-identity-unavailable")?;
    let existing_capture = read_optional_json(fixture_root, fixture.capture.manifest.as_ref())?;
    if let Some(capture) = &existing_capture {
        check_stage_binding(capture, stage_uuid, source_revision)
            .map_err(|_| "offline capture manifest stage binding mismatch")?;
    }
    let existing_pairs = read_optional_json(fixture_root, fixture.answers.pairs_input.as_ref())?;
    let verified_acquisition_manifest: Value =
        serde_json::from_slice(&verified.acquisition_manifest)
            .map_err(|_| "offline verified acquisition manifest invalid")?;
    let cohort = registered_cohort(&verified_acquisition_manifest)?;
    if let Some(pairs) = &existing_pairs {
        validate_pair_cohort_bindings(pairs, &cohort)?;
    }
    let retained_path = match &fixture.acquisition {
        AcquisitionFixture::Retained(retained) => {
            Some(resolve_directory(fixture_root, &retained.collection)?)
        }
        AcquisitionFixture::Replay(_) => None,
    };

    create_output_directory(output_root)?;
    let manifest_path = output_root.join("acquisition-manifest.json");
    let plan_path = output_root.join("acquisition-plan.json");
    let protocol_path = output_root.join("protocol.json");
    let identity_path = output_root.join("candidate-identity.json");
    write_once(&manifest_path, &verified.acquisition_manifest)?;
    write_once(&plan_path, &verified.acquisition_plan)?;
    write_once(&protocol_path, protocol)?;
    write_once(&identity_path, identity)?;
    let snapshot_root = output_root.join("snapshots");
    let acquisition_manifest_sha256 = digest(&verified.acquisition_manifest);
    let mut summary_base = json!({
        "schema": "slopsearx-coverage-offline-frozen-stage-replay/1",
        "stage_uuid": stage_uuid,
        "stage_kind": config["stage_kind"],
        "source_revision": source_revision,
        "config_sha256": verified.config_sha256,
        "checkout_source_sha256": checkout.source_sha256,
        "configured_private_roots": private_roots,
        "fixture_sha256": fixture_pin,
        "status": "offline-replay-inconclusive",
        "provider_requests": 0,
        "fresh_execution_authorized": false,
        "quality_credit": false,
        "product_authorized": false,
        "admission_created": false,
        "development_receipt": development_receipt,
        "fixture_bindings": {
            "acquisition_replay_index_sha256": replay.map(|replay| &replay.replay_index_sha256),
            "selector_archive_template_sha256": fixture.selector.archive_template_sha256,
            "capture_manifest_sha256": fixture.capture.manifest.as_ref().map(|file| &file.sha256),
            "capture_fixture_sha256": fixture.capture.fixture_sha256,
            "answer_pairs_input_sha256": fixture.answers.pairs_input_sha256,
            "answer_archive_receipt_sha256": fixture.answers.response_receipt_sha256,
        },
        "terminal_handoff": {
            "status": "native-gate-calculation-not-present",
            "required_follow_on": ["typed native gate input and canonical input manifest", "native gate calculation receipt", "verified stage finalization and closeout receipts", "independent development pass receipt issuer"],
            "authority_created": false,
        },
    });
    if registered {
        summary_base["schema"] = json!("slopsearx-coverage-registered-stage-execution/1");
        summary_base["execution_profile"] = json!("coverage-acquisition-profile/2");
        summary_base["producer_executable_sha256"] = json!(registered_stage::executable_sha256()?);
        summary_base["acquisition_manifest_sha256"] = json!(acquisition_manifest_sha256);
        summary_base["initial_registration_sha256"] = json!(digest(
            verified
                .artifacts
                .get("initial_registration")
                .ok_or("operator-registration-document-unavailable")?,
        ));
    }
    let mut retained_projection = None;
    let acquisition_step = if let Some(replay) = replay {
        let acquisition_index_path = fixture_root.join(&replay.replay_index.path);
        run_step(&child_args(&[
            OsStr::new("replay-acquisition-stage"),
            manifest_path.as_os_str(),
            OsStr::new(acquisition_manifest_sha256.as_str()),
            plan_path.as_os_str(),
            acquisition_index_path.as_os_str(),
            OsStr::new(replay.replay_index_sha256.as_str()),
            OsStr::new("--snapshots"),
            snapshot_root.as_os_str(),
        ]))?
    } else {
        let AcquisitionFixture::Retained(retained) = &fixture.acquisition else {
            return Err("registered stage acquisition source missing".into());
        };
        let mut projected = load_retained(
            retained_path
                .as_deref()
                .ok_or("registered stage collection directory missing")?,
            &acquisition_manifest_sha256,
            retained,
        )?;
        let retained_artifacts = [
            (
                "retained_collection_evidence_json",
                "frozen-pool-evidence.json",
            ),
            ("retained_collection_receipt_json", "collector-receipt.json"),
        ]
        .into_iter()
        .map(|(field, name)| {
            let raw = projected
                .as_object_mut()
                .and_then(|fields| fields.remove(field))
                .and_then(|raw| match raw {
                    Value::String(raw) => Some(raw),
                    _ => None,
                })
                .ok_or("registered stage retained artifact missing")?;
            write_once(&output_root.join(name), raw.as_bytes())?;
            Ok::<_, String>((name, json!({"path":name,"sha256":digest(raw.as_bytes())})))
        })
        .collect::<Result<BTreeMap<_, _>, _>>()?;
        let projection = projected["pipeline"].take();
        for row in projected["operations"]
            .as_array_mut()
            .ok_or("retained selector operations missing")?
        {
            if let Some(input) = row["selector_input"].as_object_mut() {
                input.remove("capture_bindings");
            }
        }
        if projection["candidate_identity_sha256"] != digest(identity)
            || projection["stage_uuid"] != stage_uuid
            || projection["source_revision"] != source_revision
        {
            return Err("registered stage retained collection identity mismatch".into());
        }
        let acquisition = json!({
            "schema":"slopsearx-coverage-registered-stage-retained-acquisition/1",
            "stage_uuid":stage_uuid,"source_revision":source_revision,
            "stage":config["stage_kind"], "manifest_sha256":acquisition_manifest_sha256,
            "acquisition_plan_sha256":projected["acquisition_plan_sha256"],
            "snapshot_index":{"sha256":projected["snapshot_index_sha256"]},
            "evidence":retained_artifacts["frozen-pool-evidence.json"],
            "collector_receipt":retained_artifacts["collector-receipt.json"],
            "admission_sha256":retained.admission_sha256,
            "status":"complete", "provider_requests":0,
        });
        retained_projection = Some((projected, projection));
        Step::composed(acquisition, true)
    };
    check_stage_binding(&acquisition_step.value, stage_uuid, source_revision)?;
    let acquisition_schema = if retained_projection.is_some() {
        "slopsearx-coverage-registered-stage-retained-acquisition/1"
    } else {
        "slopsearx-coverage-acquisition-stage-replay/1"
    };
    if acquisition_step.value["schema"] != acquisition_schema
        || acquisition_step.value.get("stage").and_then(Value::as_str)
            != config["stage_kind"].as_str()
        || acquisition_step.value["manifest_sha256"] != acquisition_manifest_sha256
        || acquisition_step.value["acquisition_plan_sha256"] != digest(&verified.acquisition_plan)
    {
        return Err("offline acquisition stage kind mismatch".into());
    }
    check_no_authority_claims(&acquisition_step.value)?;
    summary_base["acquisition"] = step_summary(&acquisition_step, &fixture.provenance);
    if !acquisition_step.exit_success || acquisition_step.value["status"] != "complete" {
        let result = inconclusive_summary(&summary_base, "inconclusive-acquisition");
        return emit_inconclusive(output_root, result, &fixture.provenance);
    }
    let snapshot_pin = acquisition_step.value["snapshot_index"]["sha256"]
        .as_str()
        .filter(|pin| is_digest(pin))
        .ok_or("offline acquisition replay did not publish a snapshot index")?;
    let is_retained = retained_projection.is_some();
    let (selector_inputs_step, retained_pipeline) =
        if let Some((projected, pipeline)) = retained_projection {
            (Step::composed(projected, true), Some(pipeline))
        } else {
            (
                run_step(&child_args(&[
                    OsStr::new("prepare-selector-inputs"),
                    snapshot_root.as_os_str(),
                    OsStr::new(snapshot_pin),
                ]))?,
                None,
            )
        };
    check_stage_binding(&selector_inputs_step.value, stage_uuid, source_revision)?;
    if selector_inputs_step.value["schema"]
        != if is_retained {
            "slopsearx-coverage-collected-selector-inputs/1"
        } else {
            "slopsearx-coverage-frozen-selector-inputs/1"
        }
        || selector_inputs_step.value["snapshot_index_sha256"] != snapshot_pin
    {
        return Err("offline selector inputs do not bind acquisition snapshot".into());
    }
    check_no_authority_claims(&selector_inputs_step.value)?;
    summary_base["selector_inputs"] = step_summary(&selector_inputs_step, &fixture.provenance);
    if !selector_inputs_step.exit_success || selector_inputs_step.value["status"] != "complete" {
        let result = inconclusive_summary(&summary_base, "inconclusive-selector-inputs");
        return emit_inconclusive(output_root, result, &fixture.provenance);
    }
    if let (Some(capture), Some(pairs)) = (&existing_capture, &existing_pairs) {
        validate_capture_source_bindings(
            &snapshot_root,
            &selector_inputs_step.value,
            capture,
            pairs,
        )?;
    }
    let projection = match (registered, retained_pipeline) {
        (_, Some(pipeline)) => pipeline,
        (true, None) => registered_stage::replay_projection(
            &verified_acquisition_manifest,
            &selector_inputs_step.value,
            &snapshot_root,
            &digest(identity),
            fixture
                .capture
                .synthetic_candidate_endpoint_sha256
                .as_deref()
                .ok_or("synthetic capture endpoint pin missing")?,
        )?,
        (false, None) => Value::Null,
    };
    let registration_path = output_root.join("initial-registration.json");
    let registration = verified
        .artifacts
        .get("initial_registration")
        .ok_or("operator-registration-document-unavailable")?;
    write_once(&registration_path, registration)?;
    let registration_sha256 = digest(registration);
    let selector_template: SelectorArchiveTemplate =
        serde_json::from_slice(&selector_index_template_raw)
            .map_err(|_| "offline selector archive template invalid")?;
    let registration_value: Value =
        serde_json::from_slice(registration).map_err(|_| "offline stage registration invalid")?;
    let expected_selector_ids = registration_value["operation_ids"]
        .as_array()
        .ok_or("offline stage registration operation inventory missing")?
        .iter()
        .map(|value| {
            value
                .as_str()
                .ok_or("offline stage registration operation inventory invalid")
        })
        .collect::<Result<Vec<_>, _>>()?;
    let template_ids = selector_template
        .operations
        .iter()
        .map(|row| row.operation_id.as_str())
        .collect::<Vec<_>>();
    if selector_template.schema != "slopsearx-coverage-offline-selector-archive-template/1"
        || selector_template.stage_uuid != stage_uuid
        || selector_template.source_revision != source_revision
        || selector_template.registration_sha256 != registration_sha256
        || template_ids != expected_selector_ids
        || selector_template.operations.iter().any(|row| {
            !matches!(&row.receipt_sha256, Value::Null)
                && !row.receipt_sha256.as_str().is_some_and(is_digest)
        })
    {
        return Err("offline selector archive template binding mismatch".into());
    }
    let selector_index = json!({
        "schema": "slopsearx-coverage-selector-archive-index/1",
        "stage_uuid": stage_uuid,
        "source_revision": source_revision,
        "registration_sha256": registration_sha256,
        "snapshot_index_sha256": snapshot_pin,
        "operations": selector_template.operations.iter().map(|row| json!({
            "operation_id": row.operation_id,
            "receipt_sha256": row.receipt_sha256,
        })).collect::<Vec<_>>(),
    });
    let selector_index_path = output_root.join("selector-archive-index.json");
    let selector_index_sha256 = write_value(&selector_index_path, &selector_index)?;
    let selector_step = if is_retained {
        let result = super::selector_stage::replay_verified(
            &selector_inputs_step.value,
            &verified_acquisition_manifest,
            snapshot_pin,
            (&registration_path, &registration_sha256),
            &selector_archive,
            (&selector_index_path, &selector_index_sha256),
        )
        .await?;
        let complete = result["status"] == "complete";
        Step::composed(result, complete)
    } else {
        run_step(&child_args(&[
            OsStr::new("replay-selector-stage"),
            snapshot_root.as_os_str(),
            OsStr::new(snapshot_pin),
            registration_path.as_os_str(),
            OsStr::new(registration_sha256.as_str()),
            selector_archive.as_os_str(),
            selector_index_path.as_os_str(),
            OsStr::new(selector_index_sha256.as_str()),
        ]))?
    };
    check_stage_binding(&selector_step.value, stage_uuid, source_revision)?;
    if selector_step.value["schema"] != "slopsearx-coverage-selector-stage-replay/1"
        || selector_step.value["snapshot_index_sha256"] != snapshot_pin
        || selector_step.value["registration_sha256"] != registration_sha256
        || selector_step.value["archive_index_sha256"] != selector_index_sha256
    {
        return Err("offline selector replay binding mismatch".into());
    }
    check_no_authority_claims(&selector_inputs_step.value)?;
    check_no_authority_claims(&selector_step.value)?;
    summary_base["selector_replay"] = step_summary(&selector_step, &fixture.provenance);
    if !selector_step.exit_success || selector_step.value["status"] != "complete" {
        let result = inconclusive_summary(&summary_base, "inconclusive-selector");
        return emit_inconclusive(output_root, result, &fixture.provenance);
    }

    let (capture_manifest_value, capture_manifest_path, capture_manifest_pin) =
        if let Some(capture) = existing_capture {
            let file = fixture
                .capture
                .manifest
                .as_ref()
                .ok_or("offline capture manifest reference missing")?;
            (capture, fixture_root.join(&file.path), file.sha256.clone())
        } else {
            let capture = projection["capture_manifest"].clone();
            let path = output_root.join("capture-manifest.json");
            let raw = super::frozen_pipeline::canonical_line(&capture)?;
            write_once(&path, &raw)?;
            let pin = digest(&raw);
            if is_retained && projection["capture_manifest_sha256"] != pin {
                return Err("registered stage collection capture manifest pin mismatch".into());
            }
            summary_base["fixture_bindings"]["capture_manifest_sha256"] = json!(pin);
            (capture, path, pin)
        };
    let protocol_sha256 = digest(protocol);
    let capture_schedule_path = output_root.join("capture-schedule.json");
    let capture_schedule_step = run_step(&child_args(&[
        OsStr::new("prepare-source-capture"),
        capture_manifest_path.as_os_str(),
        OsStr::new(capture_manifest_pin.as_str()),
        protocol_path.as_os_str(),
        OsStr::new(protocol_sha256.as_str()),
    ]))?;
    if capture_schedule_step.value["stage_uuid"] != stage_uuid
        || capture_schedule_step.value["source_revision"] != source_revision
        || capture_schedule_step.value["schema"] != "slopsearx-coverage-source-capture-schedule/1"
        || capture_schedule_step.value["source_manifest_sha256"] != capture_manifest_pin
        || capture_schedule_step.value["protocol_sha256"] != protocol_sha256
    {
        return Err("offline capture schedule stage binding mismatch".into());
    }
    check_no_authority_claims(&capture_schedule_step.value)?;
    summary_base["capture_schedule"] = step_summary(&capture_schedule_step, &fixture.provenance);
    if !capture_schedule_step.exit_success {
        let result = inconclusive_summary(&summary_base, "inconclusive-capture-schedule");
        return emit_inconclusive(output_root, result, &fixture.provenance);
    }
    write_value(&capture_schedule_path, &capture_schedule_step.value)?;
    let (capture_step, inventory, inventory_bytes, contexts_raw) = if let Some(file) =
        &fixture.capture.retained_contexts
    {
        let raw = read_fixture_file(fixture_root, file, MAX_STEP_STDOUT)?;
        let (inventory, inventory_bytes) =
            registered_stage::retained_capture_inventory(&raw, stage_uuid, &capture_manifest_pin)?;
        let result = json!({
            "schema":"slopsearx-coverage-retained-capture-input/1",
            "stage_uuid":stage_uuid, "source_revision":source_revision,
            "source_manifest_sha256":capture_manifest_pin, "capture_contexts_input_sha256":file.sha256,
            "inventory_sha256":digest(&inventory_bytes), "status":inventory["status"],
            "provider_requests":0, "native_capture_qualification_verified":false,
        });
        (
            Step::composed(result, true),
            inventory,
            inventory_bytes,
            raw,
        )
    } else {
        let capture_file = fixture
            .capture
            .fixture
            .as_ref()
            .ok_or("offline capture fixture missing")?;
        let capture_fixture_path = fixture_root.join(&capture_file.path);
        let capture_archive = output_root.join("capture-archive");
        let capture_step = run_step(&child_args(&[
            OsStr::new("replay-source-capture"),
            capture_manifest_path.as_os_str(),
            OsStr::new(capture_manifest_pin.as_str()),
            protocol_path.as_os_str(),
            OsStr::new(protocol_sha256.as_str()),
            identity_path.as_os_str(),
            capture_fixture_path.as_os_str(),
            OsStr::new(capture_file.sha256.as_str()),
            OsStr::new("--archive"),
            capture_archive.as_os_str(),
        ]))?;
        check_stage_binding(&capture_step.value, stage_uuid, source_revision)?;
        if capture_step.value["schema"] != "slopsearx-coverage-source-capture-replay/1"
            || capture_step.value["source_manifest_sha256"] != capture_manifest_pin
            || capture_step.value["fixture_sha256"] != capture_file.sha256
        {
            return Err("offline capture replay binding mismatch".into());
        }

        // The offline source replay emits immutable contexts but not the operator's
        // combined inventory. Recompose that inventory from its own verified source
        // manifest and per-source replay outcomes before projection.
        let replay_sources = capture_step.value["sources"]
            .as_array()
            .ok_or("offline capture replay source inventory missing")?;
        let manifest_sources = capture_manifest_value["sources"]
            .as_array()
            .ok_or("offline capture manifest source inventory missing")?;
        if replay_sources.len() != manifest_sources.len() {
            return Err("offline capture replay inventory mismatch".into());
        }
        let inventory_status = match capture_step.value["status"].as_str() {
            Some("complete") => "complete",
            Some("complete-with-source-failures") => "complete-with-source-failures",
            Some("terminal-incomplete") => "terminal-incomplete",
            _ => return Err("offline capture replay outcome invalid".into()),
        };
        let mut inventory_rows = Vec::with_capacity(replay_sources.len());
        let mut artifacts = BTreeMap::new();
        for (source, replay) in manifest_sources.iter().zip(replay_sources) {
            if source["task_id"] != replay["task_id"] || source["source_id"] != replay["source_id"]
            {
                return Err("offline capture source order mismatch".into());
            }
            let mut row = source
                .as_object()
                .cloned()
                .ok_or("offline capture source invalid")?;
            for key in [
                "status",
                "context_artifact",
                "context_artifact_sha256",
                "context_sha256",
                "context_characters",
            ] {
                if let Some(value) = replay.get(key) {
                    row.insert(key.to_owned(), value.clone());
                }
            }
            if let Some(name) = row.get("context_artifact").and_then(Value::as_str) {
                let context_path = capture_archive.join(stage_uuid).join(name);
                let context = read_bounded(&context_path, 64_000)?;
                let parsed: Value = serde_json::from_slice(&context)
                    .map_err(|_| "offline capture context artifact invalid")?;
                if digest(&context) != row["context_artifact_sha256"] {
                    return Err("offline capture context artifact pin mismatch".into());
                }
                artifacts.insert(
                    name.to_owned(),
                    String::from_utf8(context)
                        .map_err(|_| "offline capture context artifact is not UTF-8")?,
                );
                let _ = parsed;
            }
            inventory_rows.push(Value::Object(row));
        }
        let mut inventory = json!({
            "schema": "coverage-source-capture-inventory/1",
            "stage_uuid": stage_uuid,
            "status": inventory_status,
            "sources": inventory_rows,
        });
        if registered {
            inventory["source_manifest_sha256"] = json!(capture_manifest_pin);
        }
        let inventory_bytes = super::frozen_pools::document(&inventory)?;
        let inventory_pin = digest(&inventory_bytes);
        let contexts_input = json!({
            "stage_uuid":stage_uuid,
            "inventory_json":String::from_utf8(inventory_bytes.clone()).map_err(|_| "offline capture inventory is not UTF-8")?,
            "inventory_sha256":inventory_pin, "context_artifacts":artifacts,
        });
        let contexts_raw = super::frozen_pools::document(&contexts_input)?;
        (capture_step, inventory, inventory_bytes, contexts_raw)
    };
    let inventory_status = inventory["status"]
        .as_str()
        .ok_or("capture inventory status missing")?;
    let inventory_path = output_root.join("capture-inventory.json");
    let inventory_pin = digest(&inventory_bytes);
    write_once(&inventory_path, &inventory_bytes)?;
    summary_base["capture_replay"] = step_summary(&capture_step, &fixture.provenance);
    if inventory_status == "terminal-incomplete" || !capture_step.exit_success {
        let mut result = inconclusive_summary(&summary_base, "incomplete-capture");

        result["capture_inventory_sha256"] = json!(inventory_pin);
        return emit_inconclusive(output_root, result, &fixture.provenance);
    }
    let contexts_input_path = output_root.join("capture-contexts-input.json");
    let contexts_input_pin = digest(&contexts_raw);
    write_once(&contexts_input_path, &contexts_raw)?;
    let contexts_step = if registered {
        let sources = capture_manifest_value["sources"]
            .as_array()
            .ok_or("registered stage capture sources missing")?;
        let contexts = super::capture_contexts::project_bound_raw(
            &contexts_raw,
            &contexts_input_pin,
            stage_uuid,
            &capture_manifest_pin,
            sources,
        )?;
        Step::composed(contexts, true)
    } else {
        run_step(&child_args(&[
            OsStr::new("project-capture-contexts"),
            contexts_input_path.as_os_str(),
            OsStr::new(contexts_input_pin.as_str()),
        ]))?
    };
    if contexts_step
        .value
        .get("stage_uuid")
        .and_then(Value::as_str)
        != Some(stage_uuid)
    {
        return Err("offline capture contexts stage binding mismatch".into());
    }
    if contexts_step.value["schema"] != "slopsearx-coverage-capture-contexts/1"
        || contexts_step.value["inventory_sha256"] != inventory_pin
    {
        return Err("offline capture contexts inventory binding mismatch".into());
    }
    check_no_authority_claims(&contexts_step.value)?;
    summary_base["capture_contexts"] = step_summary(&contexts_step, &fixture.provenance);
    if !contexts_step.exit_success {
        let result = inconclusive_summary(&summary_base, "inconclusive-capture-contexts");
        return emit_inconclusive(output_root, result, &fixture.provenance);
    }

    let (pairs_input, pairs_input_path, pairs_input_pin) = if let Some(pairs) = existing_pairs {
        let file = fixture
            .answers
            .pairs_input
            .as_ref()
            .ok_or("offline answer pairs missing")?;
        (pairs, fixture_root.join(&file.path), file.sha256.clone())
    } else {
        let pairs = registered_stage::pair_input(
            &cohort,
            &projection,
            &contexts_step.value,
            &selector_step.value,
        )?;
        let raw = serde_json::to_vec(&pairs)
            .map_err(|_| "registered stage answer pairs cannot be encoded")?;
        let path = output_root.join("answer-pairs-input.json");
        write_once(&path, &raw)?;
        let pin = digest(&raw);
        summary_base["fixture_bindings"]["answer_pairs_input_sha256"] = json!(pin);
        (pairs, path, pin)
    };
    let pairs_step = run_step(&child_args(&[
        OsStr::new("prepare-answer-pairs"),
        pairs_input_path.as_os_str(),
        OsStr::new(pairs_input_pin.as_str()),
    ]))?;
    if pairs_step.value["schema"] != "slopsearx-coverage-answer-pairs/1"
        || pairs_step.value["input_sha256"] != pairs_input_pin
        || pairs_step.value["provider_requests"] != 0
    {
        return Err("offline answer pair output binding mismatch".into());
    }
    check_no_authority_claims(&pairs_step.value)?;
    summary_base["answer_pairs"] = step_summary(&pairs_step, &fixture.provenance);
    if !pairs_step.exit_success {
        let result = inconclusive_summary(&summary_base, "inconclusive-answer-pairs");
        return emit_inconclusive(output_root, result, &fixture.provenance);
    }
    validate_pair_bindings(
        &pairs_input,
        &selector_inputs_step.value,
        &selector_step.value,
        &contexts_step.value,
    )?;
    let pairs_output_path = output_root.join("answer-pairs.json");
    write_value(&pairs_output_path, &pairs_step.value)?;
    let request_input = super::answer_pairs::request_schedule_input(&pairs_step.value)?;
    let request_input_path = output_root.join("answer-request-input.json");
    let request_input_pin = write_value(&request_input_path, &request_input)?;
    let request_step = run_step(&child_args(&[
        OsStr::new("prepare-answer-requests"),
        request_input_path.as_os_str(),
        OsStr::new(request_input_pin.as_str()),
    ]))?;
    let operations = request_step.value["operations"]
        .as_array()
        .filter(|rows| rows.len() == fixture.answers.response_receipt_sha256.len())
        .ok_or("offline answer response inventory incomplete")?;
    if request_step.value["schema"] != "slopsearx-coverage-answer-request-schedule/1"
        || request_step.value["input_sha256"] != request_input_pin
        || request_step.value["provider_requests"] != 0
    {
        return Err("offline answer request schedule binding mismatch".into());
    }
    check_no_authority_claims(&request_step.value)?;
    summary_base["answer_requests"] = step_summary(&request_step, &fixture.provenance);
    if !request_step.exit_success {
        let result = inconclusive_summary(&summary_base, "inconclusive-answer-request-schedule");
        return emit_inconclusive(output_root, result, &fixture.provenance);
    }
    let expected_ids = operations
        .iter()
        .map(|row| {
            row["operation_id"]
                .as_str()
                .ok_or("offline answer operation identity missing")
        })
        .collect::<Result<BTreeSet<_>, _>>()?;
    if expected_ids.len() != operations.len()
        || expected_ids
            != fixture
                .answers
                .response_receipt_sha256
                .keys()
                .map(String::as_str)
                .collect()
    {
        return Err("offline answer response operation inventory mismatch".into());
    }
    super::response_archive::verify_stage_inventory(&answer_archive, stage_uuid, &expected_ids)?;
    let mut answer_replays = Vec::with_capacity(operations.len());
    let mut answer_steps_success = true;
    for (operation_index, operation) in operations.iter().enumerate() {
        let input = make_answer_replay_input(
            &fixture.answers,
            &request_step.value,
            &pairs_step.value,
            &pairs_input,
            operation,
            stage_uuid,
            source_revision,
        )?;
        let id = operation["operation_id"]
            .as_str()
            .ok_or("offline answer operation identity missing")?;
        let input_path = output_root.join(format!("answer-replay-{}.json", digest(id.as_bytes())));
        let input_pin = write_value(&input_path, &input)?;
        let replay_step = run_step(&child_args(&[
            OsStr::new("replay-registered-answer"),
            input_path.as_os_str(),
            OsStr::new(input_pin.as_str()),
            answer_archive.as_os_str(),
        ]))?;
        check_stage_binding(&replay_step.value, stage_uuid, source_revision)?;
        if replay_step.value["schema"] != "slopsearx-coverage-answer-replay/1"
            || replay_step.value["operation_id"] != id
            || replay_step.value["request_sha256"] != operation["request_sha256"]
            || replay_step.value["archive_receipt_sha256"]
                != fixture.answers.response_receipt_sha256[id]
            || replay_step.value["provider_requests"] != 0
        {
            return Err("offline answer replay binding mismatch".into());
        }
        let status = replay_step.value["observations"]["status"]
            .as_str()
            .unwrap_or_default();
        check_no_authority_claims(&replay_step.value)?;
        let accepted = replay_step.exit_success
            && matches!(status, "readiness-complete" | "answer-structurally-valid");
        answer_replays.push(with_fixture_provenance(
            json!({
                "operation_id": id,
                "status": status,
                "receipt": replay_step.value,
                "process_exit_success": replay_step.exit_success,
                "stderr_sha256": replay_step.stderr_sha256,
            }),
            &fixture.provenance,
        ));
        answer_steps_success &= accepted;
        if !accepted {
            let remaining = operations[operation_index + 1..]
                .iter()
                .map(|row| row["operation_id"].clone())
                .collect::<Vec<_>>();
            let mut result = inconclusive_summary(&summary_base, "inconclusive-answer");

            result["answer_replays"] = json!(answer_replays);
            result["remaining_answer_operations"] =
                json!({"status": "not-run-after-inconclusive-answer", "operation_ids": remaining});
            return emit_inconclusive(output_root, result, &fixture.provenance);
        }
    }
    for value in [
        &acquisition_step.value,
        &selector_inputs_step.value,
        &selector_step.value,
        &capture_schedule_step.value,
        &capture_step.value,
        &contexts_step.value,
        &pairs_step.value,
        &request_step.value,
    ] {
        check_no_authority_claims(value)?;
    }
    for replay in &answer_replays {
        check_no_authority_claims(&replay["receipt"])?;
    }
    let complete = acquisition_step.exit_success
        && selector_inputs_step.exit_success
        && selector_step.exit_success
        && capture_schedule_step.exit_success
        && capture_step.exit_success
        && contexts_step.exit_success
        && pairs_step.exit_success
        && request_step.exit_success
        && acquisition_step.value["status"] == "complete"
        && selector_inputs_step.value["status"] == "complete"
        && selector_step.value["status"] == "complete"
        && capture_step.value["status"] == "complete"
        && answer_steps_success;
    let mut result = summary_base;
    result["status"] = json!(if complete {
        "offline-replay-complete-awaiting-native-gate-calculation"
    } else {
        "offline-replay-inconclusive"
    });
    result["answer_replays"] = json!(answer_replays);
    emit_result(output_root, result, &fixture.provenance, complete)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Cursor;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static SCRATCH_SEQUENCE: AtomicU64 = AtomicU64::new(0);

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            let root = std::env::var_os("SLOPSEARX_TEST_TEMP_ROOT")
                .map(PathBuf::from)
                .expect("configure SLOPSEARX_TEST_TEMP_ROOT for offline coordinator tests");
            assert!(root.is_absolute());
            let metadata = fs::symlink_metadata(&root).unwrap();
            assert!(metadata.is_dir() && !metadata.file_type().is_symlink());
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let sequence = SCRATCH_SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let path = root.join(format!(
                "ssx-offline-stage-{}-{nonce}-{sequence}",
                std::process::id()
            ));
            fs::create_dir(&path).expect("create unique offline-stage test directory");
            Self(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn verified_confirmation(
        receipt_path: &Path,
        receipt_sha256: String,
    ) -> operator_inputs::VerifiedOperatorInputs {
        operator_inputs::VerifiedOperatorInputs {
            pool_mode: operator_inputs::PoolInputMode::FrozenPool,
            config: json!({
                "stage_kind": "confirmation",
                "stage_uuid": "11111111-1111-4111-8111-111111111111",
                "source_revision": "a".repeat(40),
                "development_stage_uuid": "22222222-2222-4222-8222-222222222222",
                "development_receipt_sha256": receipt_sha256,
                "forbidden_stage_uuids": ["33333333-3333-4333-8333-333333333333"],
                "private_paths": {"development_pass_receipt": receipt_path},
            }),
            report: json!({}),
            checkout: operator_inputs::CheckoutInputs {
                source_revision: "a".repeat(40),
                frozen_pool_mode: true,
                paths: BTreeMap::new(),
                material_bytes: BTreeMap::new(),
                source_pins: None,
                directories: BTreeMap::new(),
            },
            artifacts: BTreeMap::new(),
            artifact_sha256: BTreeMap::from([
                ("protocol".into(), "b".repeat(64)),
                ("qualified_source_closure".into(), "c".repeat(64)),
            ]),
            acquisition_manifest: Vec::new(),
            acquisition_plan: Vec::new(),
            config_sha256: "d".repeat(64),
        }
    }

    #[cfg(unix)]
    #[test]
    fn confirmation_receipt_verification_checks_exact_fields_pin_and_cross_bindings() {
        use std::os::unix::fs::PermissionsExt;

        let scratch = Scratch::new();
        let receipt_path = scratch.0.join("development-pass.json");
        let receipt = json!({
            "schema": "coverage-study-development-gate-receipt/1",
            "stage_uuid": "22222222-2222-4222-8222-222222222222",
            "stage_kind": "development",
            "status": "passed",
            "protocol_sha256": "b".repeat(64),
            "source_revision": "a".repeat(40),
            "source_closure_sha256": "c".repeat(64),
            "result_sha256": "e".repeat(64),
        });
        let raw = serde_json::to_vec(&receipt).unwrap();
        fs::write(&receipt_path, &raw).unwrap();
        fs::set_permissions(&receipt_path, fs::Permissions::from_mode(0o600)).unwrap();
        let verified = verified_confirmation(&receipt_path, digest(&raw));
        assert_eq!(
            operator_inputs::verify_development_receipt(&verified).unwrap()["status"],
            "verified"
        );

        let mut wrong_binding = verified_confirmation(&receipt_path, digest(&raw));
        wrong_binding
            .artifact_sha256
            .insert("protocol".into(), "f".repeat(64));
        assert_eq!(
            operator_inputs::verify_development_receipt(&wrong_binding).unwrap_err(),
            "operator-config-development-receipt-binding-mismatch"
        );

        let duplicate = format!(
            "{{\"schema\":\"coverage-study-development-gate-receipt/1\",\"schema\":\"coverage-study-development-gate-receipt/1\",\"stage_uuid\":\"22222222-2222-4222-8222-222222222222\",\"stage_kind\":\"development\",\"status\":\"passed\",\"protocol_sha256\":\"{}\",\"source_revision\":\"{}\",\"source_closure_sha256\":\"{}\",\"result_sha256\":\"{}\"}}",
            "b".repeat(64),
            "a".repeat(40),
            "c".repeat(64),
            "e".repeat(64),
        );
        fs::write(&receipt_path, &duplicate).unwrap();
        fs::set_permissions(&receipt_path, fs::Permissions::from_mode(0o600)).unwrap();
        let duplicate_pin = digest(duplicate.as_bytes());
        assert_eq!(
            operator_inputs::verify_development_receipt(&verified_confirmation(
                &receipt_path,
                duplicate_pin,
            ))
            .unwrap_err(),
            "operator-config-development-receipt-json-invalid"
        );
    }

    #[test]
    fn timed_out_child_is_terminated_and_reaped() {
        let arguments = vec![
            OsString::from("--exact"),
            OsString::from("offline_stage::tests::child_test_process_sleeps"),
            OsString::from("--nocapture"),
        ];
        let error = match run_step_with_timeout(&arguments, Duration::from_millis(30)) {
            Ok(_) => panic!("sleeping child unexpectedly completed"),
            Err(error) => error,
        };
        assert!(error.contains("timed out and was terminated"));
    }

    #[test]
    fn subprocess_output_is_bounded_while_excess_bytes_are_drained() {
        let input = Cursor::new(vec![b'x'; MAX_STEP_STDERR + 1]);
        let (captured, exceeded) = read_pipe(input, MAX_STEP_STDERR).unwrap();
        assert_eq!(captured.len(), MAX_STEP_STDERR);
        assert!(exceeded);
    }

    #[test]
    fn nested_component_claims_cannot_create_authority_or_credit() {
        check_no_authority_claims(&json!({
            "provider_requests": 0,
            "receipt": {"quality_credit": false, "fresh_execution_authorized": false}
        }))
        .unwrap();
        for value in [
            json!({"provider_requests": 1}),
            json!({"nested": {"quality_credit": true}}),
            json!({"fresh_execution_authorized": true}),
        ] {
            assert!(check_no_authority_claims(&value).is_err());
        }
    }

    #[test]
    fn answer_task_text_and_checks_bind_to_registered_cohort() {
        let cases = (1..=8)
            .map(|index| {
                json!({
                    "task_id": format!("D27-R{index:02}"),
                    "search_query": "API deprecation strategy",
                    "task_question": "How should an internal platform retire an API?",
                    "purpose": "Find evidence on migration readiness.",
                    "critical_facets": [
                        {"facet_id": "D27-Q01-F1", "critical_checks": ["What inventory is collected?", "How are unknown consumers treated?"]},
                        {"facet_id": "D27-Q01-F2", "critical_checks": ["What is the notice period?", "How is impact checked?"]},
                    ],
                })
            })
            .collect::<Vec<_>>();
        let cohort = json!({"research_cases": cases});
        let pairs = (1..=8)
            .map(|index| {
                json!({
                    "task_index": index,
                    "task_id": format!("D27-R{index:02}"),
                    "task_question": "API deprecation strategy",
                    "purpose": "How should an internal platform retire an API?\nFind evidence on migration readiness.",
                    "critical_checks": [
                        {"id": "D27-Q01-F1-C1", "description": "What inventory is collected?"},
                        {"id": "D27-Q01-F1-C2", "description": "How are unknown consumers treated?"},
                        {"id": "D27-Q01-F2-C1", "description": "What is the notice period?"},
                        {"id": "D27-Q01-F2-C2", "description": "How is impact checked?"},
                    ],
                })
            })
            .collect::<Vec<_>>();
        let valid = json!(pairs);
        let cohort = registered_cohort(&cohort).unwrap();
        validate_pair_cohort_bindings(&valid, &cohort).unwrap();

        for (field, replacement) in [
            ("task_question", json!("resealed wrong question")),
            ("purpose", json!("resealed wrong purpose")),
            (
                "critical_checks",
                json!([{"id": "D27-Q01-F1-C1", "description": "resealed wrong check"}]),
            ),
        ] {
            let mut tampered = valid.clone();
            tampered[0][field] = replacement;
            assert!(
                validate_pair_cohort_bindings(&tampered, &cohort).is_err(),
                "accepted resealed {field}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn generated_artifact_inventory_binds_files_and_rejects_symlinks() {
        use std::os::unix::fs::symlink;

        let scratch = Scratch::new();
        let nested = scratch.0.join("snapshots");
        fs::create_dir(&nested).unwrap();
        fs::write(nested.join("pool.json"), b"pinned snapshot").unwrap();
        let inventory = output_inventory(&scratch.0).unwrap();
        assert_eq!(inventory["file_count"], 1);
        assert_eq!(
            inventory["files"]["snapshots/pool.json"],
            digest(b"pinned snapshot")
        );

        symlink(nested.join("pool.json"), scratch.0.join("linked.json")).unwrap();
        assert_eq!(
            output_inventory(&scratch.0).unwrap_err(),
            "offline stage output inventory contains symlink"
        );
    }

    #[test]
    fn child_test_process_sleeps() {
        if std::env::args().any(|argument| argument == "--exact") {
            thread::sleep(Duration::from_secs(5));
        }
    }

    #[test]
    fn capture_fixture_source_map_is_derived_from_the_verified_frozen_results() {
        let scratch = Scratch::new();
        let snapshots = scratch.0.join("snapshots");
        fs::create_dir(&snapshots).unwrap();
        let url = "https://example.test/evidence?utm_source=fixture&keep=1";
        let source_id = format!("s-{}", digest(normalise_url(url).as_bytes()));
        let snapshot = super::super::frozen_pools::document(&json!({
            "schema": "slopsearx-coverage-frozen-replay-pool/1",
            "operation": {
                "operation_id": "R01",
                "canonical_response": {"results": [{"url": url, "title": "Pinned title", "engine": "arxiv"}]}
            }
        }))
        .unwrap();
        let snapshot_pin = digest(&snapshot);
        fs::write(
            snapshots.join(super::super::frozen_pools::operation_filename(0)),
            &snapshot,
        )
        .unwrap();
        let selector_inputs = json!({
            "operations": [{
                "kind": "research", "operation_id": "R01", "snapshot_sha256": snapshot_pin
            }]
        });
        let capture_manifest = json!({
            "sources": [{"task_id": "R01", "source_id": source_id, "url": url, "result_index": 1, "title": "Pinned title", "engine": "arxiv"}]
        });
        let pair_input = json!([{
            "task_id": "R01",
            "source_id_by_card_id": {"c0": source_id}
        }]);
        validate_capture_source_bindings(
            &snapshots,
            &selector_inputs,
            &capture_manifest,
            &pair_input,
        )
        .unwrap();

        for (field, replacement) in [
            ("title", json!("a resealed unrelated title")),
            ("engine", json!("a-resealed-unrelated-engine")),
        ] {
            let mut tampered = capture_manifest.clone();
            tampered["sources"][0][field] = replacement;
            assert_eq!(
                validate_capture_source_bindings(
                    &snapshots,
                    &selector_inputs,
                    &tampered,
                    &pair_input,
                )
                .unwrap_err(),
                "offline capture source does not bind to the registered frozen result"
            );
        }

        let mut tampered = pair_input;
        tampered[0]["source_id_by_card_id"]["c0"] = json!("s-wrong");
        assert_eq!(
            validate_capture_source_bindings(
                &snapshots,
                &selector_inputs,
                &capture_manifest,
                &tampered,
            )
            .unwrap_err(),
            "offline answer source map differs from registered frozen results"
        );
    }
}
