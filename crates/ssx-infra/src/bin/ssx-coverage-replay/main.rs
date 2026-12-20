//! Native coverage-study replay and operator-qualified source capture.
// Shared per-inventory aggregate cap for offline-stage outputs and saved-origin packages.
const MAX_ARTIFACT_INVENTORY_TOTAL_BYTES: u64 = 512 * 1024 * 1024;

mod acquisition;
mod acquisition_archive;
mod acquisition_authority;
mod acquisition_cooldown;
mod acquisition_execution;
mod acquisition_guard;
#[cfg(all(unix, any(target_os = "linux", test)))]
mod acquisition_live_pools;
#[cfg(all(unix, any(target_os = "linux", test)))]
mod acquisition_live_stage;
#[cfg(all(unix, any(target_os = "linux", test)))]
mod acquisition_live_terminal;
mod acquisition_stage;
#[cfg(all(unix, any(target_os = "linux", test)))]
mod acquisition_wire;
#[cfg(all(unix, any(target_os = "linux", test)))]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod answer_authority;
#[cfg(all(unix, any(target_os = "linux", test)))]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod answer_coordinator;
mod answer_pairs;
mod answer_replay;
#[cfg(all(unix, any(target_os = "linux", test)))]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod answer_stage;
#[cfg(all(unix, any(target_os = "linux", test)))]
mod answer_wire;
mod capture_artifacts;
#[cfg(unix)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod capture_authority;
#[cfg(target_os = "linux")]
mod capture_body;
mod capture_contexts;
mod capture_execution;
#[cfg(target_os = "linux")]
mod capture_http;
#[cfg(target_os = "linux")]
mod capture_live;
mod capture_schedule;
#[cfg(any(target_os = "linux", test))]
#[path = "../../coverage_collection.rs"]
mod coverage_collection;
#[path = "../../coverage_guarded_driver.rs"]
mod coverage_guarded_driver;
mod coverage_request;
mod coverage_response;
#[cfg(unix)]
mod frozen_collection_receipts;
#[cfg(unix)]
mod frozen_collection_selector;
mod frozen_pipeline;
mod frozen_pools;
#[cfg(unix)]
mod frozen_request_ledger;
mod guarded_driver;
mod intent_replay;
#[cfg(unix)]
mod late_registration;
#[cfg(target_os = "linux")]
mod live_acquisition;
mod offline_stage;
#[cfg(target_os = "linux")]
mod operator_authority;
mod operator_checkout;
mod operator_frozen_data;
mod operator_inputs;
#[cfg(target_os = "linux")]
mod operator_stage;
#[cfg(any(target_os = "linux", test))]
mod owned_wire;
#[cfg(unix)]
mod private_artifacts;
#[cfg(target_os = "linux")]
mod registered_selector;
mod registered_stage;
mod response_archive;
#[cfg(target_os = "linux")]
mod retained_evaluation;
#[cfg(unix)]
mod retained_pairs;
#[cfg(unix)]
mod saved_import;
#[cfg(unix)]
mod saved_package;
mod selector_inputs;
mod selector_stage;
#[cfg(all(unix, any(target_os = "linux", test)))]
mod selector_wire;
mod study_preflight;
mod transport;
mod w0_request;
mod w0_response;

use serde::Deserialize;
use serde_json::{Value, json};
use ssx_application::SearchContext;
use ssx_domain::{AdapterResponse, SearchRequest, storage};
use ssx_infra::{
    adapters::{
        AllowAllAdmission, BroadApiConfig, CommunityConfig, CommunitySettings, GitHubConfig,
        WikipediaConfig,
        arxiv_expat::AtomPool,
        arxiv_runtime::{self, ArxivConfig},
        openalex_runtime::{self, OpenAlexConfig},
        register_broad_api, register_community,
        scholarly_config::Scalar,
    },
    http::{AdapterHttp, Transport},
};
use ssx_registry::Registry;
use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::{Read, Write},
    num::NonZeroUsize,
    path::Path,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use transport::{Engine, EngineReplay, MAX_BUNDLE_BYTES};

const USAGE: &str = "Usage: ssx-coverage-replay replay --plan PLAN --plan-sha256 SHA256 --input BUNDLE --input-sha256 SHA256 --output RECEIPT\n       ssx-coverage-replay BUNDLE SHA256 PLAN.json\n       ssx-coverage-replay verify-operator-inputs --config PATH --config-sha256 SHA256 [--checkout PATH]\n       ssx-coverage-replay prepare-acquisition MANIFEST SHA256 ACQUISITION_PLAN\n       ssx-coverage-replay prepare-answer-pairs INPUT SHA256\n       ssx-coverage-replay prepare-answer-requests INPUT SHA256\n       ssx-coverage-replay prepare-answer-material INPUT SHA256 STAGE_UUID\n       ssx-coverage-replay replay-registered-answer INPUT SHA256 ARCHIVE\n       ssx-coverage-replay dispatch-registered-answer LEASE_DIRECTORY (Linux)\n       ssx-coverage-replay project-capture-contexts INPUT SHA256\n       ssx-coverage-replay prepare-source-capture MANIFEST SHA256 PROTOCOL SHA256 [--permit RECEIPT SHA256 CANDIDATE_IDENTITY]\n       ssx-coverage-replay replay-source-capture MANIFEST SHA256 PROTOCOL SHA256 CANDIDATE_IDENTITY FIXTURE SHA256 [--archive DIRECTORY]\n       ssx-coverage-replay source-capture-source-sha256 (Linux)\n       ssx-coverage-replay capture-sources MANIFEST SHA256 PROTOCOL SHA256 CANDIDATE_IDENTITY ADMISSION SHA256 CANDIDATE_HTTPS_URL LEASE_DIRECTORY RECEIPT_DIRECTORY [--token-file PATH] (Linux)\n       ssx-coverage-replay replay-acquisition-operation MANIFEST SHA256 ACQUISITION_PLAN OPERATION BUNDLE SHA256\n       ssx-coverage-replay replay-acquisition-stage MANIFEST SHA256 ACQUISITION_PLAN INDEX SHA256 [--snapshots DIRECTORY] [--admission DESCRIPTOR SHA256 LEASE_DIRECTORY]\n       ssx-coverage-replay compile-frozen-collection-receipts COLLECTION MANIFEST_SHA256 ADMISSION_SHA256 (Unix)\n       ssx-coverage-replay collect-frozen-pools INPUT_DIRECTORY DESCRIPTOR_SHA256 COLLECTION LEASE_DIRECTORY (Linux)\n       ssx-coverage-replay publish-frozen-collection-receipts COLLECTION MANIFEST_SHA256 ADMISSION_SHA256 STAGE_CLOCK (Linux)\n       ssx-coverage-replay compile-frozen-request-ledger COLLECTION MANIFEST_SHA256 ATTEMPTS (Unix)\n       ssx-coverage-replay prepare-collected-selector-inputs COLLECTION MANIFEST_SHA256 ADMISSION_SHA256 EVIDENCE_SHA256 (Unix)\n       ssx-coverage-replay prepare-frozen-pipeline-inputs COLLECTION MANIFEST_SHA256 ADMISSION_SHA256 EVIDENCE_SHA256 (Unix)\n       ssx-coverage-replay prepare-frozen-consumer-inputs PIPELINE SHA256 INPUT SHA256\n       ssx-coverage-replay prepare-frozen-answer-pair-input PIPELINE SHA256 INPUT SHA256\n       ssx-coverage-replay compile-collected-selector-request COLLECTION MANIFEST_SHA256 ADMISSION_SHA256 EVIDENCE_SHA256 OPERATION ARM VARIANT (Unix)\n       ssx-coverage-replay replay-collected-selector-response COLLECTION MANIFEST_SHA256 ADMISSION_SHA256 EVIDENCE_SHA256 OPERATION ARM VARIANT ARCHIVE RECEIPT_SHA256 (Unix)\n       ssx-coverage-replay prepare-selector-inputs SNAPSHOTS SHA256\n       ssx-coverage-replay compile-coverage-request SNAPSHOTS SHA256 OPERATION [base|repeat|rotate]\n       ssx-coverage-replay compile-w0-request SNAPSHOTS SHA256 OPERATION [base|repeat|rotate]\n       ssx-coverage-replay replay-w0-response SNAPSHOTS SHA256 OPERATION VARIANT ARCHIVE RECEIPT_SHA256\n       ssx-coverage-replay replay-coverage-response SNAPSHOTS SHA256 OPERATION VARIANT ARCHIVE RECEIPT_SHA256\n       ssx-coverage-replay replay-selector-stage SNAPSHOTS SHA256 REGISTRATION SHA256 ARCHIVE INDEX SHA256\n       ssx-coverage-replay replay-intent-ranking MANIFEST SHA256 STAGE_UUID SOURCE_REVISION ARCHIVE_ROOT OP1[,OP2...] [--result-sha256 SHA256]\n       ssx-coverage-replay import-registered-development-corpus --inputs PATH --inputs-sha256 SHA256 --authority-receipt PATH --authority-receipt-sha256 SHA256 --output-directory PATH (Unix)\n       ssx-coverage-replay verify-saved-package COLLECTION CAPTURE SHA256 [--plan SHA256 [SIDECAR]] [--runner-source SHA256 SIDECAR] (Unix)";
const MAX_PLAN_BYTES: usize = 64 * 1024;
const GUARDED_DRIVER_USAGE: &str = "ssx-coverage-replay guarded-driver --status\n       ssx-coverage-replay guarded-driver inspect --config PATH --config-sha256 SHA256 --checkout PATH";
const SAVED_ORIGIN_USAGE: &str = "ssx-coverage-replay inspect-saved-origin COLLECTION CAPTURE (Unix; historical package integrity only)";
const OFFLINE_STAGE_USAGE: &str = concat!(
    "ssx-coverage-replay replay-registered-frozen-stage --config PATH --config-sha256 SHA256 ",
    "--checkout PATH --fixture PATH --fixture-sha256 SHA256 --output-directory PATH"
);
const REGISTERED_STAGE_USAGE: &str = "ssx-coverage-replay run-registered-stage --config PATH --config-sha256 SHA256 --checkout PATH --offline-input PATH --offline-input-sha256 SHA256 --output-directory PATH";
const LIVE_ACQUISITION_USAGE: &str = "ssx-coverage-replay run-registered-live-acquisition --config PATH --config-sha256 SHA256 --checkout PATH --authority-directory PATH --authority-sha256 SHA256 --output-directory PATH (Linux)";
#[cfg(target_os = "linux")]
const OPERATOR_STAGE_USAGE: &str = "ssx-coverage-replay run-registered-stage --config PATH --config-sha256 SHA256 --checkout PATH --authority-directory PATH --authority-sha256 SHA256 --output-directory PATH (Linux)";
#[cfg(target_os = "linux")]
const REGISTERED_SELECTOR_USAGE: &str = "ssx-coverage-replay derive-registered-selector --config PATH --config-sha256 SHA256 --checkout PATH --retained-input PATH --retained-input-sha256 SHA256 (Linux; read-only)";
const RETAINED_PAIRS_USAGE: &str = "ssx-coverage-replay prepare-registered-frozen-pairs --config PATH --config-sha256 SHA256 --checkout PATH --retained-input PATH --retained-input-sha256 SHA256 --output-directory PATH (Unix)";
const ANSWER_EXECUTION_USAGE: &str = "ssx-coverage-replay execute-registered-answer-stage --config PATH --config-sha256 SHA256 --checkout PATH --answer-pair-input PATH --answer-pair-input-sha256 SHA256 [--native-request-sha256 SHA256 --native-executable-sha256 SHA256 [--active-registration-sha256 SHA256]] (Linux)";
const ANSWER_STAGE_USAGE: &str = "ssx-coverage-replay inspect-answer-stage-handoff --config PATH --config-sha256 SHA256 --checkout PATH --answer-pair-input PATH --answer-pair-input-sha256 SHA256 [--native-request-sha256 SHA256 --native-executable-sha256 SHA256 [--active-registration-sha256 SHA256]] (Linux; read-only)";
const MAX_DISPATCHES: usize = 32;
const PLAN_DEADLINE: Duration = Duration::from_secs(30);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    schema: String,
    plan_id: String,
    dispatches: Vec<Dispatch>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Dispatch {
    engine: Engine,
    query: String,
    base_url: String,
    max_results: u8,
}

impl Plan {
    fn validate(&self) -> Result<(), String> {
        if self.schema != "slopsearx-coverage-replay-plan/1"
            || self.plan_id.is_empty()
            || self.plan_id.len() > 128
            || !self
                .plan_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
            || !(1..=MAX_DISPATCHES).contains(&self.dispatches.len())
        {
            return Err("invalid coverage replay plan".into());
        }
        for item in &self.dispatches {
            let url = url::Url::parse(&item.base_url).map_err(|_| "invalid adapter base URL")?;
            if url.scheme() != "https"
                || url.host_str().is_none()
                || !url.username().is_empty()
                || url.password().is_some()
                || url.query().is_some()
                || url.fragment().is_some()
                || item.query.is_empty()
                || item.query.len() > 4096
                || !(1..=100).contains(&item.max_results)
            {
                return Err("invalid coverage replay dispatch".into());
            }
        }
        Ok(())
    }
}

fn read_bounded(path: &Path, limit: usize) -> Result<Vec<u8>, String> {
    if !path
        .metadata()
        .map_err(|error| error.to_string())?
        .is_file()
    {
        return Err("replay input must be a regular file".into());
    }
    let mut data = Vec::new();
    File::open(path)
        .map_err(|error| error.to_string())?
        .take(limit as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|error| error.to_string())?;
    if data.len() > limit {
        return Err("replay input exceeds its size limit".into());
    }
    Ok(data)
}

fn configured_adapter(
    engine: Engine,
    base_url: String,
    max_results: u8,
    timeout_ms: Option<u64>,
    transport: Arc<dyn Transport>,
    parser: &AtomPool,
) -> Result<(Box<dyn ssx_registry::Engine>, Arc<AdapterHttp>), String> {
    let http = Arc::new(AdapterHttp::default());
    http.set_transport(transport)
        .map_err(|_| "cannot attach offline adapter transport")?;
    let admission = Arc::new(AllowAllAdmission);
    let mut registry = Registry::builtins().map_err(|error| error.to_string())?;
    let name = match engine {
        Engine::Github => {
            register_community(
                &mut registry,
                http.clone(),
                admission,
                CommunityConfig {
                    github: GitHubConfig(CommunitySettings {
                        base_url,
                        timeout_ms: timeout_ms.map_or(5000.0, |value| value as f64),
                        max_results: usize::from(max_results),
                        api_key: None,
                    }),
                    ..CommunityConfig::default()
                },
            )
            .map_err(|error| error.to_string())?;
            "github"
        }
        Engine::Arxiv => {
            arxiv_runtime::register(
                &mut registry,
                http.clone(),
                admission,
                ArxivConfig {
                    base_url: Arc::from(base_url),
                    max_results: Scalar::Integer(i64::from(max_results)),
                    timeout_ms: Scalar::Integer(timeout_ms.unwrap_or(10000) as i64),
                    ..ArxivConfig::default()
                },
                parser.clone(),
            )
            .map_err(|error| error.to_string())?;
            "arxiv"
        }
        Engine::Openalex => {
            openalex_runtime::register(
                &mut registry,
                http.clone(),
                admission,
                OpenAlexConfig {
                    base_url: Arc::from(base_url),
                    max_results: Scalar::Integer(i64::from(max_results)),
                    timeout_ms: Scalar::Integer(timeout_ms.unwrap_or(5000) as i64),
                    ..OpenAlexConfig::default()
                },
                parser.clone(),
            )
            .map_err(|error| error.to_string())?;
            "openalex"
        }
        Engine::Wikipedia => {
            register_broad_api(
                &mut registry,
                http.clone(),
                admission,
                BroadApiConfig {
                    wikipedia: WikipediaConfig {
                        base_url,
                        max_results: usize::from(max_results),
                        timeout_ms: timeout_ms.unwrap_or(3000),
                        ..WikipediaConfig::default()
                    },
                    ..BroadApiConfig::default()
                },
            )
            .map_err(|error| error.to_string())?;
            "wikipedia"
        }
    };
    let adapter = registry
        .instantiate(name)
        .ok_or("replay adapter unavailable")?;
    Ok((adapter, http))
}

async fn dispatch(
    input: Dispatch,
    replay: &Arc<EngineReplay>,
    parser: &AtomPool,
    deadline: Instant,
) -> Result<Option<AdapterResponse>, String> {
    let (adapter, http) = configured_adapter(
        input.engine,
        input.base_url,
        input.max_results,
        None,
        replay.for_engine(input.engine),
        parser,
    )?;
    let request = SearchRequest {
        query: input.query,
        ..SearchRequest::default()
    };
    let result = tokio::time::timeout_at(
        deadline.into(),
        adapter.search_with_context(&request, SearchContext { deadline }),
    )
    .await
    .ok();
    http.shutdown_and_wait().await;
    Ok(result)
}

fn encode_outcome(engine: Engine, result: AdapterResponse) -> Result<Value, String> {
    let results = result
        .results
        .iter()
        .map(storage::encode_result)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    Ok(json!({
        "engine": engine,
        "status": result.status,
        "error_message": result.error_message,
        "results": results,
        "answers": result.answers,
        "corrections": result.corrections,
        "infoboxes": result.infoboxes,
        "synthetic": result.synthetic,
    }))
}

async fn run(
    bundle_path: &Path,
    pin: &str,
    plan_path: &Path,
    plan_pin: Option<&str>,
) -> Result<(Value, bool), String> {
    let plan_bytes = read_bounded(plan_path, MAX_PLAN_BYTES)?;
    if plan_pin.is_some_and(|expected| transport::digest(&plan_bytes) != expected) {
        return Err("plan-hash-mismatch".into());
    }
    let plan: Plan =
        serde_json::from_slice(&plan_bytes).map_err(|_| "invalid coverage replay plan JSON")?;
    plan.validate()?;
    let raw = read_bounded(bundle_path, MAX_BUNDLE_BYTES)?;
    let replay = Arc::new(EngineReplay::from_bytes(&raw, pin)?);
    let helper = std::env::current_exe()
        .map_err(|error| error.to_string())?
        .with_file_name(format!("ssx-atom-parser{}", std::env::consts::EXE_SUFFIX));
    let parser = AtomPool::new(helper, NonZeroUsize::MIN).map_err(|error| error.to_string())?;
    let deadline = Instant::now() + PLAN_DEADLINE;
    let mut outcomes = Vec::new();
    let execution = async {
        for input in plan.dispatches {
            let engine = input.engine;
            if let Some(result) = dispatch(input, &replay, &parser, deadline).await? {
                outcomes.push(encode_outcome(engine, result)?);
            } else {
                return Ok::<_, String>("deadline");
            }
        }
        Ok("finished")
    }
    .await;
    parser.shutdown().await.map_err(|error| error.to_string())?;
    let terminal = execution?;
    let receipt = replay.receipt();
    let complete = terminal == "finished"
        && receipt.denied_requests == 0
        && receipt.unused_scenario_ids.is_empty();
    Ok((
        json!({
            "schema": "slopsearx-coverage-replay-result/1",
            "plan_id": plan.plan_id,
            "complete": complete,
            "terminal": terminal,
            "provider_requests": 0,
            "outcomes": outcomes,
            "replay": receipt,
        }),
        complete,
    ))
}

fn publish_replay_receipt(path: &Path, receipt: &Value) -> Result<(), String> {
    let mut bytes = serde_json::to_vec(receipt).map_err(|error| error.to_string())?;
    bytes.push(b'\n');
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| error.to_string())?
        .as_nanos();
    let staging = parent.join(format!(".ssx-replay-{}-{nonce}", std::process::id()));
    fs::create_dir(&staging).map_err(|error| error.to_string())?;
    let pending = staging.join("receipt.json");
    let result = (|| {
        frozen_pools::write_once(&pending, &bytes)?;
        fs::hard_link(&pending, path)
            .map_err(|error| format!("cannot publish replay receipt: {error}"))?;
        frozen_pools::sync_directory(parent).map_err(|error| error.to_string())
    })();
    let cleanup = fs::remove_dir_all(staging).map_err(|error| error.to_string());
    result.and(cleanup)
}

async fn replay_command(args: &[OsString]) -> Result<(), String> {
    if args.len() != 10 {
        return Err(USAGE.into());
    }
    let fields: BTreeMap<_, _> = args
        .as_chunks::<2>()
        .0
        .iter()
        .map(|[flag, value]| (flag.as_os_str(), value.as_os_str()))
        .collect();
    let get = |flag: &str| fields.get(OsStr::new(flag)).copied().ok_or(USAGE);
    let plan_pin = get("--plan-sha256")?
        .to_str()
        .filter(|pin| transport::is_digest(pin))
        .ok_or("invalid plan SHA-256 pin")?;
    let input_pin = get("--input-sha256")?
        .to_str()
        .ok_or("invalid input SHA-256 pin")?;
    let output = Path::new(get("--output")?);
    if output.file_name().is_none() {
        return Err("replay output must name a receipt file".into());
    }
    match output.symlink_metadata() {
        Ok(_) => return Err("replay output already exists".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
        Err(error) => return Err(error.to_string()),
    }
    let (receipt, complete) = run(
        Path::new(get("--input")?),
        input_pin,
        Path::new(get("--plan")?),
        Some(plan_pin),
    )
    .await?;
    publish_replay_receipt(output, &receipt)?;
    finish_replay(complete)
}

fn finish_replay(complete: bool) -> Result<(), String> {
    if complete {
        Ok(())
    } else {
        Err("coverage replay incomplete".into())
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() == 1 && args[0] == OsStr::new("--help") {
        println!(
            "{USAGE}\n       {OFFLINE_STAGE_USAGE}\n       {REGISTERED_STAGE_USAGE}\n       {RETAINED_PAIRS_USAGE}\n       {ANSWER_STAGE_USAGE}\n       {ANSWER_EXECUTION_USAGE}\n       {GUARDED_DRIVER_USAGE}\n       {SAVED_ORIGIN_USAGE}\n       ssx-coverage-replay preflight-study INPUT SHA256"
        );
        #[cfg(target_os = "linux")]
        println!("       {OPERATOR_STAGE_USAGE}\n       {REGISTERED_SELECTOR_USAGE}");
        println!("       {LIVE_ACQUISITION_USAGE}");
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    if let [command, options @ ..] = args.as_slice()
        && command == OsStr::new("derive-registered-selector")
    {
        return registered_selector::cli(options).await;
    }
    #[cfg(unix)]
    if let [command, options @ ..] = args.as_slice()
        && command == OsStr::new("prepare-registered-frozen-pairs")
    {
        return retained_pairs::cli(options).await;
    }
    if let [command, options @ ..] = args.as_slice()
        && command == OsStr::new("run-registered-stage")
    {
        #[cfg(target_os = "linux")]
        if options
            .iter()
            .step_by(2)
            .any(|flag| flag == OsStr::new("--authority-directory"))
        {
            return operator_stage::cli(options).await;
        }
        return offline_stage::registered_cli(options).await;
    }
    if let [command, options @ ..] = args.as_slice()
        && command == OsStr::new("run-registered-live-acquisition")
    {
        #[cfg(target_os = "linux")]
        return operator_stage::live_acquisition_cli(options).await;
        #[cfg(not(target_os = "linux"))]
        return Err("registered live acquisition is supported on Linux".into());
    }
    if let [command, options @ ..] = args.as_slice()
        && command == OsStr::new("replay-registered-frozen-stage")
    {
        return offline_stage::cli(options).await;
    }
    if let [command, options @ ..] = args.as_slice()
        && command == OsStr::new("preflight-study")
    {
        return study_preflight::cli(options);
    }
    if let [command, options @ ..] = args.as_slice()
        && command == OsStr::new("verify-operator-inputs")
    {
        return operator_inputs::cli(options);
    }
    if let [command, flag] = args.as_slice()
        && command == OsStr::new("guarded-driver")
        && flag == OsStr::new("--status")
    {
        let mut stdout = std::io::stdout().lock();
        serde_json::to_writer(&mut stdout, &coverage_guarded_driver::status_report())
            .map_err(|_| "guarded driver status serialization failed")?;
        stdout
            .write_all(b"\n")
            .map_err(|_| "guarded driver status output failed".to_string())?;
        return Ok(());
    }
    if let [command, mode, options @ ..] = args.as_slice()
        && command == OsStr::new("guarded-driver")
        && mode == OsStr::new("inspect")
    {
        return guarded_driver::cli(options);
    }
    if let [command, options @ ..] = args.as_slice()
        && command == OsStr::new("replay")
        && !matches!(options, [pin, _] if pin.to_str().is_some_and(transport::is_digest))
    {
        return replay_command(options).await;
    }
    #[cfg(target_os = "linux")]
    if let [command, root] = args.as_slice()
        && command == OsStr::new("dispatch-registered-selector")
    {
        return selector_wire::cli(Path::new(root)).await;
    }
    #[cfg(target_os = "linux")]
    if let [command, root] = args.as_slice()
        && command == OsStr::new("dispatch-registered-answer")
    {
        return answer_wire::cli(Path::new(root)).await;
    }
    if let [command, input, pin, stage] = args.as_slice()
        && command == OsStr::new("prepare-answer-material")
    {
        return answer_pairs::material_cli(
            Path::new(input),
            pin.to_str().ok_or("invalid answer input pin")?,
            stage.to_str().ok_or("invalid answer stage UUID")?,
        );
    }
    #[cfg(target_os = "linux")]
    if let [command, options @ ..] = args.as_slice()
        && command == OsStr::new("execute-registered-answer-stage")
    {
        return answer_stage::cli(options, true).await;
    }
    #[cfg(target_os = "linux")]
    if let [command, options @ ..] = args.as_slice()
        && command == OsStr::new("inspect-answer-stage-handoff")
    {
        return answer_stage::cli(options, false).await;
    }
    if let [command, input, pin, archive] = args.as_slice()
        && command == OsStr::new("replay-registered-answer")
    {
        return answer_replay::cli(
            Path::new(input),
            pin.to_str().ok_or("invalid answer replay input pin")?,
            Path::new(archive),
        );
    }
    if let [command, input, pin] = args.as_slice()
        && command == OsStr::new("project-capture-contexts")
    {
        return capture_contexts::cli(
            Path::new(input),
            pin.to_str().ok_or("invalid capture context input pin")?,
        );
    }
    if let [command, input, pin] = args.as_slice()
        && command == OsStr::new("prepare-answer-pairs")
    {
        return answer_pairs::cli(
            Path::new(input),
            pin.to_str().ok_or("invalid answer input pin")?,
        );
    }
    if let [command, input, pin] = args.as_slice()
        && command == OsStr::new("prepare-answer-requests")
    {
        return answer_pairs::request_cli(
            Path::new(input),
            pin.to_str().ok_or("invalid answer request input pin")?,
        );
    }
    #[cfg(target_os = "linux")]
    if let [command, input, descriptor_pin, output, leases] = args.as_slice()
        && command == OsStr::new("collect-frozen-pools")
    {
        let stage = acquisition_live_stage::PreparedLiveStage::read(
            Path::new(input),
            descriptor_pin.to_str().ok_or("invalid SHA-256 pin")?,
        )?;
        let parser = acquisition_execution::open_collection_parser()?;
        let collection = stage
            .collect(Path::new(output), Path::new(leases), &parser)
            .await;
        let shutdown = parser.shutdown().await;
        collection?;
        return shutdown.map_err(|error| error.to_string());
    }
    #[cfg(target_os = "linux")]
    if let [command, root, manifest_pin, admission_pin, clock] = args.as_slice()
        && command == OsStr::new("publish-frozen-collection-receipts")
    {
        return frozen_collection_receipts::publish_cli(
            Path::new(root),
            manifest_pin.to_str().ok_or("invalid SHA-256 pin")?,
            admission_pin.to_str().ok_or("invalid SHA-256 pin")?,
            Path::new(clock),
        );
    }
    #[cfg(unix)]
    if let [command, root, manifest_pin, admission_pin] = args.as_slice()
        && command == OsStr::new("compile-frozen-collection-receipts")
    {
        return frozen_collection_receipts::cli(
            Path::new(root),
            manifest_pin.to_str().ok_or("invalid SHA-256 pin")?,
            admission_pin.to_str().ok_or("invalid SHA-256 pin")?,
        );
    }
    #[cfg(unix)]
    if let [command, root, manifest_pin, admission_pin, evidence_pin] = args.as_slice()
        && command == OsStr::new("prepare-frozen-pipeline-inputs")
    {
        return frozen_pipeline::write_output(&frozen_collection_selector::prepare_pipeline(
            Path::new(root),
            manifest_pin.to_str().ok_or("invalid SHA-256 pin")?,
            admission_pin.to_str().ok_or("invalid SHA-256 pin")?,
            evidence_pin.to_str().ok_or("invalid SHA-256 pin")?,
        )?);
    }
    if let [command, pipeline, pipeline_pin, input, input_pin] = args.as_slice()
        && matches!(
            command.to_str(),
            Some("prepare-frozen-consumer-inputs" | "prepare-frozen-answer-pair-input")
        )
    {
        return frozen_pipeline::consumer_cli(
            Path::new(pipeline),
            pipeline_pin.to_str().ok_or("invalid SHA-256 pin")?,
            Path::new(input),
            input_pin.to_str().ok_or("invalid SHA-256 pin")?,
            command == OsStr::new("prepare-frozen-answer-pair-input"),
        );
    }
    #[cfg(unix)]
    if let [command, root, manifest_pin, admission_pin, evidence_pin] = args.as_slice()
        && command == OsStr::new("prepare-collected-selector-inputs")
    {
        return frozen_collection_selector::cli(
            Path::new(root),
            manifest_pin.to_str().ok_or("invalid SHA-256 pin")?,
            admission_pin.to_str().ok_or("invalid SHA-256 pin")?,
            evidence_pin.to_str().ok_or("invalid SHA-256 pin")?,
        );
    }
    #[cfg(unix)]
    if let [
        command,
        root,
        manifest_pin,
        admission_pin,
        evidence_pin,
        operation,
        arm,
        variant,
    ] = args.as_slice()
        && command == OsStr::new("compile-collected-selector-request")
    {
        let output = frozen_collection_selector::compile_request(
            Path::new(root),
            manifest_pin.to_str().ok_or("invalid SHA-256 pin")?,
            admission_pin.to_str().ok_or("invalid SHA-256 pin")?,
            evidence_pin.to_str().ok_or("invalid SHA-256 pin")?,
            frozen_collection_selector::Request {
                operation: operation
                    .to_str()
                    .ok_or("invalid acquisition operation ID")?,
                arm: arm.to_str().ok_or("invalid selector arm")?,
                variant: variant.to_str().ok_or("invalid selector variant")?,
            },
        )?;
        return std::io::stdout()
            .lock()
            .write_all(&frozen_pools::document(&output)?)
            .map_err(|error| error.to_string());
    }
    #[cfg(unix)]
    if let [
        command,
        root,
        manifest_pin,
        admission_pin,
        evidence_pin,
        operation,
        arm,
        variant,
        archive,
        receipt_pin,
    ] = args.as_slice()
        && command == OsStr::new("replay-collected-selector-response")
    {
        let output = frozen_collection_selector::replay_response(
            Path::new(root),
            manifest_pin.to_str().ok_or("invalid SHA-256 pin")?,
            admission_pin.to_str().ok_or("invalid SHA-256 pin")?,
            evidence_pin.to_str().ok_or("invalid SHA-256 pin")?,
            frozen_collection_selector::Request {
                operation: operation
                    .to_str()
                    .ok_or("invalid acquisition operation ID")?,
                arm: arm.to_str().ok_or("invalid selector arm")?,
                variant: variant.to_str().ok_or("invalid selector variant")?,
            },
            Path::new(archive),
            receipt_pin.to_str().ok_or("invalid archive receipt pin")?,
        )
        .await?;
        return std::io::stdout()
            .lock()
            .write_all(&frozen_pools::document(&output)?)
            .map_err(|error| error.to_string());
    }
    #[cfg(unix)]
    if let [command, root, manifest_pin, attempts] = args.as_slice()
        && command == OsStr::new("compile-frozen-request-ledger")
    {
        let attempts = attempts
            .to_str()
            .and_then(|value| value.parse().ok())
            .ok_or("invalid frozen collection attempt count")?;
        return frozen_request_ledger::cli(
            Path::new(root),
            manifest_pin.to_str().ok_or("invalid SHA-256 pin")?,
            attempts,
        );
    }
    if let [command, manifest, pin, plan] = args.as_slice()
        && command == OsStr::new("prepare-acquisition")
    {
        return acquisition::cli(
            Path::new(manifest),
            pin.to_str().ok_or("invalid SHA-256 pin")?,
            Path::new(plan),
        );
    }
    if let [
        command,
        manifest,
        manifest_pin,
        protocol,
        protocol_pin,
        options @ ..,
    ] = args.as_slice()
        && command == OsStr::new("prepare-source-capture")
    {
        let permit = match options {
            [] => None,
            [flag, receipt, pin, identity] if flag == OsStr::new("--permit") => {
                Some(capture_schedule::CapturePermitFiles {
                    identity: Path::new(identity),
                    receipt: Path::new(receipt),
                    receipt_pin: pin.to_str().ok_or("invalid capture permit pin")?,
                })
            }
            _ => return Err(USAGE.into()),
        };
        return capture_schedule::cli(
            Path::new(manifest),
            manifest_pin
                .to_str()
                .ok_or("invalid capture manifest pin")?,
            Path::new(protocol),
            protocol_pin
                .to_str()
                .ok_or("invalid capture protocol pin")?,
            permit,
        );
    }
    #[cfg(target_os = "linux")]
    if args.len() == 1 && args[0] == OsStr::new("source-capture-source-sha256") {
        println!("{}", capture_live::source_sha256()?);
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    if let [
        command,
        manifest,
        manifest_pin,
        protocol,
        protocol_pin,
        identity,
        descriptor,
        descriptor_pin,
        candidate,
        lease_root,
        receipt_root,
        options @ ..,
    ] = args.as_slice()
        && command == OsStr::new("capture-sources")
    {
        let token_file = match options {
            [] => None,
            [flag, file] if flag == OsStr::new("--token-file") => Some(Path::new(file)),
            _ => return Err(USAGE.into()),
        };
        return capture_live::cli(capture_live::Inputs {
            manifest: Path::new(manifest),
            manifest_pin: manifest_pin
                .to_str()
                .ok_or("invalid capture manifest pin")?,
            protocol: Path::new(protocol),
            protocol_pin: protocol_pin
                .to_str()
                .ok_or("invalid capture protocol pin")?,
            identity: Path::new(identity),
            descriptor: Path::new(descriptor),
            descriptor_pin: descriptor_pin
                .to_str()
                .ok_or("invalid capture admission pin")?,
            candidate_base_url: candidate.to_str().ok_or("invalid capture endpoint")?,
            lease_root: Path::new(lease_root),
            receipt_root: Path::new(receipt_root),
            token_file,
        })
        .await;
    }
    #[cfg(not(target_os = "linux"))]
    if args.first().is_some_and(|command| {
        command == OsStr::new("capture-sources")
            || command == OsStr::new("source-capture-source-sha256")
    }) {
        return Err("native source capture requires the Linux coordinator clock".into());
    }

    if let [
        command,
        manifest,
        manifest_pin,
        protocol,
        protocol_pin,
        identity,
        fixture,
        fixture_pin,
        options @ ..,
    ] = args.as_slice()
        && command == OsStr::new("replay-source-capture")
    {
        let archive = match options {
            [] => None,
            [flag, path] if flag == OsStr::new("--archive") => Some(Path::new(path)),
            _ => return Err(USAGE.into()),
        };
        return capture_execution::cli(capture_execution::Inputs {
            manifest: Path::new(manifest),
            manifest_pin: manifest_pin.to_str().ok_or("invalid manifest pin")?,
            protocol: Path::new(protocol),
            protocol_pin: protocol_pin.to_str().ok_or("invalid protocol pin")?,
            identity: Path::new(identity),
            fixture: Path::new(fixture),
            fixture_pin: fixture_pin.to_str().ok_or("invalid capture fixture pin")?,
            archive,
        });
    }
    if let [
        command,
        manifest,
        manifest_pin,
        plan,
        id,
        bundle,
        bundle_pin,
    ] = args.as_slice()
        && command == OsStr::new("replay-acquisition-operation")
    {
        return acquisition_execution::cli(
            Path::new(manifest),
            manifest_pin.to_str().ok_or("invalid manifest pin")?,
            Path::new(plan),
            id.to_str().ok_or("invalid operation identity")?,
            Path::new(bundle),
            bundle_pin.to_str().ok_or("invalid bundle pin")?,
        )
        .await;
    }
    if let [
        command,
        manifest,
        manifest_pin,
        plan,
        index,
        index_pin,
        options @ ..,
    ] = args.as_slice()
        && command == OsStr::new("replay-acquisition-stage")
    {
        let (snapshots, remaining) = match options {
            [flag, directory, rest @ ..] if flag == OsStr::new("--snapshots") => {
                (Some(Path::new(directory)), rest)
            }
            _ => (None, options),
        };
        let admission = match remaining {
            [] => None,
            [flag, descriptor, pin, lease_root] if flag == OsStr::new("--admission") => {
                Some(acquisition_authority::AdmissionFiles {
                    descriptor: Path::new(descriptor),
                    descriptor_pin: pin.to_str().ok_or("invalid admission descriptor pin")?,
                    lease_root: Path::new(lease_root),
                })
            }
            _ => return Err(USAGE.into()),
        };
        return acquisition_stage::cli(
            Path::new(manifest),
            manifest_pin.to_str().ok_or("invalid manifest pin")?,
            Path::new(plan),
            Path::new(index),
            index_pin.to_str().ok_or("invalid index pin")?,
            snapshots,
            admission,
        )
        .await;
    }
    #[cfg(unix)]
    if let [command, options @ ..] = args.as_slice()
        && command == OsStr::new("import-registered-development-corpus")
    {
        return saved_import::cli(options);
    }
    #[cfg(unix)]
    if let [command, collection, capture] = args.as_slice()
        && command == OsStr::new("inspect-saved-origin")
    {
        return saved_package::inspect_registered_origin_cli(
            Path::new(collection),
            Path::new(capture),
        );
    }
    #[cfg(unix)]
    if let [command, collection, capture, pin, options @ ..] = args.as_slice()
        && command == OsStr::new("verify-saved-package")
    {
        let (plan, remaining) = match options {
            [flag, sha, rest @ ..] if flag == OsStr::new("--plan") => {
                let (sidecar, remaining) = match rest {
                    [path, tail @ ..] if path != OsStr::new("--runner-source") => {
                        (Some(Path::new(path)), tail)
                    }
                    _ => (None, rest),
                };
                (
                    Some(saved_package::PlanPin {
                        sha256: sha.to_str().ok_or("invalid saved acquisition plan pin")?,
                        sidecar,
                    }),
                    remaining,
                )
            }
            _ => (None, options),
        };
        let runner_source = match remaining {
            [] => None,
            [flag, sha, path] if flag == OsStr::new("--runner-source") => {
                Some(saved_package::RunnerSourcePin {
                    sha256: sha.to_str().ok_or("invalid saved runner source pin")?,
                    sidecar: Path::new(path),
                })
            }
            _ => return Err(USAGE.into()),
        };
        return saved_package::cli(
            Path::new(collection),
            Path::new(capture),
            pin.to_str().ok_or("invalid saved package pin")?,
            plan,
            runner_source,
        );
    }
    if let [command, snapshots, pin] = args.as_slice()
        && command == OsStr::new("prepare-selector-inputs")
    {
        return selector_inputs::cli(
            Path::new(snapshots),
            pin.to_str().ok_or("invalid snapshot index pin")?,
        );
    }
    if let [command, snapshots, pin, id, variants @ ..] = args.as_slice()
        && command == OsStr::new("compile-coverage-request")
    {
        let variant = match variants {
            [] => "base",
            [variant] => variant.to_str().ok_or("invalid coverage variant")?,
            _ => return Err(USAGE.into()),
        };
        return coverage_request::cli(
            Path::new(snapshots),
            pin.to_str().ok_or("invalid snapshot index pin")?,
            id.to_str().ok_or("invalid operation identity")?,
            variant,
        );
    }
    if let [command, snapshots, pin, id, variants @ ..] = args.as_slice()
        && command == OsStr::new("compile-w0-request")
    {
        let variant = match variants {
            [] => "base",
            [variant] => variant.to_str().ok_or("invalid W0 variant")?,
            _ => return Err(USAGE.into()),
        };
        return w0_request::cli(
            Path::new(snapshots),
            pin.to_str().ok_or("invalid snapshot index pin")?,
            id.to_str().ok_or("invalid operation identity")?,
            variant,
        );
    }
    if let [command, snapshots, pin, id, variant, archive, receipt_pin] = args.as_slice()
        && command == OsStr::new("replay-w0-response")
    {
        return w0_response::cli(
            Path::new(snapshots),
            pin.to_str().ok_or("invalid snapshot index pin")?,
            id.to_str().ok_or("invalid operation identity")?,
            variant.to_str().ok_or("invalid W0 variant")?,
            Path::new(archive),
            receipt_pin.to_str().ok_or("invalid archive receipt pin")?,
        )
        .await;
    }
    if let [command, snapshots, pin, id, variant, archive, receipt_pin] = args.as_slice()
        && command == OsStr::new("replay-coverage-response")
    {
        return coverage_response::cli(
            Path::new(snapshots),
            pin.to_str().ok_or("invalid snapshot index pin")?,
            id.to_str().ok_or("invalid operation identity")?,
            variant.to_str().ok_or("invalid coverage variant")?,
            Path::new(archive),
            receipt_pin.to_str().ok_or("invalid archive receipt pin")?,
        );
    }
    if let [
        command,
        snapshots,
        snapshot_pin,
        registration,
        registration_pin,
        archive,
        index,
        index_pin,
    ] = args.as_slice()
        && command == OsStr::new("replay-selector-stage")
    {
        return selector_stage::cli(
            Path::new(snapshots),
            snapshot_pin.to_str().ok_or("invalid snapshot index pin")?,
            Path::new(registration),
            registration_pin
                .to_str()
                .ok_or("invalid selector registration pin")?,
            Path::new(archive),
            Path::new(index),
            index_pin
                .to_str()
                .ok_or("invalid selector archive index pin")?,
        )
        .await;
    }
    if let [
        command,
        manifest,
        manifest_pin,
        stage_uuid,
        source_revision,
        archive,
        operation_ids,
        rest @ ..,
    ] = args.as_slice()
        && command == OsStr::new("replay-intent-ranking")
    {
        let result_pin = match rest {
            [] => None,
            [flag, pin] if flag == OsStr::new("--result-sha256") => {
                Some(pin.to_str().ok_or("invalid expected result SHA-256")?)
            }
            _ => return Err("invalid intent ranking replay arguments".into()),
        };
        return intent_replay::cli(
            Path::new(manifest),
            manifest_pin.to_str().ok_or("invalid manifest SHA-256")?,
            stage_uuid.to_str().ok_or("invalid expected stage UUID")?,
            source_revision
                .to_str()
                .ok_or("invalid expected source revision")?,
            Path::new(archive),
            operation_ids
                .to_str()
                .ok_or("invalid expected operation IDs")?,
            result_pin,
        );
    }
    let [bundle, pin, plan] = args.as_slice() else {
        return Err(USAGE.into());
    };
    let (receipt, complete) = run(
        Path::new(bundle),
        pin.to_str().ok_or("invalid SHA-256 pin")?,
        Path::new(plan),
        None,
    )
    .await?;
    let mut stdout = std::io::stdout().lock();
    serde_json::to_writer(&mut stdout, &receipt).map_err(|error| error.to_string())?;
    stdout.write_all(b"\n").map_err(|error| error.to_string())?;
    finish_replay(complete)
}
