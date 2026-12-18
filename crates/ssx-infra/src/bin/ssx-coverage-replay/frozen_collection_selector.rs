//! Project selector inputs from the operator's pinned native collection.
use super::{
    acquisition, coverage_request, coverage_response, frozen_collection_receipts,
    frozen_pipeline::{Pipeline, capture_url},
    frozen_pools::{availability_document, availability_row},
    frozen_request_ledger::{canonical_body, read},
    selector_inputs::{project_cards, project_research},
    transport::digest,
    w0_request, w0_response,
};
use nix::dir::Dir;
use serde_json::{Value, json};
use ssx_application::normalise_url;
use ssx_json::{JsonProfile, canonical_json_text};
use std::{collections::BTreeSet, io::Write, path::Path};

const LIMIT: u64 = ssx_json::MAX_JSON_BYTES as u64;

fn read_json(dir: &Dir, name: &str, pin: &Value) -> Result<(Value, usize), String> {
    let raw = read(dir, name, LIMIT)?;
    if pin.as_str() != Some(digest(&raw).as_str()) {
        return Err(format!("{name}: frozen collection digest mismatch"));
    }
    canonical_body(&raw)?;
    let value = serde_json::from_slice(&raw).map_err(|_| format!("{name}: invalid JSON"))?;
    Ok((value, raw.len()))
}

fn verify_snapshot(
    dir: &Dir,
    row: &Value,
    plan: &Value,
    scheduled: &Value,
    manifest: &Value,
    manifest_pin: &str,
) -> Result<Value, String> {
    let id = scheduled["operation_id"]
        .as_str()
        .ok_or("missing scheduled operation ID")?;
    let filename = format!("pool-{}.json", digest(id.as_bytes()));
    if row["file"] != filename
        || row["operation_id"] != id
        || row["kind"] != scheduled["kind"]
        || row["pool_status"] != "complete"
    {
        return Err("frozen collection pool identity mismatch".into());
    }
    let (pool, length) = read_json(dir, &filename, &row["sha256"])?;
    if row["bytes"] != length
        || pool["schema"] != "coverage-native-pool-snapshot/2"
        || pool["stage_manifest_sha256"] != manifest_pin
        || pool["task_plan"] != *plan
        || [
            "stage",
            "stage_uuid",
            "source_revision",
            "source_closure_sha256",
            "protocol_sha256",
            "cohorts_sha256",
            "input_manifest_sha256",
            "acquisition_plan_sha256",
            "execution_profile",
        ]
        .into_iter()
        .any(|key| pool[key] != manifest[key])
    {
        return Err("frozen collection pool source binding mismatch".into());
    }
    let operation = &pool["operation"];
    if [
        "operation_id",
        "kind",
        "query",
        "engines",
        "band",
        "target_url",
    ]
    .into_iter()
    .any(|key| operation[key] != scheduled[key])
        || operation["status"] != row["acquisition_status"]
        || !matches!(
            operation["status"].as_str(),
            Some("complete" | "inconclusive")
        )
    {
        return Err("frozen collection operation binding mismatch".into());
    }
    Ok(pool)
}

pub(super) fn project(pool: &Value, row: &Value, scheduled: &Value) -> Result<Value, String> {
    let operation = &pool["operation"];
    let response = &operation["canonical_response"];
    if response["ranking_explanation"] != "tier_then_cross_engine_presence" {
        return Err("frozen collection native ranking is unverified".into());
    }
    let results = response["results"]
        .as_array()
        .filter(|results| (1..=80).contains(&results.len()))
        .ok_or("frozen collection has no eligible results")?;
    let cards = project_cards(results)?;
    let order: Vec<_> = cards.iter().map(|card| &card.id).collect();
    if row["card_count"] != results.len()
        || operation["pool_count"] != results.len()
        || response["query"] != scheduled["query"]
        || response["scope"] != operation["scope"]
        || response["scope"]["selected_engines"] != scheduled["engines"]
        || pool["native_order"] != json!(order)
    {
        return Err("frozen collection result count, scope or native order mismatch".into());
    }
    let mut input = json!({
        "query": scheduled["query"],
        "incumbent_order": order,
        "candidates": cards,
    });
    match scheduled["kind"].as_str() {
        Some("research") => {
            let in_band = match scheduled["band"].as_str() {
                Some("research_le_40") => (1..=40).contains(&results.len()),
                Some("research_41_80") => (41..=80).contains(&results.len()),
                _ => false,
            };
            if !in_band || operation["band_valid"] != true {
                return Err(
                    "frozen collection research pool is outside its registered band".into(),
                );
            }
            project_research(&pool["task_plan"], &mut input)?;
        }
        Some("navigation") => {
            let rank_one = results[0]["url"].as_str().ok_or("missing rank-one URL")?;
            let target = scheduled["target_url"]
                .as_str()
                .ok_or("missing registered target URL")?;
            if operation["target_found_at_rank1"] != true
                || normalise_url(rank_one) != normalise_url(target)
            {
                return Err("frozen collection navigation target is not rank one".into());
            }
        }
        _ => return Err("invalid frozen collection operation kind".into()),
    }
    Ok(input)
}

pub(super) fn capture_bindings(pool: &Value) -> Result<Vec<Value>, String> {
    let results = pool["operation"]["canonical_response"]["results"]
        .as_array()
        .ok_or("missing verified capture results")?;
    results
        .iter()
        .enumerate()
        .map(|(index, result)| {
            let url = result["url"]
                .as_str()
                .and_then(capture_url)
                .ok_or("invalid public capture URL")?;
            if result["position"].as_u64() != Some(index as u64 + 1)
                || ["title", "content", "engine"]
                    .into_iter()
                    .any(|field| !result[field].is_string())
            {
                return Err("invalid native capture result fields or rank".into());
            }
            let mut metadata = canonical_json_text(&result.to_string(), JsonProfile::Utf8Compact)
                .map_err(|error| error.to_string())?;
            metadata.push(b'\n');
            Ok(json!({
                "card_id": format!("c{index}"),
                "canonical_public_url": url,
                "snapshot_metadata_sha256": digest(&metadata),
            }))
        })
        .collect()
}

pub(super) fn navigation_task_input(pool: &Value, scheduled: &Value) -> Result<Value, String> {
    let target = scheduled["target_url"]
        .as_str()
        .and_then(capture_url)
        .ok_or("invalid registered navigation target URL")?;
    let results = pool["operation"]["canonical_response"]["results"]
        .as_array()
        .ok_or("missing verified navigation results")?;
    let mut matches = 0;
    let mut pool_ids = Vec::with_capacity(results.len());
    for (index, result) in results.iter().enumerate() {
        let canonical = result["url"]
            .as_str()
            .and_then(capture_url)
            .ok_or("invalid navigation result URL")?;
        if canonical == target {
            if index != 0 {
                return Err("registered navigation target is duplicated or not rank one".into());
            }
            matches += 1;
        }
        pool_ids.push(format!("n{index}"));
    }
    if matches != 1 {
        return Err("registered navigation target was not acquired".into());
    }
    Ok(json!({
        "task_id": scheduled["operation_id"],
        "query": scheduled["query"],
        "target_candidate_id": "n0",
        "pool_ids": pool_ids,
        "w0_order": pool_ids,
    }))
}

#[derive(Default)]
pub(super) struct RegisteredSelectorMaterial {
    operations: Vec<Value>,
    research: Vec<Value>,
    navigation: Vec<Value>,
}

impl RegisteredSelectorMaterial {
    pub(super) fn push(
        &mut self,
        pool: &Value,
        scheduled: &Value,
        input: &Value,
        snapshot_pin: &Value,
    ) -> Result<(), String> {
        if scheduled["kind"] == "research" {
            self.research.push(json!({
                "task_id": scheduled["operation_id"],
                "query": input["query"],
                "purpose": input["purpose"],
                "facets": input["facets"],
                "candidates": input["candidates"],
                "incumbent_order": input["incumbent_order"],
                "compiled_request_sha256": coverage_request::request_sha256(input)?,
            }));
        } else {
            self.navigation
                .push(navigation_task_input(pool, scheduled)?);
        }
        self.operations.push(json!({
            "operation_id": scheduled["operation_id"],
            "kind": scheduled["kind"],
            "snapshot_sha256": snapshot_pin,
            "status": pool["operation"]["status"],
            "pool_status": "complete",
            "selector_input": input,
        }));
        Ok(())
    }

    pub(super) fn task_manifest(&self, stage: &Value) -> Value {
        json!({
            "schema": "coverage-study-input-manifest/1",
            "stage_uuid": stage,
            "research_tasks": self.research,
            "navigation_tasks": self.navigation,
        })
    }

    pub(super) fn finish(
        self,
        pipeline: Value,
        acquisition_pin: &str,
        snapshot_pin: &str,
        origin: Value,
    ) -> Result<Value, String> {
        let manifest = self.task_manifest(&pipeline["stage_uuid"]);
        let tasks = super::intent_replay::canonical(&manifest)?;
        Ok(json!({
            "schema": "slopsearx-coverage-collected-selector-inputs/1",
            "stage_uuid": pipeline["stage_uuid"],
            "source_revision": pipeline["capture_manifest"]["source_revision"],
            "stage_manifest_sha256": acquisition_pin,
            "snapshot_index_sha256": snapshot_pin,
            "origin": origin,
            "status": "complete",
            "operations": self.operations,
            "task_input_manifest_json": String::from_utf8(tasks)
                .map_err(|_| "invalid canonical task manifest UTF-8")?,
            "pipeline": pipeline,
            "provider_requests": 0,
            "fresh_execution_authorized": false,
            "quality_credit": false,
        }))
    }
}

fn checked_availability(pool: &Value, scheduled: &Value) -> Result<Value, String> {
    let row = availability_row(&pool["operation"])?;
    let engines = row["engines"].as_array().ok_or("missing engine outcomes")?;
    let expected = scheduled["engines"]
        .as_array()
        .ok_or("missing scheduled engines")?;
    let members: BTreeSet<_> = engines
        .iter()
        .filter_map(|row| row["engine"].as_str())
        .collect();
    if members.len() != engines.len()
        || expected.len() != members.len()
        || !expected
            .iter()
            .all(|engine| engine.as_str().is_some_and(|name| members.contains(name)))
        || engines.iter().any(|item| {
            serde_json::from_value::<ssx_domain::EngineStatus>(item["status"].clone()).is_err()
        })
    {
        return Err("frozen collection engine outcome scope or status mismatch".into());
    }
    Ok(row)
}

pub(super) fn prepare(
    root: &Path,
    manifest_pin: &str,
    admission_pin: &str,
    evidence_pin: &str,
) -> Result<Value, String> {
    prepare_collection(root, manifest_pin, admission_pin, evidence_pin, false)
}

pub(super) fn prepare_collection(
    root: &Path,
    manifest_pin: &str,
    admission_pin: &str,
    evidence_pin: &str,
    include_registration_material: bool,
) -> Result<Value, String> {
    prepare_collection_output(
        root,
        manifest_pin,
        admission_pin,
        evidence_pin,
        include_registration_material,
        None,
    )
}

pub(super) fn prepare_pipeline(
    root: &Path,
    manifest_pin: &str,
    admission_pin: &str,
    evidence_pin: &str,
) -> Result<Value, String> {
    let mut projected = prepare_collection_output(
        root,
        manifest_pin,
        admission_pin,
        evidence_pin,
        true,
        Some(Pipeline::default()),
    )?;
    Ok(projected["pipeline"].take())
}

pub(super) fn prepare_registered_stage(
    root: &Path,
    manifest_pin: &str,
    admission_pin: &str,
    evidence_pin: &str,
) -> Result<Value, String> {
    let mut prepared = prepare_collection_output(
        root,
        manifest_pin,
        admission_pin,
        evidence_pin,
        true,
        Some(Pipeline::default()),
    )?;
    // The pipeline has consumed the capture metadata. The registered request
    // compiler accepts the same closed selector input as prepare().
    for row in prepared["operations"]
        .as_array_mut()
        .expect("prepared operation inventory")
    {
        if let Some(input) = row["selector_input"].as_object_mut() {
            input.remove("capture_bindings");
        }
    }
    Ok(prepared)
}

fn prepare_collection_output(
    root: &Path,
    manifest_pin: &str,
    admission_pin: &str,
    evidence_pin: &str,
    include_registration_material: bool,
    mut pipeline: Option<Pipeline>,
) -> Result<Value, String> {
    let (dir, evidence) = frozen_collection_receipts::verify_complete(
        root,
        manifest_pin,
        admission_pin,
        evidence_pin,
    )?;
    let snapshot_pin = &evidence["pool_snapshot_index_sha256"];
    let (index, _) = read_json(&dir, "frozen-pool-index.json", snapshot_pin)?;
    let (availability, _) = read_json(
        &dir,
        "engine-availability.json",
        &evidence["availability_sha256"],
    )?;
    let manifest_raw = read(&dir, "acquisition-manifest.json", LIMIT)?;
    let plan_raw = read(&dir, "acquisition-plan.json", LIMIT)?;
    let schedule = acquisition::prepare(&manifest_raw, manifest_pin, &plan_raw)?;
    if schedule["execution_profile"] != "coverage-acquisition-profile/2" {
        return Err("unsupported native frozen collection execution profile".into());
    }
    let manifest: Value =
        serde_json::from_slice(&manifest_raw).map_err(|_| "invalid acquisition manifest")?;
    let tasks = manifest["research_cases"]
        .as_array()
        .ok_or("missing research tasks")?;
    let targets = manifest["navigation_targets"]
        .as_array()
        .ok_or("missing navigation targets")?;
    let operations = schedule["operations"]
        .as_array()
        .ok_or("missing scheduled operations")?;
    let rows = index["operations"]
        .as_array()
        .filter(|rows| rows.len() == operations.len())
        .ok_or("frozen collection snapshot inventory mismatch")?;
    if rows.len() != tasks.len() + targets.len() {
        return Err("frozen collection schedule and task inventory mismatch".into());
    }
    let mut outputs = Vec::with_capacity(rows.len());
    let mut observed = Vec::with_capacity(rows.len());
    let mut research_tasks = Vec::with_capacity(tasks.len());
    let mut navigation_tasks = Vec::with_capacity(targets.len());
    for ((row, scheduled), plan) in rows.iter().zip(operations).zip(tasks.iter().chain(targets)) {
        let pool = verify_snapshot(&dir, row, plan, scheduled, &manifest, manifest_pin)?;
        let mut input = project(&pool, row, scheduled)?;
        if include_registration_material {
            if scheduled["kind"] == "research" {
                research_tasks.push(json!({
                    "task_id": scheduled["operation_id"],
                    "query": input["query"],
                    "purpose": input["purpose"],
                    "facets": input["facets"],
                    "candidates": input["candidates"],
                    "incumbent_order": input["incumbent_order"],
                    "compiled_request_sha256": coverage_request::request_sha256(&input)?,
                }));
                input["capture_bindings"] = json!(capture_bindings(&pool)?);
                if let Some(pipeline) = pipeline.as_mut() {
                    pipeline.add(plan, &pool, &input)?;
                }
            } else {
                navigation_tasks.push(navigation_task_input(&pool, scheduled)?);
            }
        }
        observed.push(checked_availability(&pool, scheduled)?);
        outputs.push(json!({
            "operation_id": row["operation_id"],
            "kind": row["kind"],
            "snapshot_sha256": row["sha256"],
            "status": row["acquisition_status"],
            "pool_status": row["pool_status"],
            "selector_input": input,
        }));
    }
    if availability != availability_document(&schedule["stage_uuid"], observed) {
        return Err("frozen collection availability does not match snapshots".into());
    }
    let mut output = json!({
        "schema": "slopsearx-coverage-collected-selector-inputs/1",
        "stage_uuid": schedule["stage_uuid"],
        "source_revision": schedule["source_revision"],
        "stage_manifest_sha256": manifest_pin,
        "acquisition_plan_sha256": schedule["acquisition_plan_sha256"],
        "snapshot_index_sha256": snapshot_pin,
        "collector_receipt_sha256": evidence["collector_receipt_sha256"],
        "frozen_pool_evidence_sha256": evidence_pin,
        "status": "complete",
        "operations": outputs,
        "provider_requests": 0,
        "fresh_execution_authorized": false,
        "quality_credit": false,
    });
    if include_registration_material {
        let manifest = json!({
            "schema": "coverage-study-input-manifest/1",
            "stage_uuid": schedule["stage_uuid"],
            "research_tasks": research_tasks,
            "navigation_tasks": navigation_tasks,
        });
        let raw = canonical_json_text(&manifest.to_string(), JsonProfile::Utf8Compact)
            .map_err(|error| error.to_string())?;
        output["task_input_manifest_json"] =
            json!(String::from_utf8(raw).map_err(|_| "invalid canonical task manifest UTF-8")?);
    }
    if let Some(pipeline) = pipeline {
        output["pipeline"] = pipeline.finish(&manifest, admission_pin, &output, &evidence)?;
        for (field, filename, pin) in [
            (
                "retained_collection_evidence_json",
                "frozen-pool-evidence.json",
                evidence_pin,
            ),
            (
                "retained_collection_receipt_json",
                "collector-receipt.json",
                evidence["collector_receipt_sha256"]
                    .as_str()
                    .ok_or("collector receipt pin missing")?,
            ),
        ] {
            let bytes = read(&dir, filename, LIMIT)?;
            if digest(&bytes) != pin {
                return Err(
                    "retained collection terminal artifact changed during projection".into(),
                );
            }
            output[field] = json!(
                String::from_utf8(bytes)
                    .map_err(|_| "retained collection artifact is not UTF-8")?
            );
        }
    }
    Ok(output)
}

pub(super) struct Request<'a> {
    pub operation: &'a str,
    pub arm: &'a str,
    pub variant: &'a str,
}

pub(super) fn compile_request(
    root: &Path,
    manifest_pin: &str,
    admission_pin: &str,
    evidence_pin: &str,
    request: Request<'_>,
) -> Result<Value, String> {
    let inputs = prepare(root, manifest_pin, admission_pin, evidence_pin)?;
    let index_pin = inputs["snapshot_index_sha256"]
        .as_str()
        .ok_or("missing verified snapshot index pin")?;
    let (mut output, selector_id, input_bytes) = match request.arm {
        "coverage" => {
            let (receipt, _, selector_id, input_bytes) =
                coverage_request::prepare_inputs_with_material(
                    &inputs,
                    index_pin,
                    request.operation,
                    request.variant,
                )?;
            (receipt, json!(selector_id), input_bytes)
        }
        "w0" => {
            let (receipt, input_bytes) = w0_request::prepare_inputs_with_material(
                &inputs,
                index_pin,
                request.operation,
                request.variant,
            )?;
            let selector_id = receipt["operation_id"].clone();
            (receipt, selector_id, input_bytes)
        }
        _ => return Err("selector arm must be coverage or w0".into()),
    };
    output["selector_operation_id"] = selector_id;
    output["collected_response_replay"] = json!(true);
    output["operation_input_json"] = json!(
        String::from_utf8(input_bytes).map_err(|_| "invalid canonical operation input UTF-8")?
    );
    output["stage_manifest_sha256"] = json!(manifest_pin);
    output["admission_sha256"] = json!(admission_pin);
    output["collector_receipt_sha256"] = inputs["collector_receipt_sha256"].clone();
    output["frozen_pool_evidence_sha256"] = json!(evidence_pin);
    Ok(output)
}

pub(super) async fn replay_response(
    root: &Path,
    manifest_pin: &str,
    admission_pin: &str,
    evidence_pin: &str,
    request: Request<'_>,
    archive: &Path,
    receipt_pin: &str,
) -> Result<Value, String> {
    let inputs = prepare(root, manifest_pin, admission_pin, evidence_pin)?;
    let index_pin = inputs["snapshot_index_sha256"]
        .as_str()
        .ok_or("missing verified snapshot index pin")?;
    let mut output = match request.arm {
        "coverage" => {
            let (receipt, input, selector_id, _) = coverage_request::prepare_inputs_with_material(
                &inputs,
                index_pin,
                request.operation,
                request.variant,
            )?;
            let raw = coverage_response::replay(
                (receipt, input, selector_id),
                request.variant,
                archive,
                receipt_pin,
            )?;
            serde_json::from_slice(&raw).map_err(|_| "invalid coverage response replay output")?
        }
        "w0" => {
            let prepared = w0_request::prepare_inputs_for_replay(
                &inputs,
                index_pin,
                request.operation,
                request.variant,
            )?;
            w0_response::replay(
                &prepared.receipt,
                &prepared.source_pool_ids,
                request.variant,
                archive,
                receipt_pin,
            )
            .await?
        }
        _ => return Err("selector arm must be coverage or w0".into()),
    };
    output["stage_manifest_sha256"] = json!(manifest_pin);
    output["admission_sha256"] = json!(admission_pin);
    output["collector_receipt_sha256"] = inputs["collector_receipt_sha256"].clone();
    output["frozen_pool_evidence_sha256"] = json!(evidence_pin);
    Ok(output)
}

pub(super) fn cli(
    root: &Path,
    manifest_pin: &str,
    admission_pin: &str,
    evidence_pin: &str,
) -> Result<(), String> {
    let output = prepare_collection(root, manifest_pin, admission_pin, evidence_pin, true)?;
    std::io::stdout()
        .lock()
        .write_all(&super::frozen_pools::document(&output)?)
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_bindings_keep_python_digest_profile_and_public_url_identity() {
        let result = json!({
            "url": "https://Example.invalid:443/a?z=1&utm_source=tag&a=%7E&z=2#note",
            "position": 1,
            "title": "Étude",
            "content": "Retained excerpt",
            "engine": "github",
            "score": 0.000_000_1,
            "media": {"media_type": "image"},
        });
        let mut pool = json!({"operation": {"canonical_response": {"results": [result]}}});
        let bindings = capture_bindings(&pool).unwrap();
        assert_eq!(bindings[0]["card_id"], "c0");
        assert_eq!(
            bindings[0]["canonical_public_url"],
            "https://Example.invalid:443/a?z=1&z=2&a=~#note"
        );
        assert_eq!(
            bindings[0]["snapshot_metadata_sha256"],
            "fa94dbfb2658a47c08d7500353051c31cb719627e84cc855eb7c4ed22b965cc1"
        );
        for url in [
            "https://user@example.invalid/a",
            "https://example.invalid:65536/a",
            "https://:443/a",
            "ftp://example.invalid/a",
        ] {
            pool["operation"]["canonical_response"]["results"][0]["url"] = json!(url);
            assert!(capture_bindings(&pool).is_err(), "{url}");
        }
    }

    #[test]
    fn collected_selector_requires_native_ranking_explanation() {
        let scheduled = json!({"query": "q", "kind": "navigation",
            "engines": ["github"], "target_url": "https://github.com/example/target"});
        let row = json!({"card_count": 1});
        let mut pool = json!({
            "native_order": ["c0"],
            "operation": {
                "pool_count": 1,
                "target_found_at_rank1": true,
                "scope": {"selected_engines": ["github"]},
                "canonical_response": {
                    "query": "q",
                    "scope": {"selected_engines": ["github"]},
                    "ranking_explanation": "tier_then_cross_engine_presence",
                    "results": [{"url": "https://github.com/example/target", "title": "Target", "content": ""}],
                },
            },
        });
        assert!(project(&pool, &row, &scheduled).is_ok());
        pool["operation"]["canonical_response"]["ranking_explanation"] = json!("different_ranking");
        assert_eq!(
            project(&pool, &row, &scheduled).unwrap_err(),
            "frozen collection native ranking is unverified"
        );
    }
}
