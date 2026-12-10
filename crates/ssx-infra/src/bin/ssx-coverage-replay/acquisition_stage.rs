//! Replay every operation in a registered offline acquisition stage.
use super::{
    acquisition,
    acquisition_authority::{AdmissionFiles, AdmittedReplay},
    acquisition_cooldown::StageCooldown,
    acquisition_execution::{ExecutionControls, Operation, execute, open_parser},
    acquisition_guard::StageTrafficBudget,
    frozen_pools::FrozenPools,
    read_bounded,
    transport::{EngineReplay, MAX_BUNDLE_BYTES, digest, is_digest},
};
use serde::Deserialize;
use serde_json::{Value, json};
use ssx_infra::adapters::arxiv_expat::AtomPool;
use std::{io::Write, path::Path, sync::Arc};

const INDEX_SCHEMA: &str = "slopsearx-coverage-acquisition-replay-index/1";
const MAX_INDEX_BYTES: usize = 16 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BundleIndex {
    schema: String,
    stage_uuid: String,
    manifest_sha256: String,
    operations: Vec<BundlePin>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BundlePin {
    operation_id: String,
    bundle_sha256: String,
}

fn prepare(
    schedule: &Value,
    index_path: &Path,
    index_pin: &str,
) -> Result<Vec<(Operation, Arc<EngineReplay>)>, String> {
    let raw = read_bounded(index_path, MAX_INDEX_BYTES)?;
    if !is_digest(index_pin) || digest(&raw) != index_pin {
        return Err("acquisition replay index digest mismatch".into());
    }
    let index: BundleIndex =
        serde_json::from_slice(&raw).map_err(|_| "invalid acquisition replay index")?;
    if index.schema != INDEX_SCHEMA
        || schedule["stage_uuid"] != index.stage_uuid
        || schedule["manifest_sha256"] != index.manifest_sha256
    {
        return Err("acquisition replay index stage mismatch".into());
    }
    let operations = schedule["operations"]
        .as_array()
        .ok_or("invalid prepared acquisition operations")?;
    if operations.len() != index.operations.len()
        || operations.iter().zip(&index.operations).any(|(row, pin)| {
            row["operation_id"] != pin.operation_id || !is_digest(&pin.bundle_sha256)
        })
    {
        return Err("acquisition replay index operation order or bundle pin mismatch".into());
    }

    let bundle_directory = index_path
        .parent()
        .ok_or("acquisition replay index requires a parent directory")?;
    let mut remaining_bytes = MAX_BUNDLE_BYTES;
    operations
        .iter()
        .zip(index.operations)
        .map(|(row, pin)| {
            let operation = serde_json::from_value(row.clone())
                .map_err(|_| "invalid prepared acquisition operation")?;
            let path = bundle_directory.join(format!("{}.json", pin.bundle_sha256));
            let raw = read_bounded(&path, remaining_bytes)
                .map_err(|error| format!("{}: {error}", pin.operation_id))?;
            remaining_bytes -= raw.len();
            let replay = EngineReplay::from_stage_bytes(&raw, &pin.bundle_sha256)
                .map_err(|error| format!("{}: {error}", pin.operation_id))?;
            Ok((operation, Arc::new(replay)))
        })
        .collect()
}

async fn replay_stage(
    schedule: &Value,
    index_pin: &str,
    operations: Vec<(Operation, Arc<EngineReplay>)>,
    parser: &AtomPool,
    mut snapshots: Option<&mut FrozenPools>,
    admission: Option<&AdmittedReplay>,
) -> Result<(Value, bool), String> {
    let pacing = schedule["query_pacing_microseconds"]
        .as_u64()
        .ok_or("invalid acquisition query spacing")?;
    let mut operations_output = Vec::with_capacity(operations.len());
    let mut failures = Vec::new();
    let traffic = Arc::new(StageTrafficBudget::registered());
    let archive = snapshots.as_deref().map(FrozenPools::archive);
    let cooldowns = (schedule["continue_after_ordinary_failure"] == true)
        .then(|| Arc::new(StageCooldown::default()));
    let execution = ExecutionControls {
        window: admission.map(|approved| &approved.dispatch_window),
        traffic: Some(&traffic),
        archive: archive.as_ref(),
        cooldowns: cooldowns.as_ref(),
    };
    for (offset, (operation, replay)) in operations.into_iter().enumerate() {
        let receipt = execute(&operation, schedule, &replay, parser, &execution).await?;
        if !receipt.complete {
            failures.push(operation.operation_id);
        }
        let mut output = receipt.output;
        // Offline stage replay records the registered spacing without a real-time inter-query wait.
        output["scheduled_offset_microseconds"] = json!(offset as u64 * pacing);
        if let Some(snapshots) = snapshots.as_deref_mut() {
            ensure_finalization(admission)?;
            snapshots.write_operation(&output)?;
            ensure_finalization(admission)?;
        }
        operations_output.push(output);
    }
    let complete = failures.is_empty();
    let output = json!({
        "schema": "slopsearx-coverage-acquisition-stage-replay/1",
        "stage": schedule["stage"],
        "stage_uuid": schedule["stage_uuid"],
        "source_revision": schedule["source_revision"],
        "manifest_sha256": schedule["manifest_sha256"],
        "acquisition_plan_sha256": schedule["acquisition_plan_sha256"],
        "replay_index_sha256": index_pin,
        "execution_profile": schedule["execution_profile"],
        "status": if complete { "complete" } else { "inconclusive" },
        "planned_requests": schedule["planned_requests"],
        "reserved_worst_case_requests": schedule["reserved_worst_case_requests"],
        "admitted_replay_requests": traffic.admitted_requests(),
        "failed_operation_ids": failures,
        "provider_requests": 0,
        "fresh_execution_authorized": false,
        "operations": operations_output,
    });
    Ok((output, complete))
}

fn ensure_finalization(admission: Option<&AdmittedReplay>) -> Result<(), String> {
    if let Some(approved) = admission {
        (approved.finalization_window)()?;
    }
    Ok(())
}

pub(super) async fn cli(
    manifest: &Path,
    manifest_pin: &str,
    plan: &Path,
    index: &Path,
    index_pin: &str,
    snapshot_directory: Option<&Path>,
    admission_files: Option<AdmissionFiles<'_>>,
) -> Result<(), String> {
    let manifest = read_bounded(manifest, ssx_json::MAX_JSON_BYTES)?;
    let plan = read_bounded(plan, ssx_json::MAX_JSON_BYTES)?;
    let schedule = acquisition::prepare(&manifest, manifest_pin, &plan)?;
    let operations = prepare(&schedule, index, index_pin)?;
    let admitted = admission_files
        .map(|files| files.admit(&manifest, manifest_pin, &schedule, index_pin))
        .transpose()?;
    let mut snapshots = snapshot_directory
        .map(|directory| FrozenPools::create(directory, &manifest, &plan))
        .transpose()?;
    let parser = open_parser()?;
    let result = replay_stage(
        &schedule,
        index_pin,
        operations,
        &parser,
        snapshots.as_mut(),
        admitted.as_ref(),
    )
    .await;
    parser.shutdown().await.map_err(|error| error.to_string())?;
    let (mut output, complete) = result?;
    if let Some(admission) = &admitted {
        output["offline_admission"] = admission.witness.clone();
    }
    if let Some(snapshots) = snapshots {
        output["snapshot_index"] =
            snapshots.publish(&output, || ensure_finalization(admitted.as_ref()))?;
    }
    ensure_finalization(admitted.as_ref())?;
    let mut stdout = std::io::stdout().lock();
    serde_json::to_writer(&mut stdout, &output).map_err(|error| error.to_string())?;
    stdout.write_all(b"\n").map_err(|error| error.to_string())?;
    if complete {
        Ok(())
    } else {
        Err("acquisition stage replay inconclusive".into())
    }
}
