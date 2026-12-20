//! Run the independently admitted, nonfrozen acquisition and projection phase.

use super::{
    acquisition,
    acquisition_execution::{Operation, open_collection_parser},
    acquisition_guard::{LiveCapture, RESPONSE_LIMIT, StageTimeBudget},
    acquisition_live_stage::{DispatchPolicy, OperationBatch, open_output, run_ordered},
    acquisition_wire::AcquisitionWire,
    coverage_collection::consume_stage_lease_recording_open,
    frozen_collection_selector::{RegisteredSelectorMaterial, capture_bindings, project},
    frozen_pipeline::{Pipeline, canonical_line},
    frozen_request_ledger::{dispatch_evidence, index_in_directory, write_capture_file},
    intent_replay::canonical,
    operator_authority::{
        Authority, GrantedArtifacts, Scope, create_private_directory, publish_document,
    },
    operator_frozen_data,
    operator_inputs::VerifiedOperatorInputs,
    transport::digest,
};
use nix::dir::Dir;
use serde_json::{Value, json};
use std::{
    io::{self, Write},
    path::Path,
    sync::Arc,
};
use tokio::time::Instant;

const MODE: &str = "live-acquisition/1";
const LEASE_SCOPE: &str = "acquisition";
const PERMIT_LIMIT: usize = 16_384;
const PROFILE_2: &str = "coverage-acquisition-profile/2";

fn validate_profile(protocol: &Value, schedule: &Value) -> Result<(), String> {
    if protocol
        .get("pool_input_mode")
        .is_some_and(|mode| mode != MODE)
        || protocol
            .get("pool_input_mode_by_stage")
            .is_some_and(|modes| !modes.is_null())
    {
        return Err(
            "registered live acquisition requires the nonfrozen live-acquisition/1 mode".into(),
        );
    }
    let actual = protocol["acquisition"]
        .as_object()
        .ok_or("registered live acquisition policy is missing")?;
    if actual.get("execution_profile").is_none_or(Value::is_null) {
        if schedule["execution_profile"] == "coverage-acquisition-profile/1"
            && actual.get("timeout_seconds").and_then(Value::as_f64) == Some(10.0)
        {
            return Ok(());
        }
        return Err("registered profile 1 requires the fixed ten-second timeout".into());
    }
    let mut expected = operator_frozen_data::data()
        .frozen_v4_acquisition_profile
        .as_object()
        .expect("native registered acquisition policy is an object")
        .clone();
    expected.remove("rate_limit_policy");
    expected.remove("finalization_reserve_seconds");
    expected.insert(
        "pool_failure".into(),
        json!("retain empty, failed, wrong-band and overflow outcomes; stage inconclusive, no replacement/concatenation/trimming"),
    );
    if schedule["execution_profile"] != PROFILE_2
        || actual.len() != expected.len()
        || expected.iter().any(|(key, value)| {
            let actual_value = actual.get(key);
            if matches!(
                key.as_str(),
                "timeout_seconds" | "logical_query_timeout_seconds" | "pacing_seconds"
            ) {
                actual_value.and_then(Value::as_f64) != value.as_f64()
            } else {
                actual_value != Some(value)
            }
        })
    {
        return Err(
            "registered nonfrozen profile 2 policy differs from its closed contract".into(),
        );
    }
    Ok(())
}

fn permit_bindings(manifest: &Value, schedule: &Value) -> Value {
    let mut bindings = json!({
        "stage_uuid":manifest["stage_uuid"],
        "source_revision":manifest["source_revision"],
        "source_closure_sha256":manifest["source_closure_sha256"],
        "protocol_sha256":manifest["protocol_sha256"],
        "cohorts_sha256":manifest["cohorts_sha256"],
        "input_manifest_sha256":manifest["input_manifest_sha256"],
        "acquisition_plan_sha256":schedule["acquisition_plan_sha256"],
        "stage_manifest_sha256":schedule["manifest_sha256"],
    });
    if schedule["execution_profile"] == PROFILE_2 {
        bindings["execution_profile"] = json!(PROFILE_2);
    }
    bindings
}

fn verify_permit(raw: &[u8], pin: &str, bindings: &Value) -> Result<(), String> {
    let expected = canonical(&json!({
        "schema":"coverage-operator-authority-receipt/1",
        "decision":"allow",
        "scope":"source-acquisition",
        "bindings":bindings,
    }))?;
    if raw != expected || digest(raw) != pin {
        return Err(
            "independent source-acquisition permit does not bind the exact registered stage".into(),
        );
    }
    Ok(())
}

struct PipelineMaterials {
    pipeline: Value,
    selector: RegisteredSelectorMaterial,
}

fn pipeline_material(
    manifest: &Value,
    schedule: &Value,
    operations: &[Value],
    verified: &VerifiedOperatorInputs,
) -> Result<PipelineMaterials, String> {
    let scheduled = schedule["operations"]
        .as_array()
        .ok_or("missing registered operation schedule")?;
    let research = manifest["research_cases"]
        .as_array()
        .ok_or("missing registered research cases")?;
    let navigation = manifest["navigation_targets"]
        .as_array()
        .ok_or("missing registered navigation targets")?;
    if operations.len() != scheduled.len() || operations.len() != research.len() + navigation.len()
    {
        return Err(
            "native live acquisition operation inventory differs from the registered order".into(),
        );
    }
    let mut pipeline = Pipeline::default();
    let mut selector = RegisteredSelectorMaterial::default();
    for ((operation, planned), task_plan) in operations
        .iter()
        .zip(scheduled)
        .zip(research.iter().chain(navigation))
    {
        if operation["status"] != "complete"
            || !operation["failure_reasons"]
                .as_array()
                .is_some_and(Vec::is_empty)
            || [
                "operation_id",
                "kind",
                "query",
                "engines",
                "band",
                "target_url",
            ]
            .into_iter()
            .any(|key| operation[key] != planned[key])
        {
            return Err(
                "nonfrozen pipeline requires every registered operation to complete in order"
                    .into(),
            );
        }
        let snapshot_pin = json!(digest(&canonical_line(operation)?));
        let response = &operation["canonical_response"];
        let count = response["results"]
            .as_array()
            .ok_or("missing completed native live pool")?
            .len();
        let mut operation = operation.clone();
        operation["scope"] = response["scope"].clone();
        let pool = json!({
            "task_plan":task_plan,
            "native_order":(0..count).map(|index| format!("c{index}")).collect::<Vec<_>>(),
            "operation":operation,
        });
        let mut projection = project(&pool, &json!({"card_count":count}), planned)?;
        selector.push(&pool, planned, &projection, &snapshot_pin)?;
        if planned["kind"] == "research" {
            projection["capture_bindings"] = json!(capture_bindings(&pool)?);
            pipeline.add(task_plan, &pool, &projection)?;
        }
    }
    let endpoint = verified.config["candidate_base_url"]
        .as_str()
        .ok_or("missing registered candidate endpoint")?;
    let pipeline = pipeline.finish_saved(
        manifest,
        &json!({
            "candidate_identity_sha256":verified.artifact_sha256["candidate_identity"],
            "candidate_endpoint_sha256":digest(endpoint.trim_end_matches('/').as_bytes()),
        }),
    )?;
    Ok(PipelineMaterials { pipeline, selector })
}

const ADMISSION: &str = "admission.json";
const TERMINAL: &str = "acquisition-execution.json";

struct TransportEvidence {
    request_ledger_sha256: String,
    requests: usize,
    attempts: usize,
    transfer_bytes: u64,
}

struct TerminalOutcome {
    bytes: Vec<u8>,
    outcome: Result<PipelineMaterials, String>,
}

struct Retained<'a> {
    directory: &'a Dir,
    output: &'a Path,
    permit_sha256: &'a str,
    lease_opened: bool,
    lease_sha256: Option<String>,
    admission_sha256: Option<String>,
    admission_in_output: bool,
    failure_phase: &'static str,
    batch: OperationBatch,
    capture: Option<Arc<LiveCapture>>,
    transport: Option<TransportEvidence>,
    entries: Vec<Value>,
}

impl<'a> Retained<'a> {
    fn new(directory: &'a Dir, output: &'a Path, permit_sha256: &'a str) -> Self {
        Self {
            directory,
            output,
            permit_sha256,
            lease_opened: false,
            lease_sha256: None,
            admission_sha256: None,
            admission_in_output: false,
            failure_phase: "lease",
            batch: OperationBatch::default(),
            capture: None,
            transport: None,
            entries: Vec::new(),
        }
    }

    fn admit_and_check_dispatch(
        &mut self,
        admission: &[u8],
        dispatch: &StageTimeBudget,
    ) -> Result<(), String> {
        self.failure_phase = "admission";
        if let Err(archive_error) = write_capture_file(self.directory, ADMISSION, admission) {
            publish_document(self.output, ADMISSION, admission).map_err(|output_error| {
                format!("{archive_error}; could not retain admission in output: {output_error}")
            })?;
            self.admission_sha256 = Some(digest(admission));
            self.admission_in_output = true;
            return Err(archive_error);
        }
        self.admission_sha256 = Some(digest(admission));
        self.failure_phase = "dispatch-window";
        dispatch()?;
        Ok(())
    }

    fn seal(&self, terminal: &[u8]) -> Result<(), String> {
        // Attempt each already claimed evidence location even if the other has failed.
        // Both publishers keep an existing file intact.
        let archive = write_capture_file(self.directory, TERMINAL, terminal);
        let output = publish_document(self.output, TERMINAL, terminal);
        match (archive, output) {
            (Err(archive), Err(output)) => Err(format!("{archive}; terminal output: {output}")),
            (Err(error), _) | (_, Err(error)) => Err(error),
            (Ok(()), Ok(())) => Ok(()),
        }
    }

    fn failure(&self, mut terminal: Value, scheduled: &[Value]) -> Result<Vec<u8>, String> {
        let invoked = self
            .batch
            .invocations
            .iter()
            .any(|row| row["start_offset_us"].is_number());
        let (attempts, requests) = match &self.transport {
            Some(transport) => (Some(transport.attempts), Some(transport.requests)),
            None if !invoked => (Some(0), Some(0)),
            None => (None, None),
        };
        let observed = self
            .capture
            .as_ref()
            .map(|capture| capture.inventory_counts());
        let operations: Vec<_> = scheduled
            .iter()
            .enumerate()
            .map(|(index, operation)| {
                if let Some(entry) = self.entries.get(index) {
                    return entry.clone();
                }
                let invocation = self.batch.invocations.get(index).cloned().unwrap_or_else(|| json!({
                    "operation_id":operation["operation_id"],"sequence":index + 1,
                    "start_offset_us":null,"end_offset_us":null,
                }));
                let status = if invocation["start_offset_us"].is_number() {
                    "invoked-without-sealed-operation"
                } else {
                    "not-invoked"
                };
                json!({
                    "operation_id":operation["operation_id"],"kind":operation["kind"],"status":status,
                    "invocation":invocation,"file":null,"sha256":null,"bytes":null,
                })
            })
            .collect();
        let failure = json!({
            "status":"inconclusive",
            "failure_phase":self.failure_phase,
            "lease_status":if self.lease_sha256.is_some() {"consumed"} else {"opened-persistence-unconfirmed"},
            "lease_sha256":self.lease_sha256,
            "admission_sha256":self.admission_sha256,
            "admission_location":self.admission_sha256.as_ref().map(|_| if self.admission_in_output {"output"} else {"collection"}),
            "request_ledger_sha256":self.transport.as_ref().map(|evidence| &evidence.request_ledger_sha256),
            "transport_attempts":attempts,"physical_search_requests":requests,
            "observed_transport_attempts":observed.map(|(attempts,_)| attempts),
            "observed_dispatched_requests":observed.map(|(_,requests)| requests),
            "transfer_bytes":match &self.transport {
                Some(evidence) => Some(evidence.transfer_bytes),
                None if !invoked => Some(0),
                None => None,
            },
            "operations":operations,
            "pipeline_inputs_sha256":null,"capture_manifest_sha256":null,"task_input_manifest_sha256":null,
        });
        terminal
            .as_object_mut()
            .expect("terminal bindings object")
            .extend(
                failure
                    .as_object()
                    .expect("failure evidence object")
                    .clone(),
            );
        canonical_line(&terminal)
    }
}

async fn acquire(
    verified: &VerifiedOperatorInputs,
    authority: &Authority,
    manifest: &Value,
    schedule: &Value,
    approved: &GrantedArtifacts,
    retained: &mut Retained<'_>,
) -> Result<(), String> {
    use super::saved_package::DIRECTORY_FLAGS;
    use nix::sys::stat::Mode;

    let operations: Vec<Operation> = serde_json::from_value(schedule["operations"].clone())
        .map_err(|_| "invalid registered live operation schedule")?;
    verify_permit(
        &approved.read("permit.json", PERMIT_LIMIT)?,
        retained.permit_sha256,
        &permit_bindings(manifest, schedule),
    )?;
    let (dispatch, finalization) = authority.acquisition_windows();
    let wire = AcquisitionWire::registered(RESPONSE_LIMIT).map_err(|error| error.to_string())?;
    let parser = open_collection_parser()?;
    let result: Result<(), String> = async {
        let stage_uuid = manifest["stage_uuid"]
            .as_str()
            .ok_or("missing registered stage UUID")?;
        let mut admission = json!({
            "schema":"coverage-native-registered-source-acquisition-admission/1",
            "stage_uuid":stage_uuid,
            "source_revision":manifest["source_revision"],
            "pool_input_mode":MODE,
            "execution_profile":schedule["execution_profile"],
            "stage_manifest_sha256":schedule["manifest_sha256"],
            "acquisition_plan_sha256":schedule["acquisition_plan_sha256"],
            "config_sha256":verified.config_sha256,
            "stage_clock_sha256":authority.clock_sha256(),
            "executable_sha256":authority.executable_sha256(),
            "authority_response_sha256":approved.response_sha256,
            "permit_sha256":retained.permit_sha256,
        });
        let opened = &mut retained.lease_opened;
        let mut admission_bytes = Vec::new();
        let lease_pin = consume_stage_lease_recording_open(
            &verified.checkout.directories["lease_root"],
            LEASE_SCOPE,
            stage_uuid,
            retained.permit_sha256,
            |lease_pin| {
                admission["lease_sha256"] = json!(lease_pin);
                admission_bytes = canonical_line(&admission)
                    .map_err(|_| "cannot encode native acquisition admission")?;
                dispatch().map(|_| ())
            },
            || *opened = true,
        )?;
        retained.lease_sha256 = Some(lease_pin);
        retained.admit_and_check_dispatch(&admission_bytes, &dispatch)?;
        retained.failure_phase = "archive-initialization";
        for (name, raw) in [
            (
                "acquisition-manifest.json",
                verified.acquisition_manifest.as_slice(),
            ),
            (
                "acquisition-plan.json",
                verified.acquisition_plan.as_slice(),
            ),
        ] {
            finalization()?;
            write_capture_file(retained.directory, name, raw)?;
        }
        retained.failure_phase = "dispatch";
        let capture = Arc::new(LiveCapture::from_directory(
            retained.directory,
            wire,
            Instant::now(),
            dispatch.clone(),
        )?);
        retained.capture = Some(capture.clone());
        run_ordered(
            schedule,
            &operations,
            &capture,
            &parser,
            (&dispatch, &finalization),
            DispatchPolicy::Nonfrozen,
            &mut retained.batch,
        )
        .await?;
        retained.failure_phase = "request-ledger";
        let (attempts, requests) = capture.inventory_counts();
        let mut scan = Dir::openat(retained.directory, ".", DIRECTORY_FLAGS, Mode::empty())
            .map_err(|error| error.to_string())?;
        let ledger =
            index_in_directory(&mut scan, &digest(&verified.acquisition_manifest), attempts)?;
        let evidence = dispatch_evidence(retained.directory, &ledger)?;
        if evidence.offsets.len() != requests {
            return Err(
                "live acquisition physical request count differs from the archived receipts".into(),
            );
        }
        finalization()?;
        write_capture_file(retained.directory, "request-ledger-index.json", &ledger)?;
        retained.transport = Some(TransportEvidence {
            request_ledger_sha256: digest(&ledger),
            requests,
            attempts,
            transfer_bytes: evidence.transfer_bytes,
        });
        Ok(())
    }
    .await;
    let retired = parser.shutdown().await;
    result?;
    retained.failure_phase = "parser-retirement";
    retired.map_err(|error| error.to_string())
}

pub(super) async fn run(
    verified: &VerifiedOperatorInputs,
    authority: &Authority,
    stage_root: &Path,
    outbound: &Path,
    output: &Path,
) -> Result<(), String> {
    execute(verified, authority, stage_root, outbound, output, false)
        .await
        .map(|_| ())
}

pub(super) async fn run_for_stage(
    verified: &VerifiedOperatorInputs,
    authority: &Authority,
    stage_root: &Path,
    outbound: &Path,
    output: &Path,
) -> Result<Value, String> {
    let (materials, terminal) =
        execute(verified, authority, stage_root, outbound, output, true).await?;
    let terminal_pin = digest(&terminal);
    let terminal: Value =
        serde_json::from_slice(&terminal).map_err(|_| "invalid sealed acquisition terminal")?;
    finish_pipeline(
        materials,
        &digest(&verified.acquisition_manifest),
        &terminal_pin,
        &terminal,
    )
}

fn finish_pipeline(
    materials: PipelineMaterials,
    manifest_pin: &str,
    terminal_pin: &str,
    terminal: &Value,
) -> Result<Value, String> {
    // The terminal is the exact, ordered snapshot index, sealed after every
    // operation archive and the physical request ledger have been published.
    materials.selector.finish(
        materials.pipeline,
        manifest_pin,
        terminal_pin,
        json!({
            "pool_input_mode": MODE,
            "acquisition_execution_sha256": terminal_pin,
            "request_ledger_sha256": terminal["request_ledger_sha256"],
            "authority_response_sha256": terminal["authority_response_sha256"],
            "physical_search_requests": terminal["physical_search_requests"],
        }),
    )
}

fn decode_archived_operation(raw: &[u8]) -> Result<Value, String> {
    // The operation's canonical snapshot includes result metadata with f64
    // values. Preserve the same float when rederiving its capture bindings.
    fn convert(value: ssx_json::Value) -> Result<Value, String> {
        use ssx_json::Value as Exact;
        Ok(match value {
            Exact::Null => Value::Null,
            Exact::Bool(value) => Value::Bool(value),
            Exact::String(value) => Value::String(value),
            Exact::Number(value) => Value::Number(
                value
                    .as_i64()
                    .map(Into::into)
                    .or_else(|| value.as_u64().map(Into::into))
                    .or_else(|| value.as_f64().and_then(serde_json::Number::from_f64))
                    .ok_or("retained live number is out of range")?,
            ),
            Exact::Array(values) => {
                Value::Array(values.into_iter().map(convert).collect::<Result<_, _>>()?)
            }
            Exact::Object(values) => Value::Object(
                values
                    .into_iter()
                    .map(|(key, value)| Ok((key, convert(value)?)))
                    .collect::<Result<_, String>>()?,
            ),
        })
    }

    let parsed = ssx_json::from_slice(raw).map_err(|_| "invalid retained live operation")?;
    let value = convert(parsed)?;
    if canonical_line(&value)? != raw {
        return Err("retained live operation is not the exact canonical snapshot".into());
    }
    Ok(value)
}

pub(super) fn rederive_retained(
    verified: &VerifiedOperatorInputs,
    collection: &Path,
    terminal_pin: &str,
) -> Result<Value, String> {
    use super::{
        frozen_request_ledger::{canonical_body, read},
        saved_package::{DIRECTORY_FLAGS, directory_stat},
        transport::is_digest,
    };
    use nix::sys::stat::Mode;
    use std::collections::{BTreeMap, BTreeSet};

    const LIMIT: u64 = ssx_json::MAX_JSON_BYTES as u64;
    let mut dir =
        Dir::open(collection, DIRECTORY_FLAGS, Mode::empty()).map_err(|error| error.to_string())?;
    if directory_stat(&dir)?.st_uid != nix::unistd::geteuid().as_raw() {
        return Err("retained live acquisition directory ownership mismatch".into());
    }
    let raw = read(&dir, TERMINAL, LIMIT)?;
    if !is_digest(terminal_pin) || digest(&raw) != terminal_pin {
        return Err("retained live acquisition terminal pin mismatch".into());
    }
    let terminal: Value = serde_json::from_str(canonical_body(&raw)?)
        .map_err(|_| "invalid retained live acquisition terminal")?;
    let manifest_pin = digest(&verified.acquisition_manifest);
    let manifest: Value = serde_json::from_slice(&verified.acquisition_manifest)
        .map_err(|_| "invalid registered live acquisition manifest")?;
    let protocol: Value = serde_json::from_slice(&verified.artifacts["protocol"])
        .map_err(|_| "invalid registered live acquisition protocol")?;
    let schedule = acquisition::prepare(
        &verified.acquisition_manifest,
        &manifest_pin,
        &verified.acquisition_plan,
    )?;
    validate_profile(&protocol, &schedule)?;
    if terminal["schema"] != "coverage-native-registered-live-acquisition/1"
        || terminal["status"] != "awaiting-independent-verification"
        || terminal["pool_input_mode"] != MODE
        || terminal["config_sha256"] != verified.config_sha256
        || terminal["stage_manifest_sha256"] != manifest_pin
        || terminal["terminal_gate"] != "not-calculated"
        || terminal["authority_created"] != false
        || terminal["quality_credit"] != false
        || [
            "stage_uuid",
            "source_revision",
            "execution_profile",
            "acquisition_plan_sha256",
        ]
        .into_iter()
        .any(|key| terminal[key] != schedule[key])
        || read(&dir, "acquisition-manifest.json", LIMIT)? != verified.acquisition_manifest
        || read(&dir, "acquisition-plan.json", LIMIT)? != verified.acquisition_plan
    {
        return Err(
            "retained live acquisition terminal does not bind a complete registered origin".into(),
        );
    }

    let mut admission =
        json!({"schema":"coverage-native-registered-source-acquisition-admission/1"});
    for key in [
        "stage_uuid",
        "source_revision",
        "pool_input_mode",
        "execution_profile",
        "stage_manifest_sha256",
        "acquisition_plan_sha256",
        "config_sha256",
        "stage_clock_sha256",
        "executable_sha256",
        "authority_response_sha256",
        "permit_sha256",
        "lease_sha256",
    ] {
        admission[key] = terminal[key].clone();
    }
    let admission_raw = read(&dir, ADMISSION, LIMIT)?;
    if [
        "stage_clock_sha256",
        "executable_sha256",
        "authority_response_sha256",
        "permit_sha256",
        "lease_sha256",
    ]
    .into_iter()
    .any(|key| !terminal[key].as_str().is_some_and(is_digest))
        || admission_raw != canonical_line(&admission)?
        || terminal["admission_sha256"] != digest(&admission_raw)
    {
        return Err("retained live acquisition admission binding mismatch".into());
    }

    let attempt_count = terminal["transport_attempts"]
        .as_u64()
        .and_then(|count| usize::try_from(count).ok())
        .filter(|count| (1..=acquisition::STAGE_CAP).contains(count))
        .ok_or("retained live acquisition attempt count invalid")?;
    let ledger = index_in_directory(&mut dir, &manifest_pin, attempt_count)?;
    let evidence = dispatch_evidence(&dir, &ledger)?;
    if ledger != read(&dir, "request-ledger-index.json", LIMIT)?
        || terminal["request_ledger_sha256"] != digest(&ledger)
        || evidence.offsets.is_empty()
        || terminal["physical_search_requests"] != evidence.offsets.len()
        || terminal["transfer_bytes"] != evidence.transfer_bytes
    {
        return Err(
            "retained live acquisition request archives or counts differ from terminal".into(),
        );
    }

    let planned = schedule["operations"]
        .as_array()
        .ok_or("missing registered live schedule")?;
    let rows = terminal["operations"]
        .as_array()
        .filter(|rows| rows.len() == planned.len())
        .ok_or("incomplete retained live operation archive")?;
    let mut archives = BTreeSet::new();
    let mut operations = Vec::with_capacity(rows.len());
    let mut intervals = BTreeMap::new();
    let mut previous_end = 0;
    for (index, (row, plan)) in rows.iter().zip(planned).enumerate() {
        let id = plan["operation_id"]
            .as_str()
            .ok_or("invalid scheduled live operation ID")?;
        let name = format!("operation-{}.json", digest(id.as_bytes()));
        let invocation = &row["invocation"];
        let start = invocation["start_offset_us"]
            .as_u64()
            .ok_or("retained live invocation did not start")?;
        let end = invocation["end_offset_us"]
            .as_u64()
            .ok_or("retained live invocation did not finish")?;
        let bytes = read(&dir, &name, LIMIT)?;
        if row["operation_id"] != id
            || row["file"] != name
            || row["kind"] != plan["kind"]
            || row["status"] != "complete"
            || row["bytes"] != bytes.len()
            || row["sha256"] != digest(&bytes)
            || invocation["operation_id"] != id
            || invocation["sequence"] != index + 1
            || start < previous_end
            || end < start
            || !archives.insert(name)
        {
            return Err(
                "retained live operation order, identity or archive digest mismatch".into(),
            );
        }
        let operation = decode_archived_operation(&bytes)?;
        if operation["schema"] != "coverage-acquisition-native-operation/1"
            || [
                "stage",
                "stage_uuid",
                "source_revision",
                "manifest_sha256",
                "execution_profile",
                "acquisition_plan_sha256",
            ]
            .into_iter()
            .any(|key| operation[key] != schedule[key])
        {
            return Err("retained live operation does not bind the registered acquisition".into());
        }
        previous_end = end;
        intervals.insert(id, (start, end));
        operations.push(operation);
    }
    // The ledger index and operation inventory are closed. A duplicate or
    // surplus operation file cannot masquerade as part of this collection.
    let mut scan = Dir::openat(&dir, ".", DIRECTORY_FLAGS, Mode::empty())
        .map_err(|error| error.to_string())?;
    for entry in scan.iter() {
        let entry = entry.map_err(|error| error.to_string())?;
        let name = entry.file_name().to_bytes();
        if name.starts_with(b"operation-")
            && name.ends_with(b".json")
            && !entry
                .file_name()
                .to_str()
                .is_ok_and(|name| archives.remove(name))
        {
            return Err("unexpected retained live operation archive".into());
        }
    }
    if !archives.is_empty() {
        return Err("incomplete retained live operation archive".into());
    }
    for offset in evidence.offsets {
        let operation = offset["operation_id"]
            .as_str()
            .ok_or("invalid retained request operation ID")?;
        let (start, end) = intervals
            .get(operation)
            .ok_or("foreign retained request operation ID")?;
        if !offset["dispatch_offset_us"]
            .as_u64()
            .is_some_and(|value| (*start..=*end).contains(&value))
        {
            return Err(
                "retained request dispatch outside the registered operation interval".into(),
            );
        }
    }

    let materials = pipeline_material(&manifest, &schedule, &operations, verified)?;
    let projection = finish_pipeline(materials, &manifest_pin, terminal_pin, &terminal)?;
    let tasks = projection["task_input_manifest_json"]
        .as_str()
        .ok_or("retained task manifest missing")?;
    if terminal["pipeline_inputs_sha256"] != digest(&canonical_line(&projection["pipeline"])?)
        || terminal["capture_manifest_sha256"] != projection["pipeline"]["capture_manifest_sha256"]
        || terminal["task_input_manifest_sha256"] != digest(tasks.as_bytes())
    {
        return Err("retained live acquisition derived manifests differ from terminal".into());
    }
    Ok(projection)
}

async fn execute(
    verified: &VerifiedOperatorInputs,
    authority: &Authority,
    stage_root: &Path,
    outbound: &Path,
    output: &Path,
    composed: bool,
) -> Result<(PipelineMaterials, Vec<u8>), String> {
    let manifest_pin = digest(&verified.acquisition_manifest);
    let manifest: Value = serde_json::from_slice(&verified.acquisition_manifest)
        .map_err(|_| "invalid registered live acquisition manifest")?;
    let protocol: Value = serde_json::from_slice(&verified.artifacts["protocol"])
        .map_err(|_| "invalid registered live acquisition protocol")?;
    let schedule = acquisition::prepare(
        &verified.acquisition_manifest,
        &manifest_pin,
        &verified.acquisition_plan,
    )?;
    validate_profile(&protocol, &schedule)?;
    if !composed {
        create_private_directory(stage_root)?;
        create_private_directory(outbound)?;
    }
    create_private_directory(output)?;
    let bindings = permit_bindings(&manifest, &schedule);
    let approved = authority
        .request(
            outbound,
            Scope::Acquisition,
            json!({
                "pool_input_mode":MODE,
                "permit_bindings":bindings,
            }),
            &["permit.json"],
        )
        .await?;
    let collection = stage_root.join("acquisition");
    create_private_directory(&collection)?;
    let (_, finalization) = authority.acquisition_windows();
    let directory = open_output(&collection)?;
    let permit_pin = approved.pin("permit.json")?;
    let mut retained = Retained::new(&directory, output, permit_pin);
    let terminal_bindings = json!({
        "schema":"coverage-native-registered-live-acquisition/1",
        "stage_uuid":manifest["stage_uuid"],"source_revision":manifest["source_revision"],
        "pool_input_mode":MODE,"execution_profile":schedule["execution_profile"],
        "stage_manifest_sha256":manifest_pin,"acquisition_plan_sha256":schedule["acquisition_plan_sha256"],
        "authority_response_sha256":approved.response_sha256,"permit_sha256":permit_pin,
        "config_sha256":verified.config_sha256,"stage_clock_sha256":authority.clock_sha256(),
        "executable_sha256":authority.executable_sha256(),
        "authority_created":false,"quality_credit":false,"terminal_gate":"not-calculated",
    });
    let result: Result<TerminalOutcome, String> = async {
        acquire(verified, authority, &manifest, &schedule, &approved, &mut retained).await?;
        retained.failure_phase = "operation-archive";
        for (operation, invocation) in retained.batch.operations.iter().zip(&retained.batch.invocations) {
            let id = operation["operation_id"]
                .as_str()
                .ok_or("native acquisition operation id missing")?;
            let name = format!("operation-{}.json", digest(id.as_bytes()));
            let raw = canonical_line(operation)?;
            finalization()?;
            write_capture_file(&directory, &name, &raw)?;
            retained.entries.push(json!({
                "operation_id":id,"kind":operation["kind"],"status":operation["status"],
                "invocation":invocation,"file":name,"sha256":digest(&raw),"bytes":raw.len(),
            }));
        }
        retained.failure_phase = "pipeline-publication";
        let pipeline = pipeline_material(&manifest, &schedule, &retained.batch.operations, verified);
        let (pipeline_pin, capture_pin, task_pin) = if let Ok(materials) = &pipeline {
            let bytes = canonical_line(&materials.pipeline)?;
            let capture = canonical_line(&materials.pipeline["capture_manifest"])?;
            let tasks = canonical(&materials.selector.task_manifest(&manifest["stage_uuid"]))?;
            if materials.pipeline["capture_manifest_sha256"] != digest(&capture) {
                return Err("native pipeline capture manifest pin differs from published bytes".into());
            }
            finalization()?;
            publish_document(output, "pipeline-inputs.json", &bytes)?;
            finalization()?;
            publish_document(output, "source-capture-manifest.json", &capture)?;
            finalization()?;
            publish_document(output, "task-input-manifest.json", &tasks)?;
            (Some(digest(&bytes)), Some(digest(&capture)), Some(digest(&tasks)))
        } else {
            (None, None, None)
        };
        retained.failure_phase = "terminal-preparation";
        finalization()?;
        let transport = retained.transport.as_ref().ok_or("missing sealed native request ledger")?;
        let mut terminal = terminal_bindings.clone();
        let facts = json!({
            "status":if pipeline.is_ok() {"awaiting-independent-verification"} else {"inconclusive"},
            "admission_sha256":retained.admission_sha256,"lease_sha256":retained.lease_sha256,
            "request_ledger_sha256":transport.request_ledger_sha256,
            "transport_attempts":transport.attempts,"physical_search_requests":transport.requests,
            "transfer_bytes":transport.transfer_bytes,"operations":retained.entries,
            "pipeline_inputs_sha256":pipeline_pin,"capture_manifest_sha256":capture_pin,
            "task_input_manifest_sha256":task_pin,
        });
        terminal.as_object_mut().expect("terminal bindings object").extend(
            facts.as_object().expect("terminal facts object").clone(),
        );
        Ok(TerminalOutcome { bytes: canonical_line(&terminal)?, outcome: pipeline })
    }
    .await;
    let TerminalOutcome {
        bytes: terminal,
        outcome,
    } = match result {
        Ok(outcome) => outcome,
        Err(error) if retained.lease_opened => {
            let scheduled = schedule["operations"]
                .as_array()
                .ok_or("missing acquisition schedule")?;
            TerminalOutcome {
                bytes: retained.failure(terminal_bindings, scheduled)?,
                outcome: Err(error),
            }
        }
        Err(error) => return Err(error),
    };
    if let Err(seal_error) = retained.seal(&terminal) {
        return Err(match outcome {
            Ok(_) => seal_error,
            Err(error) => format!("{error}; terminal evidence: {seal_error}"),
        });
    }
    if !composed {
        io::stdout()
            .lock()
            .write_all(&terminal)
            .map_err(|error| error.to_string())?;
    }
    outcome.map(|materials| (materials, terminal))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retained_live_operation_preserves_exact_float_metadata_and_refuses_ambiguous_json() {
        let raw = b"{\"metadata\":{\"monotonic\":39874.937681829004}}\n";
        let operation = decode_archived_operation(raw).unwrap();
        assert_eq!(canonical_line(&operation).unwrap(), raw);
        assert!(decode_archived_operation(b"{\"a\":1,\"a\":2}\n").is_err());
        assert!(decode_archived_operation(b"{ \"monotonic\":39874.937681829004 }\n").is_err());
    }

    use crate::frozen_pools::tests::{Scratch, scratch};
    use std::{fs, os::unix::fs::DirBuilderExt, time::Duration};

    fn failure_fixture() -> Scratch {
        let root = scratch();
        fs::DirBuilder::new().mode(0o700).create(&root.0).unwrap();
        for name in ["collection", "output", "lease"] {
            fs::DirBuilder::new()
                .mode(0o700)
                .create(root.0.join(name))
                .unwrap();
        }
        root
    }

    fn failure_operations() -> Vec<Value> {
        vec![
            json!({"operation_id":"task-1","kind":"research"}),
            json!({"operation_id":"task-2","kind":"navigation"}),
        ]
    }

    fn claim_fixture(root: &Path, evidence: &mut Retained<'_>) -> Vec<u8> {
        let slot = root.join("lease");
        let stage = "d5c89379-512c-4dd4-9dbf-af89a82cc866";
        let opened = &mut evidence.lease_opened;
        let permit = evidence.permit_sha256;
        let mut admission = Vec::new();
        let rejected = consume_stage_lease_recording_open(
            &slot,
            LEASE_SCOPE,
            stage,
            permit,
            |_| Err("cannot prepare admission"),
            || panic!("must prepare admission before opening the slot"),
        );
        assert_eq!(rejected.unwrap_err(), "cannot prepare admission");
        assert_eq!(fs::read_dir(&slot).unwrap().count(), 0);
        let pin = consume_stage_lease_recording_open(
            &slot,
            LEASE_SCOPE,
            stage,
            permit,
            |lease_pin| {
                admission = canonical_line(
                    &json!({"stage_uuid":stage,"permit_sha256":permit,"lease_sha256":lease_pin}),
                )
                .unwrap();
                Ok(())
            },
            || *opened = true,
        )
        .unwrap();
        evidence.lease_sha256 = Some(pin);
        admission
    }

    #[test]
    fn post_claim_dispatch_expiry_retains_admission_and_seals_uninvoked_slots() {
        let fixture = failure_fixture();
        let archive = fixture.0.join("collection");
        let output = fixture.0.join("output");
        let directory = open_output(&archive).unwrap();
        let pin = "b".repeat(64);
        let mut evidence = Retained::new(&directory, &output, &pin);
        let admission = claim_fixture(&fixture.0, &mut evidence);
        let expected = admission.clone();
        let admission_path = archive.join(ADMISSION);
        let expired: StageTimeBudget = Arc::new(move || {
            assert_eq!(fs::read(&admission_path).unwrap(), expected);
            Err("frozen collection dispatch window closed")
        });
        assert_eq!(
            evidence
                .admit_and_check_dispatch(&admission, &expired)
                .unwrap_err(),
            "frozen collection dispatch window closed"
        );
        let bytes = evidence
            .failure(json!({"schema":"test-terminal"}), &failure_operations())
            .unwrap();
        evidence.seal(&bytes).unwrap();
        assert_eq!(fs::read(archive.join(TERMINAL)).unwrap(), bytes);
        assert_eq!(fs::read(output.join(TERMINAL)).unwrap(), bytes);
        let terminal: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(terminal["admission_sha256"], digest(&admission));
        assert_eq!(terminal["lease_sha256"], json!(evidence.lease_sha256));
        assert_eq!(terminal["failure_phase"], "dispatch-window");
        assert_eq!(terminal["physical_search_requests"], 0);
        assert!(
            terminal["operations"]
                .as_array()
                .unwrap()
                .iter()
                .all(|row| row["status"] == "not-invoked")
        );
        assert_eq!(fs::read_dir(fixture.0.join("lease")).unwrap().count(), 1);
    }

    #[test]
    fn post_claim_evidence_write_failures_use_exclusive_output_and_unknown_counts() {
        let fixture = failure_fixture();
        let archive = fixture.0.join("collection");
        let output = fixture.0.join("output");
        let directory = open_output(&archive).unwrap();
        let pin = "c".repeat(64);
        let mut evidence = Retained::new(&directory, &output, &pin);
        let admission = claim_fixture(&fixture.0, &mut evidence);
        write_capture_file(&directory, ADMISSION, b"preexisting admission").unwrap();
        let must_not_dispatch: StageTimeBudget = Arc::new(|| -> Result<Duration, &'static str> {
            panic!("admission was not durably archived")
        });
        assert!(
            evidence
                .admit_and_check_dispatch(&admission, &must_not_dispatch)
                .is_err()
        );
        assert_eq!(fs::read(output.join(ADMISSION)).unwrap(), admission);
        let terminal = evidence
            .failure(json!({"schema":"test-terminal"}), &failure_operations())
            .unwrap();
        let failure: Value = serde_json::from_slice(&terminal).unwrap();
        assert_eq!(failure["admission_location"], "output");
        assert_eq!(failure["physical_search_requests"], 0);
        assert_eq!(
            fs::read(archive.join(ADMISSION)).unwrap(),
            b"preexisting admission"
        );

        evidence.failure_phase = "dispatch";
        evidence.batch.invocations.push(json!({
            "operation_id":"task-1","sequence":1,"start_offset_us":1,"end_offset_us":null,
        }));
        write_capture_file(&directory, TERMINAL, b"preexisting terminal").unwrap();
        let bytes = evidence
            .failure(json!({"schema":"test-terminal"}), &failure_operations())
            .unwrap();
        assert!(evidence.seal(&bytes).is_err());
        assert_eq!(
            fs::read(archive.join(TERMINAL)).unwrap(),
            b"preexisting terminal"
        );
        assert_eq!(fs::read(output.join(TERMINAL)).unwrap(), bytes);
        let failure: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(failure["failure_phase"], "dispatch");
        assert!(failure["physical_search_requests"].is_null());
        assert!(failure["transport_attempts"].is_null());
        assert_eq!(
            failure["operations"][0]["status"],
            "invoked-without-sealed-operation"
        );
        assert_eq!(failure["operations"][1]["status"], "not-invoked");
        assert!(evidence.seal(b"must not replace either receipt").is_err());
        assert_eq!(fs::read(output.join(TERMINAL)).unwrap(), bytes);
    }

    #[test]
    fn historical_nonfrozen_profiles_and_exact_permits_reject_resealed_drift() {
        for (version, protocol_bytes) in [
            (1, include_bytes!("../../../../../docs/experiments/evidence/coverage-first-study/registered-2026-10-11-startup-amended/protocol.json").as_slice()),
            (2, include_bytes!("../../../../../docs/experiments/evidence/coverage-first-study/registered-2026-10-12-acquisition-v2/protocol.json").as_slice()),
        ] {
            let mut protocol: Value = serde_json::from_slice(protocol_bytes).unwrap();
            let protocol_pin = digest(protocol_bytes);
            let schedule = json!({
                "execution_profile":format!("coverage-acquisition-profile/{version}"),
                "acquisition_plan_sha256":"a".repeat(64),"manifest_sha256":"b".repeat(64),
            });
            validate_profile(&protocol,&schedule).unwrap();
            let mut wrong_timeout = protocol.clone();
            wrong_timeout["acquisition"]["timeout_seconds"] = json!(if version == 1 { 11 } else { 31 });
            assert!(validate_profile(&wrong_timeout, &schedule).is_err());
            if version == 2 {
                for (name, value) in [
                    ("logical_query_timeout_seconds", json!(70)),
                    ("retries", json!(1)),
                    ("timeout_retry", json!(1)),
                ] {
                    let mut invalid = protocol.clone();
                    invalid["acquisition"][name] = value;
                    assert!(validate_profile(&invalid, &schedule).is_err(), "{name}");
                }
                protocol["acquisition"].as_object_mut().unwrap().remove("pool_failure").unwrap();
                assert!(validate_profile(&protocol, &schedule).is_err());
            }
            let manifest = json!({
                "stage_uuid":"d5c89379-512c-4dd4-9dbf-af89a82cc866",
                "source_revision":"e".repeat(40),"source_closure_sha256":"f".repeat(64),
                "protocol_sha256":protocol_pin,"cohorts_sha256":"c".repeat(64),
                "input_manifest_sha256":"d".repeat(64),
            });
            let bindings = permit_bindings(&manifest,&schedule);
            assert_eq!(bindings.get("execution_profile").is_some(),version==2);
            let mut permit = json!({
                "schema":"coverage-operator-authority-receipt/1","decision":"allow",
                "scope":"source-acquisition","bindings":bindings,
            });
            let raw = canonical(&permit).unwrap();
            assert!(verify_permit(&raw,&digest(&raw),&bindings).is_ok());
            assert!(verify_permit(&raw,&"1".repeat(64),&bindings).is_err());
            permit["bindings"]["acquisition_plan_sha256"] = json!("0".repeat(64));
            let tampered = canonical(&permit).unwrap();
            assert!(verify_permit(&tampered,&digest(&tampered),&bindings).is_err());
        }
    }
}
