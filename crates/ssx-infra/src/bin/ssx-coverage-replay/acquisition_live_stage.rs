//! Admit a registered native collection from independently pinned operator inputs.

use super::{
    acquisition,
    acquisition_execution::Operation,
    coverage_collection::{CollectionBindings, VerifiedCollectionPermit},
    frozen_request_ledger::{canonical_body, read},
    saved_package::{DIRECTORY_FLAGS, directory_stat},
    transport::{digest, is_digest},
};
use nix::{dir::Dir, sys::stat::Mode};
use serde::Deserialize;
use serde_json::Value;
use std::path::Path;

use super::{
    acquisition_cooldown::StageCooldown,
    acquisition_execution::{ExecutionControls, OperationReceipt, execute_live, uninvoked_live},
    acquisition_guard::{LiveCapture, StageTimeBudget},
};
use ssx_infra::adapters::arxiv_expat::AtomPool;
use std::{sync::Arc, time::Duration};
use tokio::time::Instant;

const SCHEMA: &str = "coverage-native-frozen-acquisition-admission/1";
const DESCRIPTOR_LIMIT: u64 = 4096;
const PERMIT_LIMIT: u64 = 16_384;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Descriptor {
    schema: String,
    stage_manifest_sha256: String,
    acquisition_plan_sha256: String,
    stage_clock_sha256: String,
    permit_sha256: String,
    candidate_identity_sha256: String,
    candidate_endpoint_sha256: String,
    producer_executable_sha256: String,
}

pub(super) struct PreparedLiveStage {
    descriptor: Descriptor,
    pub(super) manifest_raw: Vec<u8>,
    pub(super) plan_raw: Vec<u8>,
    manifest: Value,
    clock_raw: Vec<u8>,
    permit_raw: Vec<u8>,
    pub(super) schedule: Value,
    pub(super) operations: Vec<Operation>,
}

impl PreparedLiveStage {
    pub(super) fn read(root: &Path, descriptor_pin: &str) -> Result<Self, String> {
        let dir =
            Dir::open(root, DIRECTORY_FLAGS, Mode::empty()).map_err(|error| error.to_string())?;
        if directory_stat(&dir)?.st_uid != nix::unistd::geteuid().as_raw() {
            return Err("native acquisition inputs must belong to the operator".into());
        }
        let descriptor_raw = read(&dir, "descriptor.json", DESCRIPTOR_LIMIT)?;
        if !is_digest(descriptor_pin) || digest(&descriptor_raw) != descriptor_pin {
            return Err("native acquisition descriptor digest mismatch".into());
        }
        let descriptor: Descriptor = serde_json::from_str(canonical_body(&descriptor_raw)?)
            .map_err(|_| "invalid native acquisition descriptor")?;
        if descriptor.schema != SCHEMA {
            return Err("unsupported native acquisition descriptor schema".into());
        }
        if !is_digest(&descriptor.producer_executable_sha256) {
            return Err("native acquisition producer digest missing".into());
        }
        let manifest_raw = read(
            &dir,
            "acquisition-manifest.json",
            ssx_json::MAX_JSON_BYTES as u64,
        )?;
        let plan_raw = read(
            &dir,
            "acquisition-plan.json",
            ssx_json::MAX_JSON_BYTES as u64,
        )?;
        let schedule =
            acquisition::prepare(&manifest_raw, &descriptor.stage_manifest_sha256, &plan_raw)?;
        if schedule["execution_profile"] != "coverage-acquisition-profile/2" {
            return Err("native acquisition requires the registered collection profile".into());
        }
        if schedule["acquisition_plan_sha256"] != descriptor.acquisition_plan_sha256 {
            return Err("native acquisition descriptor call plan digest mismatch".into());
        }
        let manifest = serde_json::from_str(canonical_body(&manifest_raw)?)
            .map_err(|_| "invalid native acquisition manifest")?;
        let clock_raw = read(&dir, "clock.json", DESCRIPTOR_LIMIT)?;
        if digest(&clock_raw) != descriptor.stage_clock_sha256 {
            return Err("native acquisition clock digest mismatch".into());
        }
        let permit_raw = read(&dir, "permit.json", PERMIT_LIMIT)?;
        let operations = serde_json::from_value(schedule["operations"].clone())
            .map_err(|_| "invalid native acquisition operations")?;
        let prepared = Self {
            descriptor,
            manifest_raw,
            plan_raw,
            manifest,
            clock_raw,
            permit_raw,
            schedule,
            operations,
        };
        // The supplied descriptor pin comes from the coordinator, separately
        // from these files. Check the exact closed permit before spending it.
        VerifiedCollectionPermit::verify(
            &prepared.bindings()?,
            &prepared.permit_raw,
            &prepared.descriptor.permit_sha256,
        )?;
        Ok(prepared)
    }

    fn bindings(&self) -> Result<CollectionBindings<'_>, String> {
        let field = |key: &str| {
            self.manifest[key]
                .as_str()
                .ok_or("native acquisition manifest binding missing")
        };
        Ok(CollectionBindings {
            acquisition_plan_sha256: &self.descriptor.acquisition_plan_sha256,
            candidate_endpoint_sha256: &self.descriptor.candidate_endpoint_sha256,
            candidate_identity_sha256: &self.descriptor.candidate_identity_sha256,
            cohorts_sha256: field("cohorts_sha256")?,
            input_manifest_sha256: field("input_manifest_sha256")?,
            legacy_manifest_sha256: &self.descriptor.stage_manifest_sha256,
            protocol_sha256: field("protocol_sha256")?,
            source_closure_sha256: field("source_closure_sha256")?,
            source_revision: field("source_revision")?,
            stage_clock_sha256: &self.descriptor.stage_clock_sha256,
            stage_kind: field("stage")?,
            stage_uuid: field("stage_uuid")?,
        })
    }

    #[cfg(target_os = "linux")]
    pub(super) fn bind_operator(
        &self,
        verified: &super::operator_inputs::VerifiedOperatorInputs,
        clock_pin: &str,
        executable_pin: &str,
    ) -> Result<(), String> {
        if self.manifest_raw != verified.acquisition_manifest
            || self.plan_raw != verified.acquisition_plan
            || self.descriptor.stage_clock_sha256 != clock_pin
            || self.descriptor.producer_executable_sha256 != executable_pin
            || self.descriptor.candidate_identity_sha256
                != verified.artifact_sha256["candidate_identity"]
            || verified.config["candidate_base_url"]
                .as_str()
                .is_none_or(|endpoint| {
                    digest(endpoint.trim_end_matches('/').as_bytes())
                        != self.descriptor.candidate_endpoint_sha256
                })
        {
            return Err("acquisition approval differs from registered operator inputs".into());
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    fn claim(
        &self,
        lease_root: &Path,
    ) -> Result<(super::coverage_collection::CollectionAdmission, Value), String> {
        use super::{
            acquisition_authority::admission_document, coverage_collection::CollectionAdmission,
        };
        use serde_json::json;

        let clock: Value = serde_json::from_slice(&self.clock_raw)
            .map_err(|_| "invalid native acquisition clock JSON")?;
        let admission = CollectionAdmission::claim(
            &self.bindings()?,
            &self.clock_raw,
            &self.permit_raw,
            &self.descriptor.permit_sha256,
            lease_root,
        )?;
        let authority = json!({
            "stage_clock_sha256": self.descriptor.stage_clock_sha256,
            "clock_origin_sha256": clock["clock_origin_sha256"],
            "candidate_identity_sha256": self.descriptor.candidate_identity_sha256,
            "candidate_endpoint_sha256": self.descriptor.candidate_endpoint_sha256,
            "permit_sha256": self.descriptor.permit_sha256,
            "lease_sha256": admission.lease_sha256,
        });
        let receipt = admission_document(
            &self.manifest,
            &self.descriptor.stage_manifest_sha256,
            &authority,
        )?;
        Ok((admission, receipt))
    }
}

const RESERVE_REACHED: &str = "stage_finalization_reserve_reached";

async fn next_dispatch_window(
    window: &StageTimeBudget,
    spacing: Duration,
) -> Result<Option<Instant>, String> {
    let initial_sample = Instant::now();
    let remaining = match window() {
        Ok(remaining) if remaining > spacing => remaining,
        Ok(_) | Err("frozen collection dispatch window closed") => return Ok(None),
        Err(reason) => return Err(reason.into()),
    };
    let initial_deadline = initial_sample
        .checked_add(remaining)
        .ok_or("invalid native acquisition dispatch deadline")?;
    if !spacing.is_zero() {
        tokio::time::sleep(spacing).await;
    }
    let sample = Instant::now();
    match window() {
        Ok(remaining) if !remaining.is_zero() && sample < initial_deadline => Ok(Some(
            sample
                .checked_add(remaining)
                .ok_or("invalid native acquisition dispatch deadline")?
                .min(initial_deadline),
        )),
        Ok(_) | Err("frozen collection dispatch window closed") => Ok(None),
        Err(reason) => Err(reason.into()),
    }
}

#[derive(Default)]
pub(super) struct OperationBatch {
    pub(super) operations: Vec<Value>,
    pub(super) invocations: Vec<Value>,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum DispatchPolicy {
    Frozen,
    Nonfrozen,
}

fn nonfrozen_may_continue(receipt: &OperationReceipt) -> bool {
    let operation = &receipt.output;
    let response = &operation["canonical_response"];
    let timed_out = response.is_null()
        && operation["failure_reasons"]
            .as_array()
            .is_some_and(|reasons| reasons.contains(&serde_json::json!("logical_query_timeout")));
    let ordinary_reasons = operation["failure_reasons"]
        .as_array()
        .is_some_and(|reasons| {
            reasons.iter().all(|reason| {
                matches!(
                    reason.as_str(),
                    Some(
                        "logical_query_timeout"
                            | "natural_pool_band_mismatch"
                            | "exact_target_not_rank1"
                            | "search_deadline_exceeded"
                    )
                ) || reason.as_str().is_some_and(|reason| {
                    reason.starts_with("engine_failure:") && reason.ends_with(":timeout")
                })
            })
        });
    let ordinary_response = timed_out
        || response["engine_outcomes"]
            .as_array()
            .is_some_and(|outcomes| {
                !outcomes.is_empty()
                    && outcomes
                        .iter()
                        .all(|outcome| matches!(outcome["status"].as_str(), Some("ok" | "timeout")))
                    && (response["deadline_exceeded"] == false
                        || outcomes
                            .iter()
                            .any(|outcome| outcome["status"] == "timeout"))
            });
    let ordinary_transport = operation["physical_controls"]
        .as_object()
        .is_some_and(|controls| {
            controls.values().all(|attempts| {
                attempts.as_array().is_some_and(|attempts| {
                    attempts.iter().all(|attempt| {
                        matches!(
                            attempt["outcome"].as_str(),
                            Some(
                                "complete" | "request_timeout" | "request_deadline_before_dispatch"
                            )
                        ) || timed_out
                            && matches!(
                                attempt["outcome"].as_str(),
                                Some("cancelled_before_dispatch" | "cancelled_after_dispatch")
                            )
                    })
                })
            })
        });
    ordinary_reasons && ordinary_response && ordinary_transport
}

pub(super) async fn run_ordered(
    schedule: &Value,
    operations: &[Operation],
    capture: &Arc<LiveCapture>,
    parser: &AtomPool,
    windows: (&StageTimeBudget, &StageTimeBudget),
    policy: DispatchPolicy,
    batch: &mut OperationBatch,
) -> Result<(), String> {
    let (dispatch, finalization) = windows;
    let spacing = Duration::from_micros(
        schedule["query_pacing_microseconds"]
            .as_u64()
            .ok_or("native acquisition pacing missing")?,
    );
    let cooldowns = Arc::new(StageCooldown::default());
    batch.operations.reserve(operations.len());
    batch.invocations.reserve(operations.len());
    let mut stop_reason = None;
    for (index, operation) in operations.iter().enumerate() {
        finalization()?;
        batch.invocations.push(serde_json::json!({
            "operation_id": operation.operation_id,
            "sequence": index + 1,
            "start_offset_us": null,
            "end_offset_us": null,
        }));
        let invocation = &mut batch.invocations[index];
        let receipt = if let Some(reason) = stop_reason {
            uninvoked_live(operation, schedule, reason)
        } else {
            let delay = if index == 0 { Duration::ZERO } else { spacing };
            match next_dispatch_window(dispatch, delay).await? {
                Some(deadline) => {
                    let controls = ExecutionControls {
                        dispatch_deadline: Some(deadline),
                        cooldowns: (policy == DispatchPolicy::Frozen).then_some(&cooldowns),
                        ..Default::default()
                    };
                    invocation["start_offset_us"] = serde_json::json!(capture.stage_offset_us()?);
                    let receipt =
                        execute_live(operation, schedule, capture, parser, &controls).await?;
                    invocation["end_offset_us"] = serde_json::json!(capture.stage_offset_us()?);
                    receipt
                }
                None => {
                    stop_reason = Some(RESERVE_REACHED);
                    uninvoked_live(operation, schedule, RESERVE_REACHED)
                }
            }
        };
        stop_reason = stop_reason.or(receipt.stage_stop_reason);
        if policy == DispatchPolicy::Nonfrozen
            && !receipt.complete
            && (schedule["continue_after_ordinary_failure"] != true
                || !nonfrozen_may_continue(&receipt))
        {
            stop_reason = stop_reason.or(Some("prior_terminal_acquisition_failure"));
        }
        batch.operations.push(receipt.output);
    }
    finalization()?;
    Ok(())
}

pub(super) struct NativeStageOutput {
    pub(super) admission_sha256: String,
    started_at: Instant,
    pub(super) provider_requests: usize,
    #[cfg(test)]
    pub(super) operations: Vec<Value>,
    pub(super) operation_invocations: Vec<Value>,
    #[cfg(test)]
    pub(super) request_ledger_sha256: String,
    pub(super) pools: super::acquisition_live_pools::PoolInventory,
    pub(super) dispatch_evidence: super::frozen_request_ledger::DispatchEvidence,
}

pub(super) fn open_output(root: &Path) -> Result<Dir, String> {
    let mut dir =
        Dir::open(root, DIRECTORY_FLAGS, Mode::empty()).map_err(|error| error.to_string())?;
    if directory_stat(&dir)?.st_uid != nix::unistd::geteuid().as_raw() {
        return Err("native acquisition output must belong to the operator".into());
    }
    for entry in dir.iter() {
        let entry = entry.map_err(|error| error.to_string())?;
        if !matches!(entry.file_name().to_bytes(), b"." | b"..") {
            return Err("native acquisition output directory must be empty".into());
        }
    }
    Ok(dir)
}

impl PreparedLiveStage {
    #[cfg(target_os = "linux")]
    pub(super) async fn collect(
        self,
        root: &Path,
        lease_root: &Path,
        parser: &AtomPool,
    ) -> Result<NativeStageOutput, String> {
        use super::{
            acquisition_guard::RESPONSE_LIMIT,
            acquisition_live_terminal::{self, ClockRange},
            acquisition_wire::AcquisitionWire,
            frozen_collection_receipts::publish_in_directory,
        };
        use nix::time::{ClockId, clock_gettime};

        // Reject unusable output and initialize the wire client before spending
        // the one-shot permit. This creates no connection.
        let dir = open_output(root)?;
        let wire =
            AcquisitionWire::registered(RESPONSE_LIMIT).map_err(|error| error.to_string())?;
        verify_running_executable(&self.descriptor.producer_executable_sha256)?;
        let (admission, receipt) = self.claim(lease_root)?;
        let admission = Arc::new(admission);
        let dispatch: StageTimeBudget = {
            let admission = Arc::clone(&admission);
            Arc::new(move || admission.dispatch_remaining())
        };
        let finalization: StageTimeBudget = Arc::new(move || admission.finalization_remaining());
        let anchor = Instant::now();
        let sample = clock_gettime(ClockId::CLOCK_MONOTONIC).map_err(|error| error.to_string())?;
        let sample_seconds = sample.tv_sec() as f64 + sample.tv_nsec() as f64 / 1_000_000_000.0;
        let mut output_dir = Dir::openat(&dir, ".", DIRECTORY_FLAGS, Mode::empty())
            .map_err(|error| error.to_string())?;
        let output = self
            .collect_admitted(&dir, wire, receipt, parser, &dispatch, &finalization)
            .await?;
        let clock = ClockRange::from_stage(
            &self.clock_raw,
            sample_seconds + output.started_at.duration_since(anchor).as_secs_f64(),
            sample_seconds + anchor.elapsed().as_secs_f64(),
        )?;
        acquisition_live_terminal::write(
            &dir,
            &self.schedule,
            &self.manifest,
            &output,
            &self.descriptor.producer_executable_sha256,
            &clock,
            &finalization,
        )?;
        publish_in_directory(
            &mut output_dir,
            &self.descriptor.stage_manifest_sha256,
            &output.admission_sha256,
            &self.clock_raw,
        )?;
        Ok(output)
    }

    async fn collect_admitted(
        &self,
        dir: &Dir,
        wire: super::acquisition_wire::AcquisitionWire,
        receipt: Value,
        parser: &AtomPool,
        dispatch: &StageTimeBudget,
        finalization: &StageTimeBudget,
    ) -> Result<NativeStageOutput, String> {
        use super::{
            acquisition_authority::ADMISSION_NAME,
            frozen_pools::document,
            frozen_request_ledger::{dispatch_evidence, index_in_directory, write_capture_file},
        };

        // Open the index scanner relative to the pinned output directory to
        // avoid reusing the exhausted stream from the initial inventory.
        let mut index_dir = Dir::openat(dir, ".", DIRECTORY_FLAGS, Mode::empty())
            .map_err(|error| error.to_string())?;
        let admission_raw = document(&receipt)?;
        for (filename, bytes) in [
            ("acquisition-manifest.json", self.manifest_raw.as_slice()),
            ("acquisition-plan.json", self.plan_raw.as_slice()),
            (ADMISSION_NAME, admission_raw.as_slice()),
        ] {
            finalization()?;
            write_capture_file(dir, filename, bytes)?;
        }
        let started_at = Instant::now();
        let capture = Arc::new(LiveCapture::from_directory(
            dir,
            wire,
            started_at,
            dispatch.clone(),
        )?);
        let mut batch = OperationBatch::default();
        run_ordered(
            &self.schedule,
            &self.operations,
            &capture,
            parser,
            (dispatch, finalization),
            DispatchPolicy::Frozen,
            &mut batch,
        )
        .await?;
        let OperationBatch {
            operations,
            invocations,
        } = batch;
        let (attempts, provider_requests) = capture.inventory_counts();
        let ledger = index_in_directory(
            &mut index_dir,
            &self.descriptor.stage_manifest_sha256,
            attempts,
        )?;
        let dispatch_evidence = dispatch_evidence(dir, &ledger)?;
        if dispatch_evidence.offsets.len() != provider_requests {
            return Err("native stage provider count does not match the request ledger".into());
        }
        finalization()?;
        write_capture_file(dir, "request-ledger-index.json", &ledger)?;
        finalization()?;
        let pools = super::acquisition_live_pools::publish(
            dir,
            &self.manifest,
            &self.descriptor.stage_manifest_sha256,
            &receipt,
            &operations,
            finalization,
        )?;
        Ok(NativeStageOutput {
            admission_sha256: digest(&admission_raw),
            started_at,
            provider_requests,
            #[cfg(test)]
            operations,
            operation_invocations: invocations,
            #[cfg(test)]
            request_ledger_sha256: digest(&ledger),
            pools,
            dispatch_evidence,
        })
    }
}

#[cfg(target_os = "linux")]
fn verify_running_executable(expected: &str) -> Result<(), String> {
    use sha2::{Digest, Sha256};
    use std::{fs::File, io::Read};

    // The locked Linux Foundation build includes debug symbols.
    const LIMIT: u64 = 256 * 1024 * 1024;
    let file = File::open("/proc/self/exe").map_err(|error| error.to_string())?;
    let metadata = file.metadata().map_err(|error| error.to_string())?;
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > LIMIT {
        return Err("native acquisition executable exceeds its bound".into());
    }
    let mut reader = file.take(LIMIT + 1);
    let mut hasher = Sha256::new();
    let mut buffer = [0; 16 * 1024];
    loop {
        let read = reader
            .read(&mut buffer)
            .map_err(|error| error.to_string())?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let count = LIMIT + 1 - reader.limit();
    let executable_pin: String = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if count != metadata.len() || executable_pin != expected {
        return Err("native acquisition producer executable pin mismatch".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        acquisition_guard::RESPONSE_LIMIT,
        acquisition_wire::AcquisitionWire,
        frozen_pools::{document, tests::scratch, write_once},
    };
    use serde_json::json;
    use ssx_json::{JsonProfile, canonical_json_text};
    use std::{fs, num::NonZeroUsize, os::unix::fs::DirBuilderExt};

    const MANIFEST: &[u8] = include_bytes!(
        "../../../../../docs/experiments/evidence/coverage-first-study/registered-2026-10-12-acquisition-v2/confirmation/acquisition-manifest-v2-preview.json"
    );
    const PLAN: &[u8] = include_bytes!(
        "../../../../../docs/experiments/evidence/coverage-first-study/registered-2026-10-12-acquisition-v2/confirmation/acquisition-plan.json"
    );

    fn create_inputs(root: &Path) -> (Value, String) {
        create_inputs_with_clock(
            root,
            &json!({"fixture": "clock pin checked before Linux admission"}),
        )
    }

    fn create_inputs_with_clock(root: &Path, clock: &Value) -> (Value, String) {
        fs::DirBuilder::new().mode(0o700).create(root).unwrap();
        let manifest: Value = serde_json::from_slice(MANIFEST).unwrap();
        let clock = canonical_json_text(&clock.to_string(), JsonProfile::Utf8Compact).unwrap();
        let identity = "1".repeat(64);
        let endpoint = "2".repeat(64);
        let manifest_pin = digest(MANIFEST);
        let plan_pin = digest(PLAN);
        let clock_pin = digest(&clock);
        let mut bindings = json!({
            "stage_uuid": manifest["stage_uuid"],
            "stage_kind": manifest["stage"],
            "source_revision": manifest["source_revision"],
            "source_closure_sha256": manifest["source_closure_sha256"],
            "protocol_sha256": manifest["protocol_sha256"],
            "cohorts_sha256": manifest["cohorts_sha256"],
            "input_manifest_sha256": manifest["input_manifest_sha256"],
            "acquisition_plan_sha256": plan_pin,
            "legacy_manifest_sha256": manifest_pin,
            "stage_clock_sha256": clock_pin,
            "candidate_identity_sha256": identity,
            "candidate_endpoint_sha256": endpoint,
        });
        bindings["pool_input_mode"] = json!("frozen-pool/1");
        let permit = json!({
            "schema": "coverage-operator-authority-receipt/1",
            "scope": "frozen-pool-collection",
            "decision": "allow",
            "bindings": bindings,
        });
        let permit_raw =
            canonical_json_text(&permit.to_string(), JsonProfile::Utf8Compact).unwrap();
        let descriptor = json!({
            "schema": SCHEMA,
            "stage_manifest_sha256": manifest_pin,
            "acquisition_plan_sha256": plan_pin,
            "stage_clock_sha256": clock_pin,
            "permit_sha256": digest(&permit_raw),
            "candidate_identity_sha256": identity,
            "candidate_endpoint_sha256": endpoint,
            "producer_executable_sha256": "5".repeat(64),
        });
        let descriptor_raw = document(&descriptor).unwrap();
        for (name, bytes) in [
            ("descriptor.json", descriptor_raw.as_slice()),
            ("acquisition-manifest.json", MANIFEST),
            ("acquisition-plan.json", PLAN),
            ("clock.json", clock.as_slice()),
            ("permit.json", permit_raw.as_slice()),
        ] {
            write_once(&root.join(name), bytes).unwrap();
        }
        (descriptor, digest(&descriptor_raw))
    }

    #[test]
    fn preflight_requires_one_exact_native_descriptor_and_bound_permit() {
        let root = scratch();
        let (mut descriptor, pin) = create_inputs(&root.0);
        let prepared = PreparedLiveStage::read(&root.0, &pin).unwrap();
        assert_eq!(prepared.operations.len(), 13);
        assert!(PreparedLiveStage::read(&root.0, &"0".repeat(64)).is_err());

        descriptor["candidate_identity_sha256"] = json!("3".repeat(64));
        let bytes = document(&descriptor).unwrap();
        fs::write(root.0.join("descriptor.json"), &bytes).unwrap();
        assert!(PreparedLiveStage::read(&root.0, &digest(&bytes)).is_err());

        descriptor["schema"] = json!("slopsearx-admitted-acquisition-replay/1");
        let replay_descriptor = document(&descriptor).unwrap();
        fs::write(root.0.join("descriptor.json"), &replay_descriptor).unwrap();
        assert!(PreparedLiveStage::read(&root.0, &digest(&replay_descriptor)).is_err());
    }

    #[tokio::test]
    async fn reserve_cutoff_seals_every_scheduled_operation_without_dispatch() {
        let input = scratch();
        let (_, pin) = create_inputs(&input.0);
        let prepared = PreparedLiveStage::read(&input.0, &pin).unwrap();
        let root = scratch();
        fs::DirBuilder::new().mode(0o700).create(&root.0).unwrap();
        let dispatch: StageTimeBudget =
            Arc::new(|| Err("frozen collection dispatch window closed"));
        let finalization: StageTimeBudget = Arc::new(|| Ok(Duration::from_secs(5)));
        let capture = Arc::new(
            LiveCapture::open(
                &root.0,
                AcquisitionWire::registered(RESPONSE_LIMIT).unwrap(),
                Instant::now(),
                dispatch.clone(),
            )
            .unwrap(),
        );
        let parser = AtomPool::new("unused-parser".into(), NonZeroUsize::MIN).unwrap();
        let mut batch = OperationBatch::default();
        run_ordered(
            &prepared.schedule,
            &prepared.operations,
            &capture,
            &parser,
            (&dispatch, &finalization),
            DispatchPolicy::Frozen,
            &mut batch,
        )
        .await
        .unwrap();
        let OperationBatch {
            operations,
            invocations,
        } = batch;
        assert_eq!(operations.len(), 13);
        for (row, expected) in operations.iter().zip(&prepared.operations) {
            assert_eq!(row["operation_id"], expected.operation_id);
            assert_eq!(row["invocation"], "not_invoked");
            assert_eq!(row["failure_reasons"], json!([RESERVE_REACHED]));
        }
        assert_eq!(invocations.len(), 13);
        for (index, (row, operation)) in invocations.iter().zip(&prepared.operations).enumerate() {
            assert_eq!(
                row,
                &json!({
                    "operation_id": operation.operation_id,
                    "sequence": index + 1,
                    "start_offset_us": null,
                    "end_offset_us": null,
                })
            );
        }
        assert_eq!(capture.inventory_counts(), (0, 0));
        assert_eq!(fs::read_dir(&root.0).unwrap().count(), 0);
    }

    #[cfg(target_os = "linux")]
    fn collection_clock() -> Value {
        use jiff::{SignedDuration, Timestamp};
        use nix::time::{ClockId, clock_gettime};

        let monotonic = clock_gettime(ClockId::CLOCK_MONOTONIC).unwrap();
        let started =
            monotonic.tv_sec() as f64 + monotonic.tv_nsec() as f64 / 1_000_000_000.0 - 0.25;
        let utc = Timestamp::now()
            .checked_sub(SignedDuration::from_millis(250))
            .unwrap();
        let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap();
        json!({
            "schema": "coverage-frozen-collection-stage-clock/1",
            "clock_origin_sha256": digest(boot.trim().as_bytes()),
            "stage_started_monotonic": started,
            "stage_deadline_monotonic": started + 28_800.0,
            "stage_started_utc": utc.to_string(),
            "stage_deadline_utc": utc.checked_add(SignedDuration::from_secs(28_800)).unwrap().to_string(),
        })
    }

    #[cfg(not(target_os = "linux"))]
    fn collection_clock() -> Value {
        json!({
            "clock_origin_sha256": "3".repeat(64),
            "stage_started_monotonic": 1000.0,
            "stage_deadline_monotonic": 2800.0,
            "stage_started_utc": "2026-12-11T16:00:00Z",
            "stage_deadline_utc": "2026-12-11T16:30:00Z",
        })
    }

    #[tokio::test]
    async fn admitted_stage_retains_private_inputs_and_an_empty_ledger_at_cutoff() {
        let input = scratch();
        let clock = collection_clock();
        let (_, pin) = create_inputs_with_clock(&input.0, &clock);
        let prepared = PreparedLiveStage::read(&input.0, &pin).unwrap();
        let root = scratch();
        fs::DirBuilder::new().mode(0o700).create(&root.0).unwrap();
        let dir = open_output(&root.0).unwrap();
        let dispatch: StageTimeBudget =
            Arc::new(|| Err("frozen collection dispatch window closed"));
        let finalization: StageTimeBudget = Arc::new(|| Ok(Duration::from_secs(5)));
        let parser = AtomPool::new("unused-parser".into(), NonZeroUsize::MIN).unwrap();
        #[cfg(target_os = "linux")]
        let admission = {
            let leases = scratch();
            fs::DirBuilder::new().mode(0o700).create(&leases.0).unwrap();
            let (claim, receipt) = prepared.claim(&leases.0).unwrap();
            let mut files = fs::read_dir(&leases.0).unwrap();
            let lease = fs::read(files.next().unwrap().unwrap().path()).unwrap();
            assert!(files.next().is_none());
            assert_eq!(claim.lease_sha256, digest(&lease));
            assert_eq!(receipt["lease_sha256"], claim.lease_sha256);
            assert!(
                matches!(prepared.claim(&leases.0), Err(error) if error == "frozen collection lease already consumed")
            );
            receipt
        };
        #[cfg(not(target_os = "linux"))]
        let admission = super::super::acquisition_authority::admission_document(
            &prepared.manifest,
            &prepared.descriptor.stage_manifest_sha256,
            &json!({
                "stage_clock_sha256": prepared.descriptor.stage_clock_sha256,
                "clock_origin_sha256": "3".repeat(64),
                "candidate_identity_sha256": prepared.descriptor.candidate_identity_sha256,
                "candidate_endpoint_sha256": prepared.descriptor.candidate_endpoint_sha256,
                "permit_sha256": prepared.descriptor.permit_sha256,
                "lease_sha256": "4".repeat(64),
            }),
        )
        .unwrap();
        let output = prepared
            .collect_admitted(
                &dir,
                AcquisitionWire::registered(RESPONSE_LIMIT).unwrap(),
                admission,
                &parser,
                &dispatch,
                &finalization,
            )
            .await
            .unwrap();
        assert_eq!(output.provider_requests, 0);
        assert_eq!(output.operations.len(), 13);
        assert_eq!(
            read(&dir, "acquisition-manifest.json", 65_536).unwrap(),
            MANIFEST
        );
        assert_eq!(read(&dir, "acquisition-plan.json", 65_536).unwrap(), PLAN);
        let admitted = read(&dir, "admission.json", 4096).unwrap();
        assert_eq!(output.admission_sha256, digest(&admitted));
        let raw_ledger = read(&dir, "request-ledger-index.json", 4096).unwrap();
        assert_eq!(output.request_ledger_sha256, digest(&raw_ledger));
        let ledger: Value = serde_json::from_slice(&raw_ledger).unwrap();
        assert_eq!(ledger["stage_uuid"], prepared.manifest["stage_uuid"]);
        assert_eq!(ledger["entries"], json!([]));
        assert_eq!(output.operation_invocations.len(), 13);
        assert!(
            output
                .operation_invocations
                .iter()
                .all(|row| row["start_offset_us"].is_null() && row["end_offset_us"].is_null())
        );
        assert!(output.dispatch_evidence.offsets.is_empty());
        assert_eq!(output.dispatch_evidence.transfer_bytes, 0);
        assert_eq!(output.pools.status, "inconclusive");
        assert_eq!(output.pools.fatal_uninvoked_slots.len(), 13);
        assert_eq!(output.pools.operation_statuses.len(), 13);
        assert_eq!(output.pools.pool_eligibility.len(), 13);
        let availability = read(&dir, "engine-availability.json", 65_536).unwrap();
        assert_eq!(output.pools.availability_sha256, digest(&availability));
        let availability: Value = serde_json::from_slice(&availability).unwrap();
        let index = read(&dir, "frozen-pool-index.json", 65_536).unwrap();
        assert_eq!(output.pools.pool_index_sha256, digest(&index));
        let index: Value = serde_json::from_slice(&index).unwrap();
        assert_eq!(
            index["availability_sha256"],
            output.pools.availability_sha256
        );
        let rows = index["operations"].as_array().unwrap();
        assert_eq!(rows.len(), 13);
        for ((row, availability), expected) in rows
            .iter()
            .zip(availability["operations"].as_array().unwrap())
            .zip(&prepared.operations)
        {
            assert_eq!(row["operation_id"], expected.operation_id);
            assert_eq!(row["acquisition_status"], "not_invoked_after_fatal_failure");
            assert_eq!(row["pool_status"], "inconclusive");
            assert_eq!(availability["operation_id"], expected.operation_id);
            assert_eq!(availability["engines"], json!([]));
            let raw = read(&dir, row["file"].as_str().unwrap(), 65_536).unwrap();
            assert_eq!(row["sha256"], digest(&raw));
            assert_eq!(row["bytes"], raw.len());
            let snapshot: Value = serde_json::from_slice(&raw).unwrap();
            assert_eq!(snapshot["schema"], "coverage-native-pool-snapshot/2");
            assert_eq!(snapshot["native_order"], json!([]));
            assert_eq!(snapshot["operation"]["status"], row["acquisition_status"]);
        }
        use super::super::{acquisition_live_terminal, frozen_collection_receipts};
        let origin = clock["stage_started_monotonic"].as_f64().unwrap();
        let deadline = clock["stage_deadline_monotonic"].as_f64().unwrap();
        let clocks = acquisition_live_terminal::ClockRange::from_stage(
            &prepared.clock_raw,
            origin + 1.25,
            origin + 1.5,
        )
        .unwrap();
        assert!(
            acquisition_live_terminal::ClockRange::from_stage(
                &prepared.clock_raw,
                origin + 1.25,
                deadline,
            )
            .is_err()
        );
        acquisition_live_terminal::write(
            &dir,
            &prepared.schedule,
            &prepared.manifest,
            &output,
            &prepared.descriptor.producer_executable_sha256,
            &clocks,
            &finalization,
        )
        .unwrap();
        let mut publisher_dir = Dir::open(&root.0, DIRECTORY_FLAGS, Mode::empty()).unwrap();
        #[cfg(target_os = "linux")]
        frozen_collection_receipts::publish_in_directory(
            &mut publisher_dir,
            &prepared.descriptor.stage_manifest_sha256,
            &output.admission_sha256,
            &prepared.clock_raw,
        )
        .unwrap();
        #[cfg(not(target_os = "linux"))]
        frozen_collection_receipts::publish_fixture(
            &mut publisher_dir,
            &prepared.descriptor.stage_manifest_sha256,
            &output.admission_sha256,
        )
        .unwrap();
        let control = read(&dir, "transport-control.json", 65_536).unwrap();
        let control: Value = serde_json::from_slice(&control).unwrap();
        assert_eq!(control["transport_identity"], "owned-rust-reqwest");
        assert_eq!(
            control["producer_executable_sha256"],
            prepared.descriptor.producer_executable_sha256
        );
        assert_eq!(control["physical_dispatch_offsets_us"], json!([]));
        let evidence = read(&dir, "frozen-pool-evidence.json", 65_536).unwrap();
        let evidence: Value = serde_json::from_slice(&evidence).unwrap();
        let receipt_raw = read(&dir, "collector-receipt.json", 65_536).unwrap();
        let receipt: Value = serde_json::from_slice(&receipt_raw).unwrap();
        assert_eq!(receipt["status"], "inconclusive");
        assert_eq!(evidence["collector_receipt_sha256"], digest(&receipt_raw));
        assert_eq!(
            evidence["pool_snapshot_index_sha256"],
            output.pools.pool_index_sha256
        );
        let origin_utc: jiff::Timestamp = clock["stage_started_utc"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        let collection_utc: jiff::Timestamp = evidence["collection_started_utc"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(
            collection_utc.as_microsecond() - origin_utc.as_microsecond(),
            1_250_000
        );
        assert_eq!(evidence["quality_credit"], false);
        assert_eq!(
            super::super::frozen_collection_selector::prepare(
                &root.0,
                &prepared.descriptor.stage_manifest_sha256,
                &output.admission_sha256,
                &digest(&read(&dir, "frozen-pool-evidence.json", 65_536).unwrap()),
            )
            .unwrap_err(),
            "frozen collection is not complete"
        );
        let mut repeated_dir = Dir::open(&root.0, DIRECTORY_FLAGS, Mode::empty()).unwrap();
        assert!(
            frozen_collection_receipts::publish_fixture(
                &mut repeated_dir,
                &prepared.descriptor.stage_manifest_sha256,
                &output.admission_sha256,
            )
            .is_err()
        );
        assert!(open_output(&root.0).is_err());
    }

    #[tokio::test]
    async fn collected_selector_inputs_preserve_order_and_require_intact_receipts() {
        use super::super::retained_pairs::tests::{
            ENDPOINT, IDENTITY, retained_pairs_match_registered_task_material,
        };
        use super::super::{
            acquisition_live_pools, acquisition_live_terminal, frozen_collection_receipts,
            frozen_collection_selector,
            frozen_request_ledger::{
                DispatchEvidence, canonical_document, index_in_directory, write_capture_file,
            },
        };
        let input = scratch();
        // The default serde_json float parser rounds this deadline one ULP up.
        // It is a valid eight-hour bound and must survive terminal publication exactly.
        let clock = json!({
            "schema": "coverage-frozen-collection-stage-clock/1",
            "clock_origin_sha256": "3".repeat(64),
            "stage_started_monotonic": 11074.937681829,
            "stage_deadline_monotonic": 39874.937681829004,
            "stage_started_utc": "2026-12-11T00:00:00Z",
            "stage_deadline_utc": "2026-12-11T08:00:00Z",
        });
        let (_, pin) = create_inputs_with_clock(&input.0, &clock);
        let prepared = PreparedLiveStage::read(&input.0, &pin).unwrap();
        let manifest_pin = &prepared.descriptor.stage_manifest_sha256;
        let admission = super::super::acquisition_authority::admission_document(
            &prepared.manifest,
            manifest_pin,
            &json!({
                "stage_clock_sha256": prepared.descriptor.stage_clock_sha256,
                "clock_origin_sha256": clock["clock_origin_sha256"],
                "candidate_identity_sha256": digest(IDENTITY),
                "candidate_endpoint_sha256": digest(ENDPOINT.as_bytes()),
                "permit_sha256": prepared.descriptor.permit_sha256,
                "lease_sha256": "4".repeat(64),
            }),
        )
        .unwrap();
        let root = scratch();
        fs::DirBuilder::new().mode(0o700).create(&root.0).unwrap();
        let dir = open_output(&root.0).unwrap();
        let admission_bytes = canonical_document(&admission).unwrap();
        for (name, bytes) in [
            ("acquisition-manifest.json", MANIFEST),
            ("acquisition-plan.json", PLAN),
            ("admission.json", &admission_bytes),
        ] {
            write_capture_file(&dir, name, bytes).unwrap();
        }
        let mut scan = Dir::open(&root.0, DIRECTORY_FLAGS, Mode::empty()).unwrap();
        let ledger = index_in_directory(&mut scan, manifest_pin, 0).unwrap();
        write_capture_file(&dir, "request-ledger-index.json", &ledger).unwrap();
        let mut operations = prepared.schedule["operations"].as_array().unwrap().clone();
        for (index, operation) in operations.iter_mut().enumerate() {
            let band = operation["band"].as_str();
            let target = operation["target_url"].as_str();
            let count: usize = if band == Some("research_41_80") {
                41
            } else {
                2
            };
            let results: Vec<_> = (0..count)
                .map(|rank| {
                    let example = format!("https://example.invalid/{rank}?private=query#fragment");
                    let url = if rank == 0 {
                        target.unwrap_or(&example)
                    } else {
                        &example
                    };
                    json!({
                        "url": url,
                        "title": format!("Result {rank}"),
                        "content": "Retained excerpt",
                        "engine": "github",
                        "engines": ["github"],
                        "position": rank + 1,
                    })
                })
                .collect();
            let outcomes: Vec<_> = operation["engines"]
                .as_array()
                .unwrap()
                .iter()
                .enumerate()
                .map(|(i, engine)| {
                    json!({
                        "engine": engine,
                        "status": if index == 0 && i == 0 { "rate_limited" } else { "ok" },
                        "result_count": if index == 0 && i == 0 { 0 } else { count.div_ceil(4) },
                    })
                })
                .collect();
            let band_valid = band.is_some();
            let target_found = target.is_some();
            operation["canonical_response"] = json!({
                "query": operation["query"],
                "scope": {"selected_engines": operation["engines"]},
                "results": results,
                "engine_outcomes": outcomes,
                "ranking_explanation": "tier_then_cross_engine_presence",
            });
            operation["invocation"] = json!("invoked");
            operation["status"] = json!(if index == 0 {
                "inconclusive"
            } else {
                "complete"
            });
            operation["pool_count"] = json!(count);
            operation["band_valid"] = json!(band_valid);
            operation["target_found_at_rank1"] = json!(target_found);
            operation["failure_reasons"] = if index == 0 {
                json!(["arxiv:rate_limited"])
            } else {
                json!([])
            };
        }
        let finalization: StageTimeBudget = Arc::new(|| Ok(Duration::from_secs(5)));
        let pools = acquisition_live_pools::publish(
            &dir,
            &prepared.manifest,
            manifest_pin,
            &admission,
            &operations,
            &finalization,
        )
        .unwrap();
        assert_eq!(pools.status, "complete");
        let invocations = operations
            .iter()
            .enumerate()
            .map(|(i, row)| {
                let start = i * 7_000_001;
                json!({"operation_id": row["operation_id"], "sequence": i + 1,
                "start_offset_us": start, "end_offset_us": start + 1})
            })
            .collect();
        let output = NativeStageOutput {
            admission_sha256: digest(&admission_bytes),
            started_at: Instant::now(),
            provider_requests: 0,
            operations,
            operation_invocations: invocations,
            request_ledger_sha256: digest(&ledger),
            pools,
            dispatch_evidence: DispatchEvidence {
                offsets: vec![],
                transfer_bytes: 0,
            },
        };
        let origin = clock["stage_started_monotonic"].as_f64().unwrap();
        let clocks = acquisition_live_terminal::ClockRange::from_stage(
            &prepared.clock_raw,
            origin + 1.0,
            origin + 120.0,
        )
        .unwrap();
        acquisition_live_terminal::write(
            &dir,
            &prepared.schedule,
            &prepared.manifest,
            &output,
            &prepared.descriptor.producer_executable_sha256,
            &clocks,
            &finalization,
        )
        .unwrap();
        let summary_raw = read(&dir, "collection-summary.json", 65_536).unwrap();
        let summary: ssx_json::Value = ssx_json::from_slice(&summary_raw).unwrap();
        let pinned_clock: ssx_json::Value = ssx_json::from_slice(&prepared.clock_raw).unwrap();
        let field = "stage_deadline_monotonic";
        assert_eq!(pinned_clock[field].to_string(), "39874.937681829004");
        assert_eq!(summary[field].to_string(), pinned_clock[field].to_string());
        #[cfg(target_os = "linux")]
        {
            let path = root.0.join("collection-summary.json");
            let mut rounded = summary;
            rounded[field] = ssx_json::from_str("39874.93768182901").unwrap();
            fs::write(&path, canonical_document(&rounded).unwrap()).unwrap();
            let mut publisher = Dir::open(&root.0, DIRECTORY_FLAGS, Mode::empty()).unwrap();
            assert_eq!(
                frozen_collection_receipts::publish_in_directory(
                    &mut publisher,
                    manifest_pin,
                    &output.admission_sha256,
                    &prepared.clock_raw,
                ),
                Err("frozen collection publication clock binding mismatch".into())
            );
            assert!(!root.0.join("collector-receipt.json").exists());
            assert!(!root.0.join("frozen-pool-evidence.json").exists());
            fs::write(path, &summary_raw).unwrap();
        }
        let mut publisher = Dir::open(&root.0, DIRECTORY_FLAGS, Mode::empty()).unwrap();
        frozen_collection_receipts::publish_fixture(
            &mut publisher,
            manifest_pin,
            &output.admission_sha256,
        )
        .unwrap();
        let evidence = read(&dir, "frozen-pool-evidence.json", 65_536).unwrap();
        let evidence_pin = digest(&evidence);
        let prepare = |evidence_pin: &str| {
            frozen_collection_selector::prepare(
                &root.0,
                manifest_pin,
                &output.admission_sha256,
                evidence_pin,
            )
        };
        let projected = prepare(&evidence_pin).unwrap();
        let projected_rows = projected["operations"].as_array().unwrap();
        assert_eq!(projected_rows.len(), 13);
        for (row, expected) in projected_rows.iter().zip(&output.operations) {
            assert_eq!(row["operation_id"], expected["operation_id"]);
            assert_eq!(row["status"], expected["status"]);
            assert_eq!(row["pool_status"], "complete");
        }
        let capture = frozen_collection_selector::prepare_collection(
            &root.0,
            manifest_pin,
            &output.admission_sha256,
            &evidence_pin,
            true,
        )
        .unwrap();
        let bindings = &capture["operations"][0]["selector_input"]["capture_bindings"];
        assert_eq!(bindings[0]["card_id"], "c0");
        assert_eq!(
            bindings[0]["canonical_public_url"],
            "https://example.invalid/0?private=query#fragment"
        );
        assert_eq!(
            bindings[0]["snapshot_metadata_sha256"],
            "ec5d606948866c117ebf47a55826389fc8aaf74c6086584720749ad8da991d75"
        );
        assert!(
            capture["operations"][8]["selector_input"]
                .get("capture_bindings")
                .is_none()
        );
        assert!(
            projected_rows[0]["selector_input"]
                .get("capture_bindings")
                .is_none()
        );
        let first = &projected_rows[0]["selector_input"];
        assert_eq!(first["incumbent_order"], json!(["c0", "c1"]));
        assert_eq!(first["candidates"][0]["url"], "https://example.invalid/0");
        assert_eq!(first["facets"].as_array().unwrap().len(), 2);
        assert_eq!(
            projected_rows[7]["selector_input"]["candidates"]
                .as_array()
                .unwrap()
                .len(),
            41
        );
        assert_eq!(projected["provider_requests"], 0);
        assert_eq!(projected["fresh_execution_authorized"], false);
        assert_eq!(projected["quality_credit"], false);
        assert!(
            prepare(&"0".repeat(64))
                .unwrap_err()
                .contains("evidence pin mismatch")
        );
        let pipeline = frozen_collection_selector::prepare_pipeline(
            &root.0,
            manifest_pin,
            &output.admission_sha256,
            &evidence_pin,
        )
        .unwrap();
        assert_eq!(
            pipeline["task_input_manifest_json"],
            capture["task_input_manifest_json"]
        );
        assert_eq!(pipeline["frozen_pool_evidence_sha256"], evidence_pin);
        assert_eq!(pipeline["admission_sha256"], output.admission_sha256);
        let registered = frozen_collection_selector::prepare_registered_stage(
            &root.0,
            manifest_pin,
            &output.admission_sha256,
            &evidence_pin,
        )
        .unwrap();
        assert_eq!(registered["pipeline"], pipeline);
        let retained_pair_fixture = scratch();
        retained_pairs_match_registered_task_material(
            &retained_pair_fixture.0,
            &root.0,
            MANIFEST,
            &registered,
            &output.admission_sha256,
            &evidence_pin,
        )
        .await;
        let receipt = read(&dir, "collector-receipt.json", 65_536).unwrap();
        assert_eq!(
            registered["retained_collection_receipt_json"]
                .as_str()
                .unwrap()
                .as_bytes(),
            receipt
        );
        assert_eq!(
            registered["retained_collection_evidence_json"]
                .as_str()
                .unwrap()
                .as_bytes(),
            evidence
        );
        assert!(
            frozen_collection_selector::prepare_registered_stage(
                &root.0,
                manifest_pin,
                &"0".repeat(64),
                &evidence_pin,
            )
            .is_err()
        );
        super::super::frozen_pipeline::tests::assert_complete_collection_flows_to_paired_material(
            &pipeline,
        );
        if let Some(directory) = std::env::var_os("SSX_FROZEN_PIPELINE_DIFFERENTIAL_DIR") {
            let collection = Path::new(&directory).join("collection");
            fs::DirBuilder::new()
                .mode(0o700)
                .create(&collection)
                .unwrap();
            for entry in fs::read_dir(&root.0).unwrap() {
                let entry = entry.unwrap();
                assert!(entry.file_type().unwrap().is_file());
                fs::copy(entry.path(), collection.join(entry.file_name())).unwrap();
            }
        }
        let compile = |operation, arm, variant| {
            frozen_collection_selector::compile_request(
                &root.0,
                manifest_pin,
                &output.admission_sha256,
                &evidence_pin,
                frozen_collection_selector::Request {
                    operation,
                    arm,
                    variant,
                },
            )
        };
        let first_id = projected_rows[0]["operation_id"].as_str().unwrap();
        let coverage = compile(first_id, "coverage", "base").unwrap();
        let manifest: Value =
            serde_json::from_str(capture["task_input_manifest_json"].as_str().unwrap()).unwrap();
        assert_eq!(manifest["schema"], "coverage-study-input-manifest/1");
        assert_eq!(manifest["stage_uuid"], projected["stage_uuid"]);
        let research = manifest["research_tasks"].as_array().unwrap();
        let navigation = manifest["navigation_tasks"].as_array().unwrap();
        assert_eq!(research.len(), 8);
        assert_eq!(navigation.len(), 5);
        assert_eq!(
            research[0]["compiled_request_sha256"],
            coverage["request_sha256"]
        );
        assert_eq!(research[0]["candidates"], first["candidates"]);
        for (task, projected_row) in navigation.iter().zip(&projected_rows[8..]) {
            assert_eq!(task["task_id"], projected_row["operation_id"]);
            assert_eq!(task["target_candidate_id"], "n0");
            assert_eq!(task["pool_ids"], task["w0_order"]);
        }
        assert_eq!(
            coverage["selector_operation_id"],
            "research-01-base-candidate"
        );
        assert_eq!(
            coverage["snapshot_index_sha256"],
            projected["snapshot_index_sha256"]
        );
        assert_eq!(
            coverage["snapshot_sha256"],
            projected_rows[0]["snapshot_sha256"]
        );
        assert_eq!(coverage["frozen_pool_evidence_sha256"], evidence_pin);
        assert_eq!(coverage["admission_sha256"], output.admission_sha256);
        assert_eq!(
            coverage["collector_receipt_sha256"],
            projected["collector_receipt_sha256"]
        );
        // Digests from the offline Python request compiler on these same projected cards.
        assert_eq!(
            coverage["operation_input_sha256"],
            "750a5f82eeb921cd99fb3273637bf5cc24338f3160985d774453440e16a0eccf"
        );
        assert_eq!(
            coverage["request_sha256"],
            "1b4a5c8652277eb830bb2513cea113aefff45c8a85ab6cf034db00464f759963"
        );
        assert_eq!(coverage["request_bytes"], 5161);
        let body = coverage["request_json"].as_str().unwrap().as_bytes();
        assert_eq!(coverage["request_sha256"], digest(body));
        assert_eq!(coverage["request_bytes"], body.len());
        assert_eq!(coverage["provider_requests"], 0);
        assert_eq!(coverage["fresh_execution_authorized"], false);
        assert_eq!(coverage["quality_credit"], false);

        let eighth_id = projected_rows[7]["operation_id"].as_str().unwrap();
        let coverage_rotated = compile(eighth_id, "coverage", "rotate").unwrap();
        assert_eq!(
            coverage_rotated["operation_input_sha256"],
            "e55ddab85fca921622b6a0a349299433a301e87db179f1bb58fb1270d12b811f"
        );
        assert_eq!(
            coverage_rotated["request_sha256"],
            "f2168eec17c98b75fc3b5d27ae3999d6761b63b218a61c7b379d03848be05454"
        );
        assert_eq!(coverage_rotated["request_bytes"], 95144);
        let rotated = compile(eighth_id, "w0", "rotate").unwrap();
        assert_eq!(
            rotated["operation_input_sha256"],
            "192231a39d1e809c1f4ad228f835190059e3e3e5a44f08902d669947f2909b66"
        );
        assert_eq!(
            rotated["request_sha256"],
            "17a16485eb8ef2457d5fcd83e5c99b47ff8b4421f8414bc6bc946db5b0dbb7b9"
        );
        assert_eq!(rotated["request_bytes"], 47876);
        assert_eq!(rotated["selector_operation_id"], "research-08-rotate-w0");
        let rotated_ids: Vec<_> = (1..40)
            .chain(std::iter::once(0))
            .map(|id| format!("c{id}"))
            .collect();
        assert_eq!(rotated["candidate_source_ids"], json!(rotated_ids));
        let nav_id = projected_rows[8]["operation_id"].as_str().unwrap();
        let navigation = compile(nav_id, "w0", "base").unwrap();
        assert_eq!(navigation["selector_operation_id"], "navigation-01-w0");
        assert_eq!(
            navigation["operation_input_sha256"],
            "6be3634bb8403533d5a496ca17f423b0549e8e76487377db188d7353dab653c5"
        );
        assert_eq!(
            navigation["request_sha256"],
            "9640a2dd30f689ce61e0a58071e2202bbd4fe33a38139507b9c95fca5d984911"
        );
        assert_eq!(navigation["request_bytes"], 2480);
        for output in [&coverage, &coverage_rotated, &rotated, &navigation] {
            let input = output["operation_input_json"].as_str().unwrap().as_bytes();
            assert!(input.ends_with(b"\n"));
            assert_eq!(output["operation_input_sha256"], digest(input));
            let value: Value = serde_json::from_slice(input).unwrap();
            assert_eq!(value["schema"], "coverage-jev-operation-input/1");
        }
        let archive = scratch();
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&archive.0)
            .unwrap();
        let stage = archive.0.join(coverage["stage_uuid"].as_str().unwrap());
        fs::DirBuilder::new().mode(0o700).create(&stage).unwrap();
        let save_response = |request: &Value, raw: &[u8]| {
            let operation = request["selector_operation_id"].as_str().unwrap();
            let slot = stage.join(operation);
            fs::DirBuilder::new().mode(0o700).create(&slot).unwrap();
            let slot = open_output(&slot).unwrap();
            let receipt = canonical_document(&json!({
                "schema": "intent-ranking-response-archive/1",
                "stage_uuid": request["stage_uuid"],
                "operation_id": operation,
                "request_body_sha256": request["request_sha256"],
                "source_revision": request["source_revision"],
                "complete": true,
                "status": "complete",
                "http_status": 200,
                "response_body_sha256": digest(raw),
                "response_body_bytes": raw.len(),
            }))
            .unwrap();
            write_capture_file(&slot, "response.bin", raw).unwrap();
            write_capture_file(&slot, "receipt.json", &receipt).unwrap();
            digest(&receipt)
        };
        let replay = |operation, arm, receipt_pin| {
            frozen_collection_selector::replay_response(
                &root.0,
                manifest_pin,
                &output.admission_sha256,
                &evidence_pin,
                frozen_collection_selector::Request {
                    operation,
                    arm,
                    variant: "base",
                },
                &archive.0,
                receipt_pin,
            )
        };
        let coverage_pin = save_response(&coverage, b"{}");
        let invalid = replay(first_id, "coverage", &coverage_pin).await.unwrap();
        assert_eq!(invalid["reason"], "invalid_response");
        assert_eq!(
            invalid["operation_input_sha256"],
            coverage["operation_input_sha256"]
        );
        assert_eq!(invalid["frozen_pool_evidence_sha256"], evidence_pin);

        let model: Value =
            serde_json::from_str(navigation["request_json"].as_str().unwrap()).unwrap();
        let response = canonical_document(&json!({
            "model": model["model"],
            "answers": {
                "c0": { "type": "score", "score": 1 },
                "c1": { "type": "score", "score": 9 },
            },
            "usage": { "input_tokens": 123, "output_tokens": 12 },
        }))
        .unwrap();
        let navigation_pin = save_response(&navigation, &response);
        let applied = replay(nav_id, "w0", &navigation_pin).await.unwrap();
        assert_eq!(applied["status"], "applied");
        assert_eq!(applied["ordered_ids"], json!(["c1", "c0"]));
        assert_eq!(
            applied["usage"],
            json!({"input_tokens": "123", "output_tokens": "12"})
        );
        assert_eq!(applied["response_sha256"], digest(&response));
        assert_eq!(applied["provider_requests"], 0);
        assert!(replay(nav_id, "w0", &coverage_pin).await.is_err());
        assert!(compile(nav_id, "coverage", "base").is_err());
        assert!(compile("unknown", "w0", "base").is_err());
        assert!(compile(first_id, "unknown", "base").is_err());
        let receipt = root.0.join("collector-receipt.json");
        let retained = fs::read(&receipt).unwrap();
        let mut altered: Value = serde_json::from_slice(&retained).unwrap();
        altered["scope"] = json!("alt-scope");
        fs::write(&receipt, canonical_document(&altered).unwrap()).unwrap();
        assert!(
            prepare(&evidence_pin)
                .unwrap_err()
                .contains("terminal evidence changed")
        );
        assert!(
            compile(first_id, "coverage", "base")
                .unwrap_err()
                .contains("terminal evidence changed")
        );
        fs::write(receipt, retained).unwrap();
        let last_id = output.operations[12]["operation_id"].as_str().unwrap();
        let snapshot = root
            .0
            .join(format!("pool-{}.json", digest(last_id.as_bytes())));
        fs::write(snapshot, b"{}\n").unwrap();
        assert!(
            prepare(&evidence_pin)
                .unwrap_err()
                .contains("frozen collection digest mismatch")
        );
    }

    #[tokio::test]
    async fn spacing_cannot_consume_the_dispatch_reserve() {
        let remaining: StageTimeBudget = Arc::new(|| Ok(Duration::from_secs(7)));
        assert!(
            next_dispatch_window(&remaining, Duration::from_micros(7_000_001))
                .await
                .unwrap()
                .is_none()
        );
        let changed_origin: StageTimeBudget =
            Arc::new(|| Err("frozen collection clock origin mismatch"));
        assert_eq!(
            next_dispatch_window(&changed_origin, Duration::ZERO).await,
            Err("frozen collection clock origin mismatch".into())
        );
    }
}
