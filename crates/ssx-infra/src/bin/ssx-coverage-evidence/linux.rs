#[path = "acquisition.rs"]
pub(crate) mod acquisition;
#[path = "stage_controller.rs"]
mod stage_controller;

use super::{
    custody::{self, Mode},
    operation::{self, Image, Observation},
    source::{self, Build},
};
use crate::coverage_evidence_contract::{
    receipt_value, valid_git_commit, valid_plan_id, valid_sha256, validate_qualification_binding,
    validate_runtime_receipt, validate_source_receipt,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    ffi::{OsStr, OsString},
    io::Write,
    path::{Path, PathBuf},
};

pub(super) use crate::coverage_evidence_contract::sha256_hex;
pub(super) type Result<T> = std::result::Result<T, String>;
pub(super) const OPERATION: &str = "derive-registered-selector";
pub(super) const OBSERVATION_SCHEMA: &str = "slopsearx-o08-selector-observation/1";
const RESERVATION_SCHEMA: &str = "slopsearx-o08-selector-reservation/1";
const BUNDLE_SCHEMA: &str = "slopsearx-o08-selector-receipt-bundle/1";
const METADATA_LIMIT: usize = 64 * 1024;
const RECEIPT_LIMIT: usize = 4 * 1024 * 1024;
const USAGE: &str = "Usage: ssx-coverage-evidence audit-method-locks --checkout PATH\n       ssx-coverage-evidence evaluate-stage --manifest PATH --manifest-sha256 SHA --issuer-key PATH --issuer-key-sha256 SHA [--grader-keys PATH --grader-keys-sha256 SHA]\n       ssx-coverage-evidence finalize-evaluation --manifest PATH --manifest-sha256 SHA --issuer-key PATH --issuer-key-sha256 SHA\n       ssx-coverage-evidence read-historical-finalization --manifest PATH --manifest-sha256 SHA\n       ssx-coverage-evidence preview-provider-schema --packet PATH --packet-sha256 SHA\n       ssx-coverage-evidence verify-host-transcript --manifest PATH --manifest-sha256 SHA\n       ssx-coverage-evidence prepare-answer-packets --manifest PATH --manifest-sha256 SHA --bundle NEW_DIR\n       ssx-coverage-evidence prepare-reference-packets --manifest PATH --manifest-sha256 SHA --bundle NEW_DIR\n       ssx-coverage-evidence prepare-grader-handoff --manifest PATH --manifest-sha256 SHA --bundle NEW_DIR\n       ssx-coverage-evidence seal-grader-handoff --manifest PATH --manifest-sha256 SHA\n       ssx-coverage-evidence verify-grader-handoff --manifest PATH --manifest-sha256 SHA\n       ssx-coverage-evidence run-synthetic-grader --manifest PATH --manifest-sha256 SHA --bundle NEW_DIR\n       ssx-coverage-evidence issue --reservation PATH --reservation-sha256 SHA --bundle NEW_DIR\n       ssx-coverage-evidence verify --reservation PATH --reservation-sha256 SHA --bundle DIR --observation-sha256 SHA\n       ssx-coverage-evidence run-acquisition --reservation PATH --reservation-sha256 SHA --issuer-key PATH --issuer-key-sha256 SHA --bundle NEW_DIR\n       ssx-coverage-evidence verify-acquisition --reservation PATH --reservation-sha256 SHA --issuer-key PATH --issuer-key-sha256 SHA --bundle DIR --observation-sha256 SHA --settlement PATH --settlement-sha256 SHA\n       ssx-coverage-evidence run-frozen-stage --reservation PATH --reservation-sha256 SHA --issuer-key PATH --issuer-key-sha256 SHA --bundle NEW_DIR\n       ssx-coverage-evidence run-frozen-grader --reservation PATH --reservation-sha256 SHA --issuer-key PATH --issuer-key-sha256 SHA --grant PATH --grant-sha256 SHA --bundle NEW_DIR\n       ssx-coverage-evidence verify-frozen-grader --reservation PATH --reservation-sha256 SHA --issuer-key PATH --issuer-key-sha256 SHA --grant PATH --grant-sha256 SHA --bundle DIR --results-sha256 SHA\n       ssx-coverage-evidence resume-frozen-grader --reservation PATH --reservation-sha256 SHA --issuer-key PATH --issuer-key-sha256 SHA --grant PATH --grant-sha256 SHA --bundle DIR\n       ssx-coverage-evidence recover-frozen-grader --reservation PATH --reservation-sha256 SHA --issuer-key PATH --issuer-key-sha256 SHA --grant PATH --grant-sha256 SHA --bundle DIR --completed-sha256 SHA --terminal-sha256 SHA\n       ssx-coverage-evidence verify-frozen-stage --reservation PATH --reservation-sha256 SHA --issuer-key PATH --issuer-key-sha256 SHA --bundle DIR --observation-sha256 SHA --observer-key PATH --observer-key-sha256 SHA --settlement PATH --settlement-sha256 SHA";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Pin {
    pub(super) path: PathBuf,
    pub(super) sha256: String,
}

impl Pin {
    pub(crate) fn read(&self, limit: usize) -> Result<Vec<u8>> {
        custody::pinned(&self.path, &self.sha256, Mode::Private, limit)
    }
}

#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
enum Comparison {
    Pinned { output_sha256: String },
    Unavailable,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Plan {
    schema: String,
    plan_id: String,
    run_id: String,
    operation: String,
    issuer: String,
    reservation_id: String,
    pub(super) source_revision: String,
    pub(super) checkout: PathBuf,
    executable: PathBuf,
    pub(super) config: Pin,
    pub(super) retained_input: Pin,
    locked_build: Pin,
    max_requests: u64,
    max_cost_microusd: u64,
    deadline_unix_ms: u64,
    comparison: Comparison,
}

impl Plan {
    fn validate(&self) -> Result<()> {
        let label = |value: &str| {
            !value.is_empty()
                && value.len() <= 128
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_./:".contains(&byte))
        };
        if self.schema != RESERVATION_SCHEMA
            || self.operation != OPERATION
            || !valid_plan_id(&self.plan_id)
            || self.plan_id.len() > 128
            || ![&self.run_id, &self.issuer, &self.reservation_id]
                .iter()
                .all(|s| label(s))
            || self.executable.file_name() != Some(OsStr::new("ssx-coverage-replay"))
            || !valid_git_commit(&self.source_revision)
            || self.source_revision.len() != 40
            || [&self.config, &self.retained_input, &self.locked_build]
                .iter()
                .any(|pin| !valid_sha256(&pin.sha256))
            || self.max_requests != 0
            || self.max_cost_microusd != 0
            || self.deadline_unix_ms == 0
            || matches!(&self.comparison, Comparison::Pinned{ output_sha256 } if !valid_sha256(output_sha256))
        {
            return Err("invalid pinned selector reservation".into());
        }
        Ok(())
    }
}

pub(crate) fn read_json<T: DeserializeOwned>(raw: &[u8]) -> Result<T> {
    serde_json::from_value(receipt_value(raw)?).map_err(|error| error.to_string())
}

fn json_line(value: &impl Serialize) -> Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(value).map_err(|error| error.to_string())?;
    bytes.push(b'\n');
    Ok(bytes)
}

struct Context {
    reservation_sha256: String,
    plan: Plan,
    build: Build,
    image: Image,
    source: Value,
    toolchain: Value,
    effective_keys: Vec<String>,
}

impl Context {
    async fn read(reservation: &Path, expected: &str) -> Result<Self> {
        if !valid_sha256(expected) {
            return Err("invalid independent reservation digest".into());
        }
        let plan: Plan = read_json(&custody::pinned(
            reservation,
            expected,
            Mode::Private,
            METADATA_LIMIT,
        )?)?;
        plan.validate()?;
        let build: Build = read_json(&plan.locked_build.read(METADATA_LIMIT)?)?;
        let toolchain = build
            .toolchain(&plan.checkout, &plan.source_revision)
            .map_err(|error| format!("locked source toolchain check failed: {error}"))?;
        let mut image = Image::open(&plan.executable, &build)?;
        image.verify_pinned()?;
        let source = source::measure(&plan.checkout, &plan.source_revision)
            .await
            .map_err(|error| format!("native source custody failed: {error}"))?;
        let config = plan.config.read(ssx_json::MAX_JSON_BYTES)?;
        let config: ssx_json::Value =
            ssx_json::from_slice(&config).map_err(|_| "invalid pinned operator configuration")?;
        let mut effective_keys: Vec<_> = config
            .as_object()
            .ok_or("operator configuration is not an object")?
            .keys()
            .cloned()
            .collect();
        effective_keys.sort();
        plan.retained_input.read(16_384)?;
        Ok(Self {
            reservation_sha256: expected.to_owned(),
            plan,
            build,
            image,
            source,
            toolchain,
            effective_keys,
        })
    }

    fn receipts(
        &self,
        observed: &Observation,
        observation_raw: &[u8],
        output: &[u8],
    ) -> Result<Vec<(&'static str, Vec<u8>)>> {
        if observed.schema != OBSERVATION_SCHEMA
            || observed.reservation_sha256 != self.reservation_sha256
            || observed.executable_sha256 != self.build.binary_sha256
            || observed.image_custody != operation::IMAGE_CUSTODY
            || observed.output_sha256 != sha256_hex(output)
            || observed.exit_code != 0
            || observed.started_unix_ms == 0
            || observed.started_unix_ms >= self.plan.deadline_unix_ms
            || observed.finished_unix_ms > self.plan.deadline_unix_ms
            || observed.monotonic_elapsed_ms > operation::MAX_PROCESS_MS
        {
            return Err("observation does not bind a completed in-budget O07 execution".into());
        }
        operation::check_projection(&self.plan, output)?;
        let (outcome, comparison, reasons) = match &self.plan.comparison {
            Comparison::Pinned { output_sha256 } if *output_sha256 == observed.output_sha256 => {
                ("accepted", "passed", vec![])
            }
            Comparison::Pinned { .. } => {
                ("rejected", "failed", vec!["independent-output-mismatch"])
            }
            Comparison::Unavailable => (
                "inconclusive",
                "not_run",
                vec!["independent-output-unavailable"],
            ),
        };
        let artifact = json!({
            "sha256":self.build.binary_sha256,
            "size_bytes":self.build.binary_bytes,
            "path":self.plan.executable.to_str().ok_or("native image path must be UTF-8")?,
        });
        let mut source = self.source.clone();
        source["schema_version"] = json!("1.0.0");
        source["receipt_kind"] = json!("native_source");
        source["plan_id"] = json!(self.plan.plan_id);
        source["binary"] = artifact.clone();
        source["toolchain"] = self.toolchain.clone();
        source["configuration_sha256"] = json!(self.plan.config.sha256);
        validate_source_receipt(source.clone())?;
        let source = json_line(&source)?;
        let runtime = json!({
            "schema_version":"1.0.0",
            "receipt_kind":"native_runtime",
            "run_id":self.plan.run_id,
            "plan_id":self.plan.plan_id,
            "binary":artifact,
            "source":self.source,
            "toolchain":self.toolchain,
            "configuration":{
                "sha256":self.plan.config.sha256,"redacted":true,
                "effective_keys":self.effective_keys,
            },
            "authority":{
                "issuer":self.plan.issuer,"reservation_id":self.plan.reservation_id,
                "authorization_sha256":self.reservation_sha256,
                "scope":[OPERATION],"status":"authorized",
            },
            "clock":{
                "source":"system","started_unix_ms":observed.started_unix_ms,
                "finished_unix_ms":observed.finished_unix_ms,
                "monotonic_elapsed_ms":observed.monotonic_elapsed_ms,
                "deadline_unix_ms":self.plan.deadline_unix_ms,
            },
            "reservation":{
                "max_requests":0,"max_cost_microusd":0,"deadline_unix_ms":self.plan.deadline_unix_ms,
            },
            "accounting":{
                "requests_reserved":0,"requests_dispatched":0,"requests_settled":0,
                "requests_unresolved":0,"requests_released":0,"cost_microusd_reserved":0,
                "actual_cost":{"status":"known","microusd":0},
            },
            "outcome":outcome,
        });
        validate_runtime_receipt(runtime.clone())?;
        let runtime = json_line(&runtime)?;
        let qualification = json!({
            "schema_version":"1.0.0",
            "plan_id":self.plan.plan_id,
            "runtime_receipt_sha256":sha256_hex(&runtime),
            "source_sha256":self.source["tree_sha256"],
            "checks":[
                {"check_id":"pinned-reservation-and-locked-build","status":"passed","evidence_sha256":self.reservation_sha256},
                {"check_id":"completed-read-only-selector-operation","status":"passed","evidence_sha256":sha256_hex(observation_raw)},
                {"check_id":"independent-expected-output","status":comparison,"evidence_sha256":observed.output_sha256},
            ],
            "outcome":outcome,
            "reason_codes":reasons,
            "decision_timestamp_unix_ms":observed.finished_unix_ms,
        });
        validate_qualification_binding(qualification.clone(), &runtime)?;
        let qualification = json_line(&qualification)?;
        let manifest = json_line(&json!({
            "schema":BUNDLE_SCHEMA,
            "operation":OPERATION,
            "reservation_sha256":self.reservation_sha256,
            "locked_build_sha256":self.plan.locked_build.sha256,
            "observation_sha256":sha256_hex(observation_raw),
            "output_sha256":observed.output_sha256,
            "source_sha256":sha256_hex(&source),
            "runtime_sha256":sha256_hex(&runtime),
            "qualification_sha256":sha256_hex(&qualification),
            "outcome":outcome,
            "image_custody":observed.image_custody,
            "authority_basis":"externally-pinned-reservation-bytes",
            "issuer_authenticated":false,
        }))?;
        Ok(vec![
            ("source.json", source),
            ("runtime.json", runtime),
            ("qualification.json", qualification),
            ("bundle.json", manifest),
        ])
    }
}

async fn issue(context: &Context, root: &Path) -> Result<Vec<u8>> {
    custody::fresh_output(root)?;
    let (output, mut observed) = match context
        .image
        .run(&context.plan, Some(context.plan.deadline_unix_ms))
        .await
    {
        Ok(run) => run,
        Err(error) => {
            custody::write_new(
                root,
                "unsealed-failure.json",
                &json_line(&json!({"phase":"native-execution","error":error}))?,
            )?;
            return Err(error);
        }
    };
    observed
        .reservation_sha256
        .clone_from(&context.reservation_sha256);
    let observation = json_line(&observed)?;
    custody::write_new(root, "observation.json", &observation)?;
    // Keep the original bounded observation even if it cannot support a receipt.
    let receipts = context.receipts(&observed, &observation, &output)?;
    custody::write_new(root, "selector-output.json", &output)?;
    for (name, bytes) in &receipts {
        custody::write_new(root, name, bytes)?;
    }
    Ok(receipts
        .into_iter()
        .last()
        .ok_or("missing bundle manifest")?
        .1)
}

async fn verify(context: &Context, root: &Path, observation_pin: &str) -> Result<Vec<u8>> {
    if !valid_sha256(observation_pin) {
        return Err("invalid independent observation digest".into());
    }
    custody::private_directory(root)?;
    let raw = custody::pinned(
        &root.join("observation.json"),
        observation_pin,
        Mode::Private,
        METADATA_LIMIT,
    )?;
    let observed: Observation = read_json(&raw)?;
    let output = custody::read(
        &root.join("selector-output.json"),
        Mode::Private,
        operation::CAPTURE_LIMIT,
    )?;
    let receipts = context.receipts(&observed, &raw, &output)?;
    for (name, bytes) in &receipts {
        if custody::read(&root.join(name), Mode::Private, RECEIPT_LIMIT)? != *bytes {
            return Err(format!(
                "retained {name} differs from independently reconstructed receipt"
            ));
        }
    }
    let (replayed, verification) = context.image.run(&context.plan, None).await?;
    if verification.exit_code != 0 || replayed != output {
        return Err("retained output differs from independently executed O07 selector".into());
    }
    let manifest: Value = read_json(&receipts.last().ok_or("missing bundle manifest")?.1)?;
    json_line(&json!({
        "schema":"slopsearx-o08-selector-independent-verification/1",
        "outcome":manifest["outcome"],
        "reservation_sha256":context.reservation_sha256,
        "observation_sha256":observation_pin,
        "verified_executable_sha256":verification.executable_sha256,
        "verified_output_sha256":observed.output_sha256,
        "verified_bundle_sha256":sha256_hex(&receipts.last().ok_or("missing bundle manifest")?.1),
        "operation":OPERATION,
        "image_custody":verification.image_custody,
        "independent_replay_matches":true,
        "authority_basis":"externally-pinned-reservation-bytes",
        "issuer_authenticated":false,
    }))
}

pub(crate) fn verify_synthetic_namespace(expected: &str) -> Result<()> {
    acquisition::loopback_namespace(expected)
}

pub(super) fn main() -> Result<()> {
    let args = std::env::args_os().skip(1).collect::<Vec<OsString>>();
    if args == ["--help"] {
        println!("{USAGE}");
        return Ok(());
    }
    if let [command, mode, response, pin] = args.as_slice()
        && command == "__synthetic-grader-peer"
    {
        return super::evaluation::synthetic_grader_peer(
            mode.to_str().ok_or(USAGE)?,
            Pin {
                path: PathBuf::from(response),
                sha256: pin.to_str().ok_or(USAGE)?.to_owned(),
            },
        );
    }
    let (verb, args) = args.split_first().ok_or(USAGE)?;
    let (options, rest) = args.as_chunks::<2>();
    if !rest.is_empty() {
        return Err(USAGE.into());
    }
    let mut flags = std::collections::BTreeMap::new();
    for [flag, value] in options {
        if flags.insert(flag.as_os_str(), value.as_os_str()).is_some() {
            return Err(USAGE.into());
        }
    }
    if let Some(
        command @ ("audit-method-locks"
        | "evaluate-stage"
        | "finalize-evaluation"
        | "read-historical-finalization"
        | "preview-provider-schema"
        | "verify-host-transcript"
        | "prepare-answer-packets"
        | "prepare-reference-packets"
        | "prepare-grader-handoff"
        | "seal-grader-handoff"
        | "verify-grader-handoff"
        | "run-synthetic-grader"),
    ) = verb.to_str()
    {
        let result = super::evaluation::dispatch(command, &flags)?;
        return std::io::stdout()
            .lock()
            .write_all(&json_line(&result)?)
            .map_err(|error| error.to_string());
    }
    let get = |flag| flags.get(OsStr::new(flag)).copied().ok_or(USAGE);
    let reservation = get("--reservation")?;
    let reservation_pin = get("--reservation-sha256")?.to_str().ok_or(USAGE)?;
    if let Some(
        verb @ ("run-acquisition"
        | "verify-acquisition"
        | "run-frozen-stage"
        | "verify-frozen-stage"
        | "run-frozen-grader"
        | "verify-frozen-grader"
        | "recover-frozen-grader"
        | "resume-frozen-grader"),
    ) = verb.to_str()
    {
        let reactor = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| error.to_string())?;
        let output = if matches!(
            verb,
            "run-frozen-stage"
                | "verify-frozen-stage"
                | "run-frozen-grader"
                | "verify-frozen-grader"
                | "recover-frozen-grader"
                | "resume-frozen-grader"
        ) {
            reactor.block_on(stage_controller::dispatch(verb, &flags))
        } else {
            reactor.block_on(acquisition::dispatch(verb, &flags))
        };
        reactor.shutdown_timeout(operation::REAP_TIMEOUT);
        return std::io::stdout()
            .lock()
            .write_all(&output?)
            .map_err(|error| error.to_string());
    }
    let bundle = Path::new(get("--bundle")?);
    let verify_pin = match (verb.to_str(), flags.len()) {
        (Some("issue"), 3) => None,
        (Some("verify"), 4) => Some(get("--observation-sha256")?.to_str().ok_or(USAGE)?),
        _ => return Err(USAGE.into()),
    };
    let reactor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    let output = reactor.block_on(async {
        let context = Context::read(Path::new(reservation), reservation_pin).await?;
        if bundle.starts_with(&context.plan.checkout) {
            return Err("evidence bundle must be outside the source checkout".into());
        }

        match verify_pin {
            None => issue(&context, bundle).await,
            Some(pin) => verify(&context, bundle, pin).await,
        }
    });
    reactor.shutdown_timeout(operation::REAP_TIMEOUT);
    let output = output?;
    std::io::stdout()
        .lock()
        .write_all(&output)
        .map_err(|error| error.to_string())
}
