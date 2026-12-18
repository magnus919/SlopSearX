//! Run the independently admitted, nonfrozen acquisition and projection phase.

use super::{
    acquisition,
    acquisition_execution::{Operation, open_collection_parser},
    acquisition_guard::{LiveCapture, RESPONSE_LIMIT},
    acquisition_live_stage::{DispatchPolicy, open_output, run_ordered},
    acquisition_wire::AcquisitionWire,
    coverage_collection::consume_source_acquisition_lease,
    coverage_request::request_sha256,
    frozen_collection_selector::{capture_bindings, navigation_task_input, project},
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
    task_input_manifest: Value,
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
    let mut research_inputs = Vec::with_capacity(research.len());
    let mut navigation_inputs = Vec::with_capacity(navigation.len());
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
        if planned["kind"] == "research" {
            research_inputs.push(json!({
                "task_id":planned["operation_id"],"query":projection["query"],
                "purpose":projection["purpose"],"facets":projection["facets"],
                "candidates":projection["candidates"],"incumbent_order":projection["incumbent_order"],
                "compiled_request_sha256":request_sha256(&projection)?,
            }));
            projection["capture_bindings"] = json!(capture_bindings(&pool)?);
            pipeline.add(task_plan, &pool, &projection)?;
        } else {
            navigation_inputs.push(navigation_task_input(&pool, planned)?);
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
    let task_input_manifest = json!({
        "schema":"coverage-study-input-manifest/1",
        "stage_uuid":manifest["stage_uuid"],
        "research_tasks":research_inputs,
        "navigation_tasks":navigation_inputs,
    });
    Ok(PipelineMaterials {
        pipeline,
        task_input_manifest,
    })
}

struct Acquired {
    admission_sha256: String,
    request_ledger_sha256: String,
    requests: usize,
    attempts: usize,
    transfer_bytes: u64,
    operations: Vec<Value>,
    invocations: Vec<Value>,
}

async fn acquire(
    directory: &Dir,
    verified: &VerifiedOperatorInputs,
    authority: &Authority,
    manifest: &Value,
    schedule: &Value,
    approved: &GrantedArtifacts,
) -> Result<Acquired, String> {
    use super::saved_package::DIRECTORY_FLAGS;
    use nix::sys::stat::Mode;

    let operations: Vec<Operation> = serde_json::from_value(schedule["operations"].clone())
        .map_err(|_| "invalid registered live operation schedule")?;
    let permit_sha256 = approved.pin("permit.json")?;
    verify_permit(
        &approved.read("permit.json", PERMIT_LIMIT)?,
        permit_sha256,
        &permit_bindings(manifest, schedule),
    )?;
    let (dispatch, finalization) = authority.acquisition_windows();
    let wire = AcquisitionWire::registered(RESPONSE_LIMIT).map_err(|error| error.to_string())?;
    let parser = open_collection_parser()?;
    let result: Result<Acquired, String> = async {
        dispatch()?;
        let stage_uuid = manifest["stage_uuid"]
            .as_str()
            .ok_or("missing registered stage UUID")?;
        let lease_pin = consume_source_acquisition_lease(
            &verified.checkout.directories["lease_root"],
            stage_uuid,
            permit_sha256,
        )?;
        dispatch()?;
        let admission = canonical_line(&json!({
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
            "permit_sha256":permit_sha256,
            "lease_sha256":lease_pin,
        }))?;
        for (name, raw) in [
            ("admission.json", admission.as_slice()),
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
            write_capture_file(directory, name, raw)?;
        }
        let capture = Arc::new(LiveCapture::from_directory(
            directory,
            wire,
            Instant::now(),
            dispatch.clone(),
        )?);
        let batch = run_ordered(
            schedule,
            &operations,
            &capture,
            &parser,
            &dispatch,
            &finalization,
            DispatchPolicy::Nonfrozen,
        )
        .await?;
        let (attempts, requests) = capture.inventory_counts();
        let mut scan = Dir::openat(directory, ".", DIRECTORY_FLAGS, Mode::empty())
            .map_err(|error| error.to_string())?;
        let ledger =
            index_in_directory(&mut scan, &digest(&verified.acquisition_manifest), attempts)?;
        let evidence = dispatch_evidence(directory, &ledger)?;
        if evidence.offsets.len() != requests {
            return Err(
                "live acquisition physical request count differs from the archived receipts".into(),
            );
        }
        finalization()?;
        write_capture_file(directory, "request-ledger-index.json", &ledger)?;
        Ok(Acquired {
            admission_sha256: digest(&admission),
            request_ledger_sha256: digest(&ledger),
            requests,
            attempts,
            transfer_bytes: evidence.transfer_bytes,
            operations: batch.operations,
            invocations: batch.invocations,
        })
    }
    .await;
    let retired = parser.shutdown().await;
    let acquired = result?;
    retired.map_err(|error| error.to_string())?;
    Ok(acquired)
}

pub(super) async fn run(
    verified: &VerifiedOperatorInputs,
    authority: &Authority,
    stage_root: &Path,
    outbound: &Path,
    output: &Path,
) -> Result<(), String> {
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
    create_private_directory(stage_root)?;
    create_private_directory(outbound)?;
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
    let acquired = acquire(
        &directory, verified, authority, &manifest, &schedule, &approved,
    )
    .await?;
    let mut entries = Vec::with_capacity(acquired.operations.len());
    for (operation, invocation) in acquired.operations.iter().zip(&acquired.invocations) {
        let id = operation["operation_id"]
            .as_str()
            .ok_or("native acquisition operation id missing")?;
        let name = format!("operation-{}.json", digest(id.as_bytes()));
        let raw = canonical_line(operation)?;
        finalization()?;
        write_capture_file(&directory, &name, &raw)?;
        entries.push(json!({
            "operation_id":id,"kind":operation["kind"],"status":operation["status"],
            "invocation":invocation,"file":name,"sha256":digest(&raw),"bytes":raw.len(),
        }));
    }
    let pipeline = pipeline_material(&manifest, &schedule, &acquired.operations, verified);
    let (pipeline_pin, capture_pin, task_pin) = if let Ok(materials) = &pipeline {
        let bytes = canonical_line(&materials.pipeline)?;
        let capture = canonical_line(&materials.pipeline["capture_manifest"])?;
        let tasks = canonical(&materials.task_input_manifest)?;
        if materials.pipeline["capture_manifest_sha256"] != digest(&capture) {
            return Err("native pipeline capture manifest pin differs from published bytes".into());
        }
        finalization()?;
        publish_document(output, "pipeline-inputs.json", &bytes)?;
        finalization()?;
        publish_document(output, "source-capture-manifest.json", &capture)?;
        finalization()?;
        publish_document(output, "task-input-manifest.json", &tasks)?;
        (
            Some(digest(&bytes)),
            Some(digest(&capture)),
            Some(digest(&tasks)),
        )
    } else {
        (None, None, None)
    };
    let terminal = canonical_line(&json!({
        "schema":"coverage-native-registered-live-acquisition/1",
        "stage_uuid":manifest["stage_uuid"],"source_revision":manifest["source_revision"],
        "pool_input_mode":MODE,"execution_profile":schedule["execution_profile"],
        "status":if pipeline.is_ok() {"awaiting-independent-verification"} else {"inconclusive"},
        "stage_manifest_sha256":manifest_pin,"admission_sha256":acquired.admission_sha256,
        "authority_response_sha256":approved.response_sha256,
        "request_ledger_sha256":acquired.request_ledger_sha256,
        "transport_attempts":acquired.attempts,"physical_search_requests":acquired.requests,
        "transfer_bytes":acquired.transfer_bytes,"operations":entries,
        "pipeline_inputs_sha256":pipeline_pin,"capture_manifest_sha256":capture_pin,
        "task_input_manifest_sha256":task_pin,
        "authority_created":false,"quality_credit":false,"terminal_gate":"not-calculated",
    }))?;
    finalization()?;
    write_capture_file(&directory, "acquisition-execution.json", &terminal)?;
    publish_document(output, "acquisition-execution.json", &terminal)?;
    io::stdout()
        .lock()
        .write_all(&terminal)
        .map_err(|error| error.to_string())?;
    pipeline.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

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
            protocol["acquisition"]["timeout_seconds"] = json!(99);
            assert!(validate_profile(&protocol,&schedule).is_err());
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
