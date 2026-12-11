//! Verify an operator-pinned admission before replaying a disposable collection fixture.

use super::{
    acquisition_guard::StageTimeBudget,
    read_bounded,
    transport::{digest, is_digest},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;

pub(super) const ADMISSION_NAME: &str = "admission.json";

pub(super) fn admission_document(
    manifest: &Value,
    manifest_pin: &str,
    authority: &Value,
) -> Result<Value, String> {
    let mut receipt = json!({
        "schema": "coverage-frozen-collection-admission/1",
        "pool_input_mode": "frozen-pool/1",
        "stage_manifest_sha256": manifest_pin,
    });
    for key in [
        "stage",
        "stage_uuid",
        "source_revision",
        "source_closure_sha256",
        "protocol_sha256",
        "cohorts_sha256",
        "input_manifest_sha256",
        "acquisition_plan_sha256",
    ] {
        receipt[key] = manifest[key].clone();
    }
    for key in [
        "stage_clock_sha256",
        "clock_origin_sha256",
        "candidate_identity_sha256",
        "candidate_endpoint_sha256",
        "permit_sha256",
        "lease_sha256",
    ] {
        let pin = authority[key]
            .as_str()
            .filter(|pin| is_digest(pin))
            .ok_or_else(|| format!("invalid frozen replay admission pin: {key}"))?;
        receipt[key] = json!(pin);
    }
    Ok(receipt)
}

pub(super) struct AdmissionFiles<'a> {
    pub(super) descriptor: &'a Path,
    pub(super) descriptor_pin: &'a str,
    pub(super) lease_root: &'a Path,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Descriptor {
    schema: String,
    replay_index_sha256: String,
    stage_clock_sha256: String,
    permit_sha256: String,
    candidate_identity_sha256: String,
    candidate_endpoint_sha256: String,
}

pub(super) struct AdmittedReplay {
    pub(super) dispatch_window: StageTimeBudget,
    pub(super) finalization_window: StageTimeBudget,
    pub(super) witness: Value,
    pub(super) receipt: Value,
}

impl AdmissionFiles<'_> {
    pub(super) fn admit(
        self,
        manifest: &[u8],
        manifest_pin: &str,
        schedule: &Value,
        index_pin: &str,
    ) -> Result<AdmittedReplay, String> {
        if schedule["execution_profile"] != "coverage-acquisition-profile/2" {
            return Err(
                "admitted replay requires the registered continue acquisition profile".into(),
            );
        }
        let raw = read_bounded(self.descriptor, 4096)?;
        if digest(&raw) != self.descriptor_pin {
            return Err("admitted replay descriptor digest mismatch".into());
        }
        let descriptor: Descriptor =
            serde_json::from_slice(&raw).map_err(|_| "invalid admitted replay descriptor")?;
        if descriptor.schema != "slopsearx-admitted-acquisition-replay/1" {
            return Err("unsupported admitted replay descriptor".into());
        }
        if descriptor.replay_index_sha256 != index_pin {
            return Err("admitted replay index does not match the operator descriptor".into());
        }
        let directory = self
            .descriptor
            .parent()
            .ok_or("admitted replay descriptor requires a parent directory")?;
        let clock = read_bounded(&directory.join("clock.json"), 4096)?;
        let permit = read_bounded(&directory.join("permit.json"), 16_384)?;
        let manifest =
            serde_json::from_slice(manifest).map_err(|_| "invalid acquisition manifest")?;
        claim(self, descriptor, manifest_pin, &manifest, &clock, &permit)
    }
}

#[cfg(target_os = "linux")]
fn claim(
    files: AdmissionFiles<'_>,
    descriptor: Descriptor,
    manifest_pin: &str,
    manifest: &Value,
    clock: &[u8],
    permit: &[u8],
) -> Result<AdmittedReplay, String> {
    use super::coverage_collection::{CollectionAdmission, CollectionBindings};
    use std::sync::Arc;

    let field = |name: &str| {
        manifest[name]
            .as_str()
            .ok_or("missing admitted replay manifest binding")
    };
    let bindings = CollectionBindings {
        acquisition_plan_sha256: field("acquisition_plan_sha256")?,
        candidate_endpoint_sha256: &descriptor.candidate_endpoint_sha256,
        candidate_identity_sha256: &descriptor.candidate_identity_sha256,
        cohorts_sha256: field("cohorts_sha256")?,
        input_manifest_sha256: field("input_manifest_sha256")?,
        legacy_manifest_sha256: manifest_pin,
        protocol_sha256: field("protocol_sha256")?,
        source_closure_sha256: field("source_closure_sha256")?,
        source_revision: field("source_revision")?,
        stage_clock_sha256: &descriptor.stage_clock_sha256,
        stage_kind: field("stage")?,
        stage_uuid: field("stage_uuid")?,
    };
    let clock_document: Value =
        serde_json::from_slice(clock).map_err(|_| "invalid admitted replay clock")?;
    let admission = CollectionAdmission::claim(
        &bindings,
        clock,
        permit,
        &descriptor.permit_sha256,
        files.lease_root,
    )?;
    let witness = json!({
        "descriptor_sha256": files.descriptor_pin,
        "replay_index_sha256": descriptor.replay_index_sha256,
        "stage_clock_sha256": descriptor.stage_clock_sha256,
        "permit_sha256": descriptor.permit_sha256,
        "lease_sha256": admission.lease_sha256,
    });
    let mut authority = witness.clone();
    authority["clock_origin_sha256"] = clock_document["clock_origin_sha256"].clone();
    authority["candidate_identity_sha256"] = json!(descriptor.candidate_identity_sha256);
    authority["candidate_endpoint_sha256"] = json!(descriptor.candidate_endpoint_sha256);
    let receipt = admission_document(manifest, manifest_pin, &authority)?;
    let admission = Arc::new(admission);
    Ok(AdmittedReplay {
        dispatch_window: {
            let admission = Arc::clone(&admission);
            Arc::new(move || admission.dispatch_remaining())
        },
        finalization_window: Arc::new(move || admission.finalization_remaining()),
        witness,
        receipt,
    })
}

#[cfg(not(target_os = "linux"))]
fn claim(
    files: AdmissionFiles<'_>,
    descriptor: Descriptor,
    _: &str,
    _: &Value,
    _: &[u8],
    _: &[u8],
) -> Result<AdmittedReplay, String> {
    let _ = (
        files.lease_root,
        descriptor.stage_clock_sha256,
        descriptor.permit_sha256,
        descriptor.candidate_identity_sha256,
        descriptor.candidate_endpoint_sha256,
    );
    Err("admitted acquisition replay requires the Linux coordinator clock".into())
}
