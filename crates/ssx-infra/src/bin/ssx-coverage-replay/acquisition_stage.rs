//! Replay every operation in a registered offline acquisition stage.
use super::{
    acquisition,
    acquisition_authority::{AdmissionFiles, AdmittedReplay},
    acquisition_cooldown::StageCooldown,
    acquisition_execution::{ExecutionControls, Operation, execute, open_parser, uninvoked},
    acquisition_guard::StageTrafficBudget,
    frozen_pools::FrozenPools,
    read_bounded,
    transport::{EngineReplay, MAX_BUNDLE_BYTES, digest, is_digest},
};
use serde::Deserialize;
use serde_json::{Value, json};
use ssx_infra::adapters::arxiv_expat::AtomPool;
use std::{io::Write, path::Path, sync::Arc};
use tokio::time::Instant;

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
    let mut execution = ExecutionControls {
        window: admission.map(|approved| &approved.dispatch_window),
        dispatch_deadline: None,
        traffic: Some(&traffic),
        archive: archive.as_ref(),
        cooldowns: cooldowns.as_ref(),
    };
    let mut stop_reason = None;
    for (offset, (operation, replay)) in operations.into_iter().enumerate() {
        if stop_reason.is_none()
            && let Some(window) = execution.window
        {
            let sampled_at = Instant::now();
            match window() {
                Ok(remaining) if !remaining.is_zero() => {
                    execution.dispatch_deadline = Some(
                        sampled_at
                            .checked_add(remaining)
                            .ok_or("invalid stage dispatch deadline")?,
                    );
                }
                Ok(_) | Err("frozen collection dispatch window closed") => {
                    stop_reason = Some("stage_finalization_reserve_reached");
                }
                Err(reason) => return Err(reason.into()),
            }
        }
        let receipt = if let Some(reason) = stop_reason {
            uninvoked(&operation, schedule, &replay, reason)
        } else {
            execute(&operation, schedule, &replay, parser, &execution).await?
        };
        if admission.is_some() && receipt.stage_stop_reason.is_some() {
            stop_reason = receipt.stage_stop_reason;
        }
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
    if let (Some(snapshots), Some(admission)) = (&mut snapshots, &admitted) {
        ensure_finalization(Some(admission))?;
        snapshots.write_admission(&admission.receipt)?;
        ensure_finalization(Some(admission))?;
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acquisition_authority::{ADMISSION_NAME, admission_document};
    use crate::frozen_pools::tests::scratch;
    use std::{fs, num::NonZeroUsize, time::Duration};

    const MANIFEST: &[u8] = include_bytes!(
        "../../../../../docs/experiments/evidence/coverage-first-study/registered-2026-10-12-acquisition-v2/confirmation/acquisition-manifest-v2-preview.json"
    );
    const PLAN: &[u8] = include_bytes!(
        "../../../../../docs/experiments/evidence/coverage-first-study/registered-2026-10-12-acquisition-v2/confirmation/acquisition-plan.json"
    );

    fn fixture_replay(scenarios: &[Value]) -> Arc<EngineReplay> {
        let bundle = serde_json::to_vec(&json!({
            "schema": "slopsearx-coverage-engine-replay/1",
            "mode": "synthetic-scenario",
            "scenarios": scenarios
        }))
        .unwrap();
        Arc::new(EngineReplay::from_stage_bytes(&bundle, &digest(&bundle)).unwrap())
    }

    fn test_schedule() -> Value {
        acquisition::prepare(MANIFEST, &digest(MANIFEST), PLAN).unwrap()
    }

    fn stage_operations(
        schedule: &Value,
        first: &Arc<EngineReplay>,
        remaining: &Arc<EngineReplay>,
    ) -> Vec<(Operation, Arc<EngineReplay>)> {
        schedule["operations"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
            .map(|(offset, row)| {
                (
                    serde_json::from_value(row.clone()).unwrap(),
                    Arc::clone(if offset == 0 { first } else { remaining }),
                )
            })
            .collect()
    }

    #[tokio::test]
    async fn expired_dispatch_reserve_retains_all_uninvoked_slots_in_order() {
        let schedule = test_schedule();
        let empty = fixture_replay(&[]);
        let pin = empty.receipt().bundle_sha256;
        let operations = stage_operations(&schedule, &empty, &empty);
        let manifest_pin = digest(MANIFEST);
        let manifest = serde_json::from_slice(MANIFEST).unwrap();
        let receipt = admission_document(
            &manifest,
            &manifest_pin,
            &json!({
                "stage_clock_sha256": "1".repeat(64),
                "clock_origin_sha256": "2".repeat(64),
                "candidate_identity_sha256": "3".repeat(64),
                "candidate_endpoint_sha256": "4".repeat(64),
                "permit_sha256": "5".repeat(64),
                "lease_sha256": "6".repeat(64),
            }),
        )
        .unwrap();

        let sampled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let admission = AdmittedReplay {
            dispatch_window: {
                let sampled = Arc::clone(&sampled);
                Arc::new(move || {
                    assert!(!sampled.swap(true, std::sync::atomic::Ordering::Relaxed));
                    Err("frozen collection dispatch window closed")
                })
            },
            finalization_window: Arc::new(|| Ok(Duration::from_secs(300))),
            witness: Value::Null,
            receipt,
        };
        let parser = AtomPool::new("unused-parser".into(), NonZeroUsize::MIN).unwrap();
        let root = scratch();
        let mut pools = FrozenPools::create(&root.0, MANIFEST, PLAN).unwrap();
        pools.write_admission(&admission.receipt).unwrap();
        let (output, complete) = replay_stage(
            &schedule,
            &pin,
            operations,
            &parser,
            Some(&mut pools),
            Some(&admission),
        )
        .await
        .unwrap();
        parser.shutdown().await.unwrap();

        assert!(!complete);
        assert_eq!(output["admitted_replay_requests"], 0);
        let published = pools
            .publish(&output, || ensure_finalization(Some(&admission)))
            .unwrap();
        let index_bytes = fs::read(root.0.join(published["file"].as_str().unwrap())).unwrap();
        assert_eq!(published["sha256"], digest(&index_bytes));
        let index: Value = serde_json::from_slice(&index_bytes).unwrap();
        assert_eq!(index["status"], "inconclusive");
        let admission_bytes = fs::read(root.0.join(ADMISSION_NAME)).unwrap();
        assert_eq!(index["admission_sha256"], digest(&admission_bytes));
        let selector_inputs =
            crate::selector_inputs::prepare(&root.0, published["sha256"].as_str().unwrap())
                .unwrap();
        assert_eq!(selector_inputs["status"], "inconclusive");
        let indexed = index["operations"].as_array().unwrap();
        let expected = schedule["operations"].as_array().unwrap();
        let failed_ids: Vec<_> = expected.iter().map(|row| &row["operation_id"]).collect();
        assert_eq!(index["failed_operation_ids"], json!(failed_ids));
        let rows = output["operations"].as_array().unwrap();
        assert_eq!(rows.len(), 13);
        assert_eq!(rows.len(), expected.len());
        assert_eq!(indexed.len(), rows.len());
        for ((row, scheduled), entry) in rows.iter().zip(expected).zip(indexed) {
            assert_eq!(row["operation_id"], scheduled["operation_id"]);
            assert_eq!(entry["operation_id"], row["operation_id"]);
            assert_eq!(entry["pool_status"], "inconclusive");
            let bytes = fs::read(root.0.join(entry["file"].as_str().unwrap())).unwrap();
            assert_eq!(entry["sha256"], digest(&bytes));
            let saved: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(saved["operation"], *row);
            assert_eq!(row["invocation"], "not_invoked");
            assert_eq!(row["status"], "inconclusive");
            assert_eq!(
                row["failure_reasons"],
                json!(["stage_finalization_reserve_reached"])
            );
            assert_eq!(row["replay"]["denied_requests"], 0);
            assert!(row["canonical_response"].is_null());
            for calls in row["engine_calls"].as_object().unwrap().values() {
                assert_eq!(calls["admitted"], 0);
            }
        }
    }
    #[tokio::test]
    async fn admitted_stage_stops_after_a_dispatched_401() {
        assert_admitted_stage_stop(401, 200, "provider-authentication-failure", "complete").await;
    }

    #[tokio::test]
    async fn admitted_stage_stops_after_a_transport_guard_rejection() {
        assert_admitted_stage_stop(
            302,
            401,
            "transport-integrity-or-budget-failure",
            "redirect_not_allowed",
        )
        .await;
    }

    #[tokio::test]
    async fn admitted_stage_stops_after_a_terminal_engine_outcome() {
        for (status, expected) in [(403, "blocked"), (422, "error")] {
            let first = assert_admitted_stage_stop(
                status,
                200,
                "provider-security-or-integrity-failure",
                "complete",
            )
            .await;
            let outcomes = first["canonical_response"]["engine_outcomes"]
                .as_array()
                .unwrap();
            assert!(
                outcomes.iter().any(|outcome| {
                    outcome["engine"] == "github" && outcome["status"] == expected
                })
            );
        }
    }

    async fn assert_admitted_stage_stop(
        github_status: u16,
        openalex_status: u16,
        stop_reason: &str,
        github_outcome: &str,
    ) -> Value {
        use base64::{Engine as _, engine::general_purpose::STANDARD};

        let schedule = test_schedule();
        let scenario = |engine: &str, url: &str, status: u16, body: &[u8]| {
            json!({
                "engine": engine,
                "scenario_id": engine,
                "request": {"method": "GET", "url": url},
                "outcome": {
                    "kind": "http",
                    "status_code": status,
                    "headers": {"content-type": "application/json"},
                    "body_base64": STANDARD.encode(body),
                    "body_sha256": digest(body),
                },
            })
        };
        let first = fixture_replay(&[
            scenario(
                "github",
                "https://api.github.com/search/repositories?q=dependency+updates&per_page=20&page=1",
                github_status,
                b"{}",
            ),
            scenario(
                "openalex",
                "https://api.openalex.org/works?search=dependency%20updates&per_page=20",
                openalex_status,
                br#"{"results":[]}"#,
            ),
        ]);
        let remaining = fixture_replay(&[]);
        let operations = stage_operations(&schedule, &first, &remaining);
        let pin = first.receipt().bundle_sha256;
        let admission = AdmittedReplay {
            dispatch_window: Arc::new(|| Ok(Duration::from_secs(30))),
            finalization_window: Arc::new(|| Ok(Duration::from_secs(300))),
            witness: Value::Null,
            receipt: Value::Null,
        };
        let parser = AtomPool::new("unused-parser".into(), NonZeroUsize::MIN).unwrap();
        let root = scratch();
        let mut pools = FrozenPools::create(&root.0, MANIFEST, PLAN).unwrap();
        let (output, complete) = replay_stage(
            &schedule,
            &pin,
            operations,
            &parser,
            Some(&mut pools),
            Some(&admission),
        )
        .await
        .unwrap();
        parser.shutdown().await.unwrap();
        pools
            .publish(&output, || ensure_finalization(Some(&admission)))
            .unwrap();

        assert!(!complete);
        assert_eq!(output["admitted_replay_requests"], 2);
        let rows = output["operations"].as_array().unwrap();
        let scheduled = schedule["operations"].as_array().unwrap();
        assert_eq!(rows.len(), scheduled.len());
        assert_eq!(rows[0]["engine_calls"]["github"]["admitted"], 1);
        assert_eq!(rows[0]["replay"]["denied_requests"], 0);
        assert_eq!(
            rows[0]["physical_controls"]["github"][0]["outcome"],
            github_outcome
        );
        assert!(
            rows[0]["replay"]["consumed_scenario_ids"]
                .as_array()
                .unwrap()
                .contains(&json!("github"))
        );
        for (row, planned) in rows[1..].iter().zip(&scheduled[1..]) {
            assert_eq!(row["operation_id"], planned["operation_id"]);
            assert_eq!(row["invocation"], "not_invoked");
            assert_eq!(row["failure_reasons"], json!([stop_reason]));
            for calls in row["engine_calls"].as_object().unwrap().values() {
                assert_eq!(calls["admitted"], 0);
            }
        }
        assert_eq!(remaining.receipt().denied_requests, 0);
        rows[0].clone()
    }
}
