//! Bind the native collector's terminal documents to observed timings and its producer.

use super::{
    acquisition_guard::StageTimeBudget,
    acquisition_live_stage::NativeStageOutput,
    frozen_request_ledger::{canonical_document, write_capture_file},
    transport::is_digest,
};
use jiff::Timestamp;
use nix::dir::Dir;
use serde_json::{Value, json};
use std::time::Duration;

pub(super) struct ClockRange {
    started: f64,
    completed: f64,
    deadline: ssx_json::Value,
    started_utc: String,
    completed_utc: String,
    deadline_utc: String,
}

impl ClockRange {
    pub(super) fn from_stage(clock: &[u8], started: f64, completed: f64) -> Result<Self, String> {
        let clock: ssx_json::Value =
            ssx_json::from_slice(clock).map_err(|_| "invalid native acquisition stage clock")?;
        let origin = clock["stage_started_monotonic"]
            .as_f64()
            .ok_or("native collection clock origin missing")?;
        let deadline = &clock["stage_deadline_monotonic"];
        let deadline_seconds = deadline
            .as_f64()
            .ok_or("native collection clock deadline missing")?;
        let start_wall = clock["stage_started_utc"]
            .as_str()
            .and_then(|value| value.parse::<Timestamp>().ok())
            .ok_or("native collection UTC clock origin missing")?;
        let deadline_utc = clock["stage_deadline_utc"]
            .as_str()
            .filter(|text| text.ends_with('Z'))
            .ok_or("native collection UTC deadline missing")?;
        let deadline_wall = deadline_utc
            .parse::<Timestamp>()
            .map_err(|_| "invalid native collection UTC deadline")?;
        if ![origin, started, completed, deadline_seconds]
            .iter()
            .all(|t| t.is_finite())
            || origin < 0.0
            || started < origin
            || completed < started
            || completed >= deadline_seconds
        {
            return Err("invalid native collection observation window".into());
        }
        let project = |point: f64| {
            let elapsed = Duration::try_from_secs_f64(point - origin)
                .map_err(|_| "native collection UTC projection exceeds its bounds")?;
            let delta = i64::try_from(elapsed.as_micros())
                .map_err(|_| "native collection UTC projection exceeds its bounds")?;
            start_wall
                .as_microsecond()
                .checked_add(delta)
                .and_then(|instant| Timestamp::from_microsecond(instant).ok())
                .ok_or("native collection UTC projection exceeds its bounds")
        };
        let projected_start = project(started)?;
        let projected_end = project(completed)?;
        if projected_end >= deadline_wall {
            return Err("native collection finalization window closed".into());
        }
        Ok(Self {
            started,
            completed,
            deadline: deadline.clone(),
            started_utc: projected_start.to_string(),
            completed_utc: projected_end.to_string(),
            deadline_utc: deadline_utc.to_owned(),
        })
    }
}

pub(super) fn write(
    dir: &Dir,
    schedule: &Value,
    manifest: &Value,
    output: &NativeStageOutput,
    producer_sha256: &str,
    clock: &ClockRange,
    finalization: &StageTimeBudget,
) -> Result<(), String> {
    if !is_digest(producer_sha256) {
        return Err("native collection producer digest invalid".into());
    }
    if output.provider_requests != output.dispatch_evidence.offsets.len()
        || output.operation_invocations.len() != 13
        || output.pools.operation_statuses.len() != 13
    {
        return Err("native collection terminal operation inventory mismatch".into());
    }
    let mut control = json!({
        "schema": "coverage-acquisition-execution-controls/1",
        "stage_manifest_sha256": schedule["manifest_sha256"],
        "producer_executable_sha256": producer_sha256,
        "control_identity": "coverage-acquisition-one-shot/1",
        "pacer_identity": "owned-tokio-sleep",
        "transport_identity": "owned-rust-reqwest",
        "query_pacing_seconds_enforced": 7.0,
        "arxiv_physical_pacing_seconds_enforced": 3.0,
        "offset_quantization_guard_seconds": 0.000_001,
        "transport_retry_policy": "configured-zero-owned-rust-reqwest",
        "transport_retries_configured": 0,
        "application_retry_policy": "one-search-invocation-per-planned-operation",
        "execution_profile": schedule["execution_profile"],
        "request_timeout_seconds_enforced": schedule["request_timeout_seconds"],
        "logical_query_timeout_seconds_enforced": schedule["logical_query_timeout_seconds"],
        "ordinary_failure_policy": "continue-planned-operations",
        "operation_invocations": output.operation_invocations,
        "physical_dispatch_offsets_us": output.dispatch_evidence.offsets,
    });
    for key in [
        "stage_uuid",
        "source_revision",
        "source_closure_sha256",
        "protocol_sha256",
        "cohorts_sha256",
        "input_manifest_sha256",
        "acquisition_plan_sha256",
    ] {
        control[key] = manifest[key].clone();
    }
    let mut summary = ssx_json::Value::from(json!({
        "schema": "coverage-frozen-collection-summary/1",
        "stage_uuid": manifest["stage_uuid"],
        "stage_manifest_sha256": schedule["manifest_sha256"],
        "pool_input_mode": "frozen-pool/1",
        "status": output.pools.status,
        "physical_request_count": output.provider_requests,
        "transfer_bytes": output.dispatch_evidence.transfer_bytes,
        "operation_statuses": output.pools.operation_statuses,
        "pool_eligibility": output.pools.pool_eligibility,
        "fatal_uninvoked_slots": output.pools.fatal_uninvoked_slots,
        "collection_started_monotonic": clock.started,
        "collection_completed_monotonic": clock.completed,
        "collection_started_utc": clock.started_utc,
        "collection_completed_utc": clock.completed_utc,
        "stage_deadline_utc": clock.deadline_utc,
        "quality_credit": false,
    }));
    // Publication compares the retained deadline to the independently pinned JSON number.
    summary["stage_deadline_monotonic"] = clock.deadline.clone();
    for (name, bytes) in [
        ("transport-control.json", canonical_document(&control)?),
        ("collection-summary.json", canonical_document(&summary)?),
    ] {
        finalization()?;
        write_capture_file(dir, name, &bytes)?;
        finalization()?;
    }
    Ok(())
}
