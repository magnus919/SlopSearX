//! Reconstruct the registered selector's predispatch hash inventory from sealed inputs.
use super::{
    REGISTERED_SELECTOR_USAGE, capture_schedule, frozen_collection_selector, frozen_pipeline,
    late_registration, live_acquisition, offline_stage, operator_checkout,
    operator_inputs::{self, PoolInputMode, VerifiedOperatorInputs},
    private_artifacts::read_pinned_file,
    retained_pairs::private_child,
    saved_import,
    selector_stage::OperatorSelector,
    transport::digest,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::{Path, PathBuf},
};

const RECEIPT_LIMIT: usize = 16_384;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RetainedInput {
    schema: String,
    stage_uuid: String,
    source_revision: String,
    active_registration_sha256: String,
    origin: Origin,
}

#[derive(Deserialize)]
#[serde(tag = "pool_input_mode", deny_unknown_fields)]
enum Origin {
    #[serde(rename = "frozen-pool/1")]
    Frozen {
        collection_admission_sha256: String,
        collection_evidence_sha256: String,
    },
    #[serde(rename = "live-acquisition/1")]
    Live {
        acquisition_execution_sha256: String,
    },
    #[serde(rename = "saved-corpus/1")]
    Saved {
        import_permit: PathBuf,
        import_permit_sha256: String,
        import_receipt_sha256: String,
    },
}

impl RetainedInput {
    fn projection(&self, verified: &VerifiedOperatorInputs) -> Result<Value, String> {
        let dirs = &verified.checkout.directories;
        match (&self.origin, verified.pool_mode) {
            (
                Origin::Frozen {
                    collection_admission_sha256,
                    collection_evidence_sha256,
                },
                PoolInputMode::FrozenPool,
            ) => frozen_collection_selector::prepare_registered_stage(
                &private_child(&dirs["stage_inventory"], &[&self.stage_uuid, "collection"])?,
                &digest(&verified.acquisition_manifest),
                collection_admission_sha256,
                collection_evidence_sha256,
            ),
            (
                Origin::Live {
                    acquisition_execution_sha256,
                },
                PoolInputMode::LiveAcquisition,
            ) => live_acquisition::rederive_retained(
                verified,
                &private_child(&dirs["stage_inventory"], &[&self.stage_uuid, "acquisition"])?,
                acquisition_execution_sha256,
            ),
            (
                Origin::Saved {
                    import_permit,
                    import_permit_sha256,
                    import_receipt_sha256,
                },
                PoolInputMode::SavedDevelopment,
            ) => {
                private_child(
                    import_permit
                        .parent()
                        .ok_or("saved import permit parent missing")?,
                    &[],
                )?;
                let permit =
                    read_pinned_file(import_permit, import_permit_sha256, RECEIPT_LIMIT, true)?;
                let capture = private_child(&dirs["capture_receipts"], &[&self.stage_uuid])?;
                read_pinned_file(
                    &capture.join("import-receipt.json"),
                    import_receipt_sha256,
                    ssx_json::MAX_JSON_BYTES,
                    true,
                )?;
                let import = saved_import::prepare_registered(
                    verified,
                    &permit,
                    import_permit_sha256,
                    None,
                )?;
                if import.receipt_sha256 != *import_receipt_sha256 {
                    return Err("retained saved import receipt differs from independently reconstructed origin".into());
                }
                Ok(import.projection)
            }
            _ => Err("retained selector origin differs from the registered pool mode".into()),
        }
    }
}

fn options(args: &[OsString]) -> Result<BTreeMap<&str, &Path>, String> {
    const FLAGS: &[&str] = &[
        "--config",
        "--config-sha256",
        "--checkout",
        "--retained-input",
        "--retained-input-sha256",
    ];
    let (pairs, rest) = args.as_chunks::<2>();
    if !rest.is_empty() || pairs.len() != FLAGS.len() {
        return Err(REGISTERED_SELECTOR_USAGE.into());
    }
    let mut options = BTreeMap::new();
    for [flag, value] in pairs {
        let flag = flag.to_str().ok_or(REGISTERED_SELECTOR_USAGE)?;
        if !FLAGS.contains(&flag)
            || value.is_empty()
            || options.insert(flag, Path::new(value)).is_some()
        {
            return Err(REGISTERED_SELECTOR_USAGE.into());
        }
    }
    Ok(options)
}

pub(super) async fn cli(args: &[OsString]) -> Result<(), String> {
    let options = options(args)?;
    let pin = |flag: &str| options[flag].to_str().ok_or(REGISTERED_SELECTOR_USAGE);
    let verified = operator_inputs::verify(options["--config"], pin("--config-sha256")?)?;
    operator_checkout::verify_checkout_sources_with_pins(
        options["--checkout"],
        &verified.checkout.source_revision,
        &verified.checkout.paths,
        &verified.checkout.material_bytes,
        verified.pool_mode.permits_retained_rerank(),
        verified.checkout.source_pins.as_ref(),
    )
    .map_err(str::to_string)?;
    operator_inputs::verify_development_receipt(&verified)?;

    let input = options["--retained-input"];
    private_child(
        input
            .parent()
            .ok_or("retained selector input parent missing")?,
        &[],
    )?;
    let input_pin = pin("--retained-input-sha256")?;
    let raw = read_pinned_file(input, input_pin, RECEIPT_LIMIT, true)?;
    capture_schedule::validate_unique_json_keys(&raw)?;
    if serde_json::from_slice::<Value>(&raw)
        .is_ok_and(|document| document["schema"] == super::retained_evaluation::INPUT_SCHEMA)
    {
        let projection = super::retained_evaluation::derive(&verified, &raw, input_pin).await?;
        use std::io::Write as _;
        return std::io::stdout()
            .lock()
            .write_all(&frozen_pipeline::canonical_line(&projection)?)
            .map_err(|_| "retained evaluation projection output failed".into());
    }
    let retained: RetainedInput =
        serde_json::from_slice(&raw).map_err(|_| "invalid retained selector input")?;
    if retained.schema != "slopsearx-coverage-retained-selector-input/1"
        || verified.config["stage_uuid"] != retained.stage_uuid
        || verified.checkout.source_revision != retained.source_revision
    {
        return Err("retained selector input does not bind the registered stage".into());
    }
    let manifest = serde_json::from_slice(&verified.acquisition_manifest)
        .map_err(|_| "invalid registered selector acquisition manifest")?;
    offline_stage::registered_cohort(&manifest)?;
    let projection = retained.projection(&verified)?;
    let capture_manifest =
        frozen_pipeline::canonical_line(&projection["pipeline"]["capture_manifest"])?;
    if projection["pipeline"]["capture_manifest_sha256"] != digest(&capture_manifest) {
        return Err("retained selector projection capture manifest mismatch".into());
    }
    let task_manifest = projection["task_input_manifest_json"]
        .as_str()
        .ok_or("retained selector projection missing task manifest")?;
    let receipt_root = private_child(
        &verified.checkout.directories["operator_handoff"],
        &[&retained.stage_uuid, "late-registration", "responses"],
    )?;
    let registration = read_pinned_file(
        &receipt_root.join("registration-1.receipt"),
        &retained.active_registration_sha256,
        ssx_json::MAX_JSON_BYTES,
        true,
    )?;
    let active = late_registration::verify(
        &verified.artifacts["initial_registration"],
        &registration,
        &retained.active_registration_sha256,
        task_manifest.as_bytes(),
        &capture_manifest,
    )?;
    let selector = OperatorSelector::prepare(
        &projection,
        &manifest,
        active,
        &retained.active_registration_sha256,
    )?;
    frozen_pipeline::write_output(&json!({
        "schema":"slopsearx-coverage-registered-selector-derivation/1",
        "status":"derived-awaiting-independent-admission",
        "stage_uuid":retained.stage_uuid,
        "source_revision":retained.source_revision,
        "source_closure_sha256":verified.artifact_sha256["qualified_source_closure"],
        "config_sha256":verified.config_sha256,
        "retained_input_sha256":input_pin,
        "pool_input_mode":verified.pool_mode.as_str(),
        "initial_registration_sha256":verified.artifact_sha256["initial_registration"],
        "active_registration_sha256":retained.active_registration_sha256,
        "capture_manifest_sha256":digest(&capture_manifest),
        "operation_input_map":selector.approval_material(),
        "selector_dispatches":0,
        "authority_created":false,
        "quality_credit":false,
    }))
}
