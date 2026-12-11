//! Verify a frozen offline replay and project its ranked selector cards.
use super::{
    acquisition, acquisition_archive,
    acquisition_authority::{ADMISSION_NAME, admission_document},
    frozen_pools::{
        AVAILABILITY_NAME, INDEX_NAME, INDEX_SCHEMA, MAX_SNAPSHOT_BYTES, POOL_SCHEMA,
        availability_document, availability_row, document, operation_filename, pool_status,
    },
    read_bounded,
    transport::{digest, is_digest},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use ssx_application::{normalise_url, rerank};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::{collections::BTreeSet, fs, io::Write, path::Path};

pub(super) const STABILITY_CASES: [usize; 4] = [1, 4, 7, 8];
pub(super) const NEUTRAL_FIXTURE_SHA256: &str =
    "59e7622cdaf7381d4c0797d57e4bc00af6d5fea23153525e23e35351fa87f09f";
const NEUTRAL_BYTES: &[u8] = include_bytes!(
    "../../../../../docs/experiments/evidence/coverage-first-study/draft-v2/selector-readiness-inputs.json"
);

pub(super) fn neutral_fixture(id: &str) -> Result<Value, String> {
    if digest(NEUTRAL_BYTES) != NEUTRAL_FIXTURE_SHA256 {
        return Err("neutral selector fixture digest mismatch".into());
    }
    let mut fixture: Value =
        serde_json::from_slice(NEUTRAL_BYTES).map_err(|_| "invalid neutral selector fixture")?;
    let input = fixture["inputs"][id].take();
    if input["schema"] != "coverage-jev-operation-input/1" {
        return Err("invalid neutral selector operation".into());
    }
    Ok(input)
}

fn required_text<'a>(row: &'a Value, key: &str) -> Result<&'a str, String> {
    row[key]
        .as_str()
        .filter(|text| !text.trim().is_empty())
        .ok_or_else(|| format!("invalid frozen replay field: {key}"))
}

fn read_file(root: &Path, name: &str, limit: usize) -> Result<Vec<u8>, String> {
    let path = root.join(name);
    if !fs::symlink_metadata(&path).is_ok_and(|info| info.is_file()) {
        return Err(format!("frozen replay requires a regular file: {name}"));
    }
    read_bounded(&path, limit)
}

fn read_verified(raw: &[u8], pin: &str) -> Result<Value, String> {
    if !is_digest(pin) || digest(raw) != pin {
        return Err("frozen replay digest mismatch".into());
    }
    let decoded = serde_json::from_slice(raw).map_err(|_| "invalid frozen replay JSON document")?;
    if document(&decoded)? != raw {
        return Err("frozen replay document is not canonical".into());
    }
    Ok(decoded)
}

fn read_pool(
    root: &Path,
    number: usize,
    row: &Value,
    scheduled: &Value,
    plan: &Value,
    manifest: &Value,
) -> Result<Value, String> {
    let filename = operation_filename(number);
    if row["file"] != filename
        || row["operation_id"] != scheduled["operation_id"]
        || row["kind"] != scheduled["kind"]
    {
        return Err("frozen replay pool membership or filename mismatch".into());
    }
    let bytes = read_file(root, &filename, MAX_SNAPSHOT_BYTES)?;
    if row["bytes"] != bytes.len() {
        return Err("frozen replay pool length mismatch".into());
    }
    let pool = read_verified(&bytes, required_text(row, "sha256")?)?;
    if pool["schema"] != POOL_SCHEMA
        || pool["quality_credit"] != false
        || pool["task_plan"] != *plan
        || [
            "stage_uuid",
            "source_revision",
            "source_closure_sha256",
            "protocol_sha256",
            "cohorts_sha256",
            "input_manifest_sha256",
            "acquisition_plan_sha256",
        ]
        .into_iter()
        .any(|key| pool[key] != manifest[key])
    {
        return Err("frozen replay pool source binding mismatch".into());
    }
    Ok(pool)
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ProjectedCard {
    pub(super) id: String,
    pub(super) title: String,
    pub(super) url: String,
    pub(super) snippet: String,
}

pub(super) fn project_cards(results: &[Value]) -> Result<Vec<ProjectedCard>, String> {
    results
        .iter()
        .enumerate()
        .map(|(index, result)| {
            let title = result["title"]
                .as_str()
                .ok_or("missing native card title")?;
            let url = result["url"].as_str().ok_or("missing native card URL")?;
            let content = result["content"]
                .as_str()
                .ok_or("missing native card content")?;
            Ok(ProjectedCard {
                id: format!("c{index}"),
                title: rerank::text(title, rerank::MAX_TITLE_BYTES),
                url: rerank::url(url),
                snippet: rerank::text(content, rerank::MAX_SNIPPET_BYTES),
            })
        })
        .collect()
}

pub(super) fn project_research(plan: &Value, input: &mut Value) -> Result<(), String> {
    let purpose = required_text(plan, "purpose")?;
    let question = required_text(plan, "task_question")?;
    let mut seen = BTreeSet::new();
    let raw_facets = plan["critical_facets"]
        .as_array()
        .filter(|facets| (2..=3).contains(&facets.len()))
        .ok_or("invalid registered critical facets")?;
    let mut facets = Vec::with_capacity(raw_facets.len());
    for facet in raw_facets {
        let id = required_text(facet, "facet_id")?;
        let description = required_text(facet, "definition")?;
        if !seen.insert(id) {
            return Err("duplicate registered facet identity".into());
        }
        facets.push(json!({"id": id, "description": description}));
    }
    input["purpose"] = json!(format!("{question}\n{purpose}"));
    input["facets"] = json!(facets);
    Ok(())
}

fn project_pool(
    pool: &Value,
    row: &Value,
    scheduled: &Value,
    schedule: &Value,
) -> Result<Value, String> {
    let operation = &pool["operation"];
    if pool["stage_manifest_sha256"] != schedule["manifest_sha256"]
        || operation["schema"] != "slopsearx-coverage-acquisition-operation-replay/1"
        || operation["provider_requests"] != 0
        || operation["fresh_execution_authorized"] != false
        || operation["replay"]["quality_credit"] != false
        || operation["replay"]["bundle_sha256"] != row["bundle_sha256"]
        || !is_digest(required_text(row, "bundle_sha256")?)
        || [
            "stage",
            "stage_uuid",
            "source_revision",
            "manifest_sha256",
            "acquisition_plan_sha256",
            "execution_profile",
        ]
        .into_iter()
        .any(|key| operation[key] != schedule[key])
        || [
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
        || operation["pool_count"] != row["card_count"]
    {
        return Err("frozen replay receipt binding mismatch".into());
    }

    let response = &operation["canonical_response"];
    let order = pool["native_order"]
        .as_array()
        .ok_or("frozen replay pool has no native order")?;
    let results = response["results"].as_array();
    if response.is_null() {
        if !order.is_empty() || !row["card_count"].is_null() {
            return Err("frozen replay pool has an order without a response".into());
        }
    } else {
        let results = results.ok_or("frozen replay response missing results")?;
        if results.len() > 80
            || row["card_count"] != results.len()
            || order.len() != results.len()
            || order
                .iter()
                .enumerate()
                .any(|(index, id)| id != &json!(format!("c{index}")))
        {
            return Err("frozen replay result count or native order mismatch".into());
        }
    }
    let reasons = operation["failure_reasons"]
        .as_array()
        .ok_or("frozen replay operation missing its disposition")?;
    let acquired = match (operation["status"].as_str(), reasons.is_empty()) {
        (Some("complete"), true) => true,
        (Some("inconclusive"), false) => false,
        _ => return Err("frozen replay operation has an invalid disposition".into()),
    };
    let eligible = if let Some(recorded) = row.get("pool_status") {
        let expected = pool_status(operation);
        if recorded != expected || (acquired && expected != "complete") {
            return Err("frozen replay pool eligibility mismatch".into());
        }
        expected == "complete"
    } else {
        acquired
    };
    if !eligible {
        return Ok(Value::Null);
    }
    if operation["replay"]["denied_requests"] != 0
        || !operation["replay"]["unused_scenario_ids"]
            .as_array()
            .is_some_and(Vec::is_empty)
        || response["query"] != scheduled["query"]
        || response["scope"]["selected_engines"] != scheduled["engines"]
        || response["ranking_explanation"] != "tier_then_cross_engine_presence"
        || response["deadline_exceeded"] != false
    {
        return Err("frozen replay operation is not eligible for projection".into());
    }

    let results = results
        .filter(|results| !results.is_empty())
        .ok_or("empty frozen replay pool")?;
    let mut input = json!({
        "query": operation["query"],
        "incumbent_order": order,
        "candidates": project_cards(results)?,
    });
    match operation["kind"].as_str() {
        Some("research") => {
            let band = match operation["band"].as_str() {
                Some("research_le_40") => 1..=40,
                Some("research_41_80") => 41..=80,
                _ => return Err("invalid frozen research band".into()),
            };
            if !band.contains(&results.len()) || operation["band_valid"] != true {
                return Err("frozen research result count outside its registered band".into());
            }
            project_research(&pool["task_plan"], &mut input)?;
        }
        Some("navigation") => {
            let expected = required_text(scheduled, "target_url")?;
            let rank_one = required_text(&results[0], "url")?;
            if normalise_url(rank_one) != normalise_url(expected)
                || operation["target_found_at_rank1"] != true
            {
                return Err("frozen navigation target is not rank one".into());
            }
        }
        _ => return Err("invalid frozen replay operation kind".into()),
    }
    Ok(input)
}

pub(super) fn complete_pool(row: &Value) -> bool {
    row.get("pool_status").unwrap_or(&row["status"]) == "complete"
}

pub(super) fn prepare(root: &Path, pin: &str) -> Result<Value, String> {
    prepare_with_manifest(root, pin).map(|(inputs, _)| inputs)
}

pub(super) fn prepare_with_manifest(root: &Path, pin: &str) -> Result<(Value, Value), String> {
    if !fs::symlink_metadata(root).is_ok_and(|info| info.is_dir()) {
        return Err("frozen replay source must be a non-symlink directory".into());
    }
    let index = read_verified(&read_file(root, INDEX_NAME, MAX_SNAPSHOT_BYTES)?, pin)?;
    let manifest_raw = read_file(root, "acquisition-manifest.json", ssx_json::MAX_JSON_BYTES)?;
    let plan_raw = read_file(root, "acquisition-plan.json", ssx_json::MAX_JSON_BYTES)?;
    let manifest_pin = required_text(&index, "stage_manifest_sha256")?;
    let schedule = acquisition::prepare(&manifest_raw, manifest_pin, &plan_raw)?;
    if index["schema"] != INDEX_SCHEMA
        || index["provider_requests"] != 0
        || index["fresh_execution_authorized"] != false
        || index["quality_credit"] != false
        || !is_digest(required_text(&index, "replay_index_sha256")?)
        || [
            "stage",
            "stage_uuid",
            "source_revision",
            "acquisition_plan_sha256",
            "execution_profile",
        ]
        .into_iter()
        .any(|key| index[key] != schedule[key])
    {
        return Err("invalid frozen replay index binding".into());
    }
    let manifest: Value =
        serde_json::from_slice(&manifest_raw).map_err(|_| "invalid verified manifest")?;
    if let Some(pin) = index.get("admission_sha256") {
        let pin = pin
            .as_str()
            .ok_or("invalid frozen replay admission digest")?;
        #[cfg(unix)]
        if !fs::symlink_metadata(root.join(ADMISSION_NAME))
            .is_ok_and(|info| info.is_file() && info.permissions().mode() & 0o777 == 0o600)
        {
            return Err("frozen replay admission requires a private regular file".into());
        }
        let receipt = read_verified(&read_file(root, ADMISSION_NAME, 4096)?, pin)?;
        if receipt != admission_document(&manifest, manifest_pin, &receipt)? {
            return Err("frozen replay admission binding mismatch".into());
        }
    }
    let research = manifest["research_cases"]
        .as_array()
        .ok_or("missing registered research")?;
    let navigation = manifest["navigation_targets"]
        .as_array()
        .ok_or("missing registered navigation")?;
    let scheduled = schedule["operations"]
        .as_array()
        .ok_or("missing verified schedule")?;
    let rows = index["operations"]
        .as_array()
        .filter(|rows| rows.len() == scheduled.len())
        .ok_or("frozen replay operation inventory mismatch")?;
    if research.len() + navigation.len() != scheduled.len() {
        return Err("frozen replay task inventory mismatch".into());
    }
    acquisition_archive::verify_inventory(root, &index, scheduled)?;
    let availability = index
        .get("availability_sha256")
        .map(|pin| {
            let pin = pin
                .as_str()
                .ok_or("invalid frozen replay availability digest")?;
            read_verified(
                &read_file(root, AVAILABILITY_NAME, MAX_SNAPSHOT_BYTES)?,
                pin,
            )
        })
        .transpose()?;
    let mut observed = Vec::new();
    let mut outputs = Vec::with_capacity(rows.len());
    let mut failed = Vec::new();
    for (number, ((row, scheduled), plan)) in rows
        .iter()
        .zip(scheduled)
        .zip(research.iter().chain(navigation))
        .enumerate()
    {
        let pool = read_pool(root, number, row, scheduled, plan, &manifest)?;
        let input = project_pool(&pool, row, scheduled, &schedule)?;
        if availability.is_some() {
            observed.push(availability_row(&pool["operation"])?);
        }
        if row["acquisition_status"] != "complete" {
            failed.push(&row["operation_id"]);
        }
        let mut output = json!({
            "operation_id": row["operation_id"],
            "kind": row["kind"],
            "snapshot_sha256": row["sha256"],
            "status": row["acquisition_status"],
            "selector_input": input,
        });
        if let Some(status) = row.get("pool_status") {
            output["pool_status"] = status.clone();
        }
        outputs.push(output);
    }
    if let Some(availability) = availability
        && availability != availability_document(&schedule["stage_uuid"], observed)
    {
        return Err("frozen replay engine availability does not match snapshots".into());
    }
    let status = if failed.is_empty() {
        "complete"
    } else {
        "inconclusive"
    };
    if index["status"] != status || index["failed_operation_ids"] != json!(failed) {
        return Err("frozen replay stage outcome mismatch".into());
    }
    let inputs = json!({
        "schema": "slopsearx-coverage-frozen-selector-inputs/1",
        "stage_uuid": schedule["stage_uuid"],
        "source_revision": schedule["source_revision"],
        "stage_manifest_sha256": manifest_pin,
        "acquisition_plan_sha256": schedule["acquisition_plan_sha256"],
        "snapshot_index_sha256": pin,
        "status": status,
        "operations": outputs,
        "provider_requests": 0,
        "fresh_execution_authorized": false,
        "quality_credit": false,
    });
    Ok((inputs, manifest))
}

pub(super) fn cli(root: &Path, pin: &str) -> Result<(), String> {
    let output = prepare(root, pin)?;
    std::io::stdout()
        .lock()
        .write_all(&document(&output)?)
        .map_err(|error| error.to_string())
}
