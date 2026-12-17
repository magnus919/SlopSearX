//! Import independently admitted, immutable saved material for fresh development grading.
use super::{
    acquisition::valid_uuid,
    capture_schedule::validate_unique_json_keys,
    frozen_pipeline::canonical_line,
    frozen_pools::write_once,
    operator_checkout::valid_revision,
    private_artifacts::{private_directory, read_pinned_file},
    saved_package::{FileRow, PlanPin, RunnerSourcePin, verify_import_package},
    transport::{digest, is_digest},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{OsStr, OsString},
    fs::{self, DirBuilder},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
};

#[path = "saved_import_capture.rs"]
mod capture;
#[path = "saved_import_collection.rs"]
mod collection;

const JSON_LIMIT: usize = ssx_json::MAX_JSON_BYTES;
const IMPORT_SCHEMA: &str = "coverage-saved-corpus-import/1";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Stage {
    stage_uuid: String,
    packet_stage_uuid: String,
    stage_kind: String,
    source_revision: String,
    source_closure_sha256: String,
    protocol_sha256: String,
    cohorts_sha256: String,
    candidate_identity_sha256: String,
    candidate_endpoint_sha256: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Origin {
    stage_uuid: String,
    source_revision: String,
    source_closure_sha256: String,
    protocol_sha256: String,
    package_sha256: String,
    acquisition_plan_sha256: String,
    operation_runner_source_sha256: String,
    capture_producer_source_sha256: String,
    collection_receipt_inventory_sha256: String,
    frozen_pool_evidence_sha256: String,
    collector_receipt_sha256: String,
    availability_sha256: String,
    capture_manifest_sha256: String,
    capture_inventory_sha256: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Inputs {
    schema: String,
    stage: Stage,
    origin: Origin,
    protocol: PathBuf,
    cohorts: PathBuf,
    collection: PathBuf,
    capture: PathBuf,
    acquisition_plan_sidecar: Option<PathBuf>,
    operation_runner_source_sidecar: PathBuf,
}

struct Archive<'a> {
    root: &'a Path,
    files: BTreeMap<&'a str, &'a FileRow>,
}

impl<'a> Archive<'a> {
    fn new(root: &'a Path, rows: &'a [FileRow], tree: &str) -> Self {
        let files = rows
            .iter()
            .filter(|row| row.tree == tree)
            .map(|row| (row.name.as_str(), row))
            .collect();
        Self { root, files }
    }

    fn read(&self, name: &str, limit: usize) -> Result<Vec<u8>, String> {
        let row = self
            .files
            .get(name)
            .ok_or("saved archive member is absent")?;
        let bytes = read_pinned_file(&self.root.join(name), &row.sha256, limit, true)?;
        if bytes.len() as u64 != row.bytes {
            return Err("saved archive member length changed".into());
        }
        Ok(bytes)
    }

    fn json(&self, name: &str) -> Result<(Value, String), String> {
        let raw = self.read(name, JSON_LIMIT)?;
        Ok((strict_json(&raw, true)?, digest(&raw)))
    }
}

fn strict_json(raw: &[u8], canonical: bool) -> Result<Value, String> {
    validate_unique_json_keys(raw)?;
    if canonical {
        let text = std::str::from_utf8(raw).map_err(|_| "saved import JSON is not UTF-8")?;
        let expected = ssx_json::canonical_json_text(text, ssx_json::JsonProfile::Utf8Compact)
            .map_err(|error| error.to_string())?;
        if expected != raw.strip_suffix(b"\n").unwrap_or(raw) {
            return Err("saved import JSON is not canonical".into());
        }
    }
    serde_json::from_slice(raw).map_err(|error| error.to_string())
}

fn matches_fields(actual: &Value, expected: &Value, keys: &[&str]) -> bool {
    keys.iter().all(|key| {
        actual
            .get(key)
            .is_some_and(|value| expected.get(key) == Some(value))
    })
}

fn absolute_path(path: &Path) -> Result<(), String> {
    if !path.is_absolute() || !fs::canonicalize(path).is_ok_and(|absolute| absolute == path) {
        return Err("saved import requires canonical absolute input paths".into());
    }
    Ok(())
}

impl Inputs {
    fn from_registered_config(config: &Value, receipt: &Value) -> Result<Self, String> {
        let bindings = &receipt["bindings"];
        let saved = &config["saved_origin"];
        let registration = &saved["registration"];
        let paths = &config["paths"];
        if !matches_fields(
            config,
            bindings,
            &["stage_uuid", "packet_stage_uuid", "source_revision"],
        ) || config["stage_kind"] != "development"
            || registration["stage_kind"] != "development"
            || !matches_fields(
                registration,
                bindings,
                &[
                    "cohorts_sha256",
                    "candidate_identity_sha256",
                    "candidate_endpoint_sha256",
                ],
            )
            || saved["expected_package_sha256"] != bindings["origin_package_sha256"]
            || !config["forbidden_stage_uuids"]
                .as_array()
                .is_some_and(|ids| {
                    !ids.contains(&config["stage_uuid"])
                        && !ids.contains(&config["packet_stage_uuid"])
                })
        {
            return Err("saved import operator config or prior registration mismatch".into());
        }
        for (name, pin) in [
            ("qualified_source_closure", "source_closure_sha256"),
            ("candidate_identity", "candidate_identity_sha256"),
        ] {
            let path = Path::new(
                paths[name]
                    .as_str()
                    .ok_or("saved import config path missing")?,
            );
            absolute_path(path)?;
            read_pinned_file(
                path,
                bindings[pin]
                    .as_str()
                    .ok_or("saved import authority pin missing")?,
                JSON_LIMIT,
                false,
            )?;
        }
        let candidate = config["candidate_base_url"]
            .as_str()
            .ok_or("saved import endpoint missing")?;
        super::capture_authority::CandidateEndpoints::verify(
            candidate,
            bindings["candidate_endpoint_sha256"]
                .as_str()
                .ok_or("saved import endpoint pin missing")?,
        )?;
        let protocol_path = Path::new(
            paths["protocol"]
                .as_str()
                .ok_or("saved import protocol path missing")?,
        );
        absolute_path(protocol_path)?;
        let protocol = strict_json(
            &read_pinned_file(
                protocol_path,
                bindings["protocol_sha256"]
                    .as_str()
                    .ok_or("saved import protocol pin missing")?,
                JSON_LIMIT,
                false,
            )?,
            false,
        )?;
        let mut stage = bindings
            .as_object()
            .ok_or("saved import permit bindings missing")?
            .clone();
        stage.remove("origin_package_sha256");
        stage.insert("stage_kind".into(), config["stage_kind"].clone());
        serde_json::from_value(json!({
            "schema":"slopsearx-registered-saved-development-import/1",
            "stage":stage,
            "origin":{
                "stage_uuid":registration["stage_uuid"], "source_revision":registration["source_revision"],
                "source_closure_sha256":registration["source_closure_sha256"],
                "protocol_sha256":registration["protocol_sha256"],
                "package_sha256":saved["expected_package_sha256"],
                "acquisition_plan_sha256":registration["acquisition_plan_sha256"],
                "operation_runner_source_sha256":saved["operation_runner_source_sha256"],
                "capture_producer_source_sha256":protocol["saved_development_origin"]["capture_producer_source_sha256"],
                "collection_receipt_inventory_sha256":saved["expected_collection_receipt_inventory_sha256"],
                "frozen_pool_evidence_sha256":registration["evidence_sha256"],
                "collector_receipt_sha256":registration["collector_receipt_sha256"],
                "availability_sha256":registration["availability_sha256"],
                "capture_manifest_sha256":saved["expected_capture_manifest_sha256"],
                "capture_inventory_sha256":saved["expected_capture_inventory_sha256"],
            },
            "protocol":paths["protocol"], "cohorts":paths["cohorts"],
            "collection":saved["collection_directory"], "capture":saved["capture_stage_directory"],
            "acquisition_plan_sidecar":saved["acquisition_plan_sidecar"],
            "operation_runner_source_sidecar":saved["operation_runner_source_sidecar"],
        })).map_err(|error| error.to_string())
    }

    fn validate(&self, receipt: &Value) -> Result<(Value, Value), String> {
        let stage = &self.stage;
        let origin = &self.origin;
        let ids = [
            &stage.stage_uuid,
            &stage.packet_stage_uuid,
            &origin.stage_uuid,
        ];
        if self.schema != "slopsearx-registered-saved-development-import/1"
            || stage.stage_kind != "development"
            || !ids.iter().all(|id| valid_uuid(id))
            || ids.into_iter().collect::<BTreeSet<_>>().len() != 3
            || !valid_revision(&stage.source_revision)
            || !valid_revision(&origin.source_revision)
            || ![
                &stage.source_closure_sha256,
                &stage.protocol_sha256,
                &stage.cohorts_sha256,
                &stage.candidate_identity_sha256,
                &stage.candidate_endpoint_sha256,
                &origin.source_closure_sha256,
                &origin.protocol_sha256,
                &origin.package_sha256,
                &origin.acquisition_plan_sha256,
                &origin.operation_runner_source_sha256,
                &origin.capture_producer_source_sha256,
                &origin.collection_receipt_inventory_sha256,
                &origin.frozen_pool_evidence_sha256,
                &origin.collector_receipt_sha256,
                &origin.availability_sha256,
                &origin.capture_manifest_sha256,
                &origin.capture_inventory_sha256,
            ]
            .into_iter()
            .all(|pin| is_digest(pin))
        {
            return Err("saved import stage, origin identity or registration pin invalid".into());
        }
        let bindings = json!({
            "stage_uuid": stage.stage_uuid,
            "packet_stage_uuid": stage.packet_stage_uuid,
            "source_revision": stage.source_revision,
            "source_closure_sha256": stage.source_closure_sha256,
            "protocol_sha256": stage.protocol_sha256,
            "cohorts_sha256": stage.cohorts_sha256,
            "candidate_identity_sha256": stage.candidate_identity_sha256,
            "candidate_endpoint_sha256": stage.candidate_endpoint_sha256,
            "origin_package_sha256": origin.package_sha256,
        });
        if *receipt
            != json!({
                "schema": "coverage-operator-authority-receipt/1",
                "decision": "allow",
                "scope": "saved-corpus-import",
                "bindings": bindings,
            })
        {
            return Err("independent saved import permit does not match registration".into());
        }
        for path in [
            &self.protocol,
            &self.cohorts,
            &self.collection,
            &self.capture,
            &self.operation_runner_source_sidecar,
        ]
        .into_iter()
        .chain(&self.acquisition_plan_sidecar)
        {
            absolute_path(path)?;
        }
        if self.collection.starts_with(&self.capture) || self.capture.starts_with(&self.collection)
        {
            return Err("saved origin collection and capture roots overlap".into());
        }
        private_directory(&self.collection)?;
        private_directory(&self.capture)?;
        let protocol = strict_json(
            &read_pinned_file(&self.protocol, &stage.protocol_sha256, JSON_LIMIT, false)?,
            false,
        )?;
        if !matches!(
            protocol["schema"].as_str(),
            Some("coverage-first-study-protocol/3")
        ) || protocol["pool_input_mode"] != "frozen-pool/1"
            || protocol["pool_input_mode_by_stage"]
                != json!({
                    "development": "saved-corpus/1", "confirmation": "frozen-pool/1",
                })
            || protocol["inputs"]["source_artifact_reuse"] != "development-only"
            || protocol["cohorts_sha256"] != stage.cohorts_sha256
            || protocol["saved_development_origin"]
                != json!({
                    "stage_uuid": origin.stage_uuid,
                    "source_revision": origin.source_revision,
                    "package_sha256": origin.package_sha256,
                    "capture_producer_source_sha256": origin.capture_producer_source_sha256,
                    "historical_grades_reused": false,
                    "original_quality_credit": false,
                })
        {
            return Err("protocol does not register this saved development origin".into());
        }
        let cohorts = strict_json(
            &read_pinned_file(&self.cohorts, &stage.cohorts_sha256, JSON_LIMIT, false)?,
            false,
        )?;
        let mut development = cohorts["stages"]
            .as_array()
            .ok_or("registered cohorts have no stages")?
            .iter()
            .filter(|row| row["stage"] == "development");
        let stage_cohorts = development.next().ok_or("development cohort is absent")?;
        if development.next().is_some() {
            return Err("development cohort is ambiguous".into());
        }
        Ok((bindings, stage_cohorts.clone()))
    }
}

fn import(
    inputs: &Inputs,
    receipt: &Value,
    receipt_pin: &str,
) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let (bindings, stage_cohorts) = inputs.validate(receipt)?;
    let origin = &inputs.origin;
    let rows = verify_import_package(
        &inputs.collection,
        &inputs.capture,
        &origin.package_sha256,
        PlanPin {
            sha256: &origin.acquisition_plan_sha256,
            sidecar: inputs.acquisition_plan_sidecar.as_deref(),
        },
        RunnerSourcePin {
            sha256: &origin.operation_runner_source_sha256,
            sidecar: &inputs.operation_runner_source_sidecar,
        },
    )?;
    let collection = collection::verify(
        &Archive::new(&inputs.collection, &rows, "collection"),
        inputs,
        &stage_cohorts,
    )?;
    let captured = capture::verify(
        &Archive::new(&inputs.capture, &rows, "capture"),
        inputs,
        &collection.pipeline["capture_manifest"],
    )?;
    let mut pipeline = collection.pipeline;
    let mut manifest = pipeline["capture_manifest"].clone();
    for key in ["stage_uuid", "source_revision", "protocol_sha256"] {
        manifest[key] = bindings[key].clone();
    }
    let manifest_bytes = canonical_line(&manifest)?;
    let manifest_pin = digest(&manifest_bytes);
    pipeline["stage_uuid"] = bindings["stage_uuid"].clone();
    pipeline["capture_manifest"] = manifest;
    pipeline["capture_manifest_sha256"] = json!(manifest_pin);
    pipeline["saved_origin"] = json!({
        "schema": "coverage-saved-corpus-origin-reference/1",
        "stage_uuid": origin.stage_uuid,
        "source_revision": origin.source_revision,
        "pool_manifest_sha256": collection.manifest_pin,
        "pool_snapshot_index_sha256": collection.index_pin,
        "source_manifest_sha256": origin.capture_manifest_sha256,
        "capture_inventory_sha256": origin.capture_inventory_sha256,
    });
    let mut receipt = bindings;
    let extra = json!({
        "schema": IMPORT_SCHEMA, "status": "verified-for-fresh-grading",
        "stage_kind": inputs.stage.stage_kind,
        "origin_stage_uuid": origin.stage_uuid, "origin_source_revision": origin.source_revision,
        "origin_pool_manifest_sha256": collection.manifest_pin,
        "origin_pool_snapshot_index_sha256": collection.index_pin,
        "origin_collection_receipt_sha256": origin.collector_receipt_sha256,
        "origin_capture_manifest_sha256": origin.capture_manifest_sha256,
        "origin_capture_inventory_sha256": origin.capture_inventory_sha256,
        "derived_capture_manifest_sha256": manifest_pin,
        "import_authority_receipt_sha256": receipt_pin,
        "research_task_ids": collection.research_ids,
        "navigation_target_ids": collection.navigation_ids,
        "source_rows": captured.rows.len(), "captured_contexts": captured.contexts.len(),
        "source_failures": captured.failed,
        "historical_search_calls": collection.search_calls,
        "historical_capture_calls": captured.attempts + 1,
        "historical_scrape_calls": captured.attempts, "historical_health_calls": 1,
        "current_search_calls": 0, "current_capture_calls": 0,
        "quality_credit": false,
    });
    receipt
        .as_object_mut()
        .ok_or("invalid saved import bindings")?
        .extend(
            extra
                .as_object()
                .ok_or("invalid saved import evidence")?
                .clone(),
        );
    let receipt_bytes = canonical_line(&receipt)?;
    let import_pin = digest(&receipt_bytes);
    let inventory = json!({
        "schema": "coverage-saved-source-capture-inventory/1",
        "stage_uuid": inputs.stage.stage_uuid, "source_revision": inputs.stage.source_revision,
        "source_manifest_sha256": manifest_pin, "protocol_sha256": inputs.stage.protocol_sha256,
        "cohorts_sha256": inputs.stage.cohorts_sha256, "status": captured.status,
        "owned_http_calls": 0, "health_calls": 0, "scrape_calls": 0, "quality_credit": false,
        "capture_origin": "saved-corpus-import/1", "origin_stage_uuid": origin.stage_uuid,
        "origin_inventory_sha256": origin.capture_inventory_sha256, "import_receipt_sha256": import_pin,
        "source_count": captured.rows.len(), "captured_count": captured.contexts.len(),
        "failed_count": captured.failed, "unattempted_count": captured.rows.len() - captured.attempts,
        "sources": captured.rows,
    });
    let inventory_bytes = canonical_line(&inventory)?;
    let reference = json!({
        "schema": "coverage-saved-corpus-import-reference/1",
        "stage_uuid": inputs.stage.stage_uuid, "origin_stage_uuid": origin.stage_uuid,
        "origin_package_sha256": origin.package_sha256, "import_receipt_sha256": import_pin,
        "capture_manifest_sha256": manifest_pin, "capture_inventory_sha256": digest(&inventory_bytes),
        "source_rows": captured.attempts, "captured_contexts": captured.contexts.len(),
        "failed_contexts": captured.failed, "current_search_calls": 0, "current_capture_calls": 0,
    });
    let mut files = captured.contexts;
    files.extend([
        ("capture-manifest.json".into(), manifest_bytes),
        ("capture-inventory.json".into(), inventory_bytes),
        ("pipeline-inputs.json".into(), canonical_line(&pipeline)?),
        (
            "import-reference.json".into(),
            super::intent_replay::canonical(&reference)?,
        ),
        ("import-receipt.json".into(), receipt_bytes),
    ]);
    Ok(files)
}

pub(super) fn cli(args: &[OsString]) -> Result<(), String> {
    let [
        inputs_flag,
        input_path,
        input_pin_flag,
        input_pin,
        permit_flag,
        permit_path,
        permit_pin_flag,
        permit_pin,
        output_flag,
        output_path,
    ] = args
    else {
        return Err(super::USAGE.into());
    };
    if [
        inputs_flag,
        input_pin_flag,
        permit_flag,
        permit_pin_flag,
        output_flag,
    ] != [
        OsStr::new("--inputs"),
        OsStr::new("--inputs-sha256"),
        OsStr::new("--authority-receipt"),
        OsStr::new("--authority-receipt-sha256"),
        OsStr::new("--output-directory"),
    ] {
        return Err(super::USAGE.into());
    }
    let input_path = Path::new(input_path);
    let permit_path = Path::new(permit_path);
    absolute_path(input_path)?;
    absolute_path(permit_path)?;
    let input_pin = input_pin
        .to_str()
        .ok_or("invalid saved import descriptor pin")?;
    let permit_pin = permit_pin
        .to_str()
        .ok_or("invalid saved import permit pin")?;
    let input = strict_json(
        &read_pinned_file(input_path, input_pin, JSON_LIMIT, true)?,
        false,
    )?;
    let permit_raw = read_pinned_file(permit_path, permit_pin, 16_384, true)?;
    let permit = strict_json(&permit_raw, true)?;
    if super::intent_replay::canonical(&permit)? != permit_raw {
        return Err("saved import authority receipt must use the issuer encoding".into());
    }
    let input = if input["schema"] == "coverage-operator-stage-config/1" {
        Inputs::from_registered_config(&input, &permit)?
    } else {
        serde_json::from_value(input).map_err(|error| error.to_string())?
    };
    let output = Path::new(output_path);
    let parent = output.parent().ok_or("saved import output has no parent")?;
    absolute_path(parent)?;
    private_directory(parent)?;
    if output.file_name().is_none()
        || output.symlink_metadata().is_ok()
        || [&input.collection, &input.capture]
            .into_iter()
            .any(|root| output.starts_with(root))
    {
        return Err("saved import requires a fresh directory outside input custody".into());
    }
    let files = import(&input, &permit, permit_pin)?;
    DirBuilder::new()
        .mode(0o700)
        .create(output)
        .map_err(|error| error.to_string())?;
    for (name, bytes) in &files {
        if name != "import-reference.json" {
            write_once(&output.join(name), bytes)?;
        }
    }
    write_once(
        &output.join("import-reference.json"),
        &files["import-reference.json"],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_development_refuses_confirmation_self_origin_and_other_receipts() {
        let origin_id = "00000000-0000-0000-0000-000000000111";
        let stage_id = "00000000-0000-0000-0000-000000000222";
        let packet_id = "00000000-0000-0000-0000-000000000333";
        let pin = "a".repeat(64);
        let revision = "b".repeat(40);
        let mut inputs: Inputs = serde_json::from_value(json!({
            "schema":"slopsearx-registered-saved-development-import/1",
            "stage":{
                "stage_uuid":stage_id, "packet_stage_uuid":packet_id, "stage_kind":"development",
                "source_revision":revision, "source_closure_sha256":pin, "protocol_sha256":pin,
                "cohorts_sha256":pin, "candidate_identity_sha256":pin, "candidate_endpoint_sha256":pin,
            },
            "origin":{
                "stage_uuid":origin_id, "source_revision":revision, "source_closure_sha256":pin,
                "protocol_sha256":pin, "package_sha256":pin, "acquisition_plan_sha256":pin,
                "operation_runner_source_sha256":pin, "capture_producer_source_sha256":pin,
                "collection_receipt_inventory_sha256":pin, "frozen_pool_evidence_sha256":pin,
                "collector_receipt_sha256":pin, "availability_sha256":pin,
                "capture_manifest_sha256":pin, "capture_inventory_sha256":pin,
            },
            "protocol":"unavailable", "cohorts":"unavailable", "collection":"unavailable",
            "capture":"unavailable", "operation_runner_source_sidecar":"unavailable",
        })).unwrap();
        let mut permit = json!({
            "schema":"coverage-operator-authority-receipt/1", "decision":"allow", "scope":"saved-corpus-import",
            "bindings":{
                "stage_uuid":stage_id, "packet_stage_uuid":packet_id, "source_revision":revision,
                "source_closure_sha256":pin, "protocol_sha256":pin, "cohorts_sha256":pin,
                "candidate_identity_sha256":pin, "candidate_endpoint_sha256":pin, "origin_package_sha256":pin,
            },
        });
        assert_eq!(
            inputs.validate(&permit).unwrap_err(),
            "saved import requires canonical absolute input paths"
        );
        permit["bindings"]["origin_package_sha256"] = json!("c".repeat(64));
        assert_eq!(
            inputs.validate(&permit).unwrap_err(),
            "independent saved import permit does not match registration"
        );
        inputs.stage.stage_kind = "confirmation".into();
        assert_eq!(
            inputs.validate(&permit).unwrap_err(),
            "saved import stage, origin identity or registration pin invalid"
        );
        inputs.stage.stage_kind = "development".into();
        inputs.stage.stage_uuid = origin_id.into();
        assert_eq!(
            inputs.validate(&permit).unwrap_err(),
            "saved import stage, origin identity or registration pin invalid"
        );
    }
}
