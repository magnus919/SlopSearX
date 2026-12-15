//! Predispatch schedule for a pinned registered coverage acquisition.
use super::{
    operator_checkout::valid_revision,
    read_bounded,
    transport::{digest, is_digest},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use ssx_json::{JsonProfile, canonical_json_text};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    path::Path,
};

const ENGINES: [(&str, u8); 4] = [
    ("arxiv", 2),
    ("github", 1),
    ("openalex", 1),
    ("wikipedia", 2),
];
const MAX_RESULTS: u64 = 20;
pub(super) const STAGE_CAP: usize = 53;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CallPlan {
    schema: String,
    stage_uuid: String,
    tasks: Vec<CallRow>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CallRow {
    task_id: String,
    engine_calls: EngineCalls,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct EngineCalls {
    arxiv: u8,
    github: u8,
    openalex: u8,
    wikipedia: u8,
}

impl EngineCalls {
    fn rows(&self) -> [(&str, u8); 4] {
        [
            ("arxiv", self.arxiv),
            ("github", self.github),
            ("openalex", self.openalex),
            ("wikipedia", self.wikipedia),
        ]
    }
}

#[derive(Serialize)]
struct Operation<'a> {
    operation_id: &'a str,
    kind: &'static str,
    query: &'a str,
    engines: Vec<&'a str>,
    band: Option<&'a str>,
    target_url: Option<&'a str>,
    engine_calls: &'a EngineCalls,
    worst_case_requests: usize,
}

fn text<'a>(value: &'a Value, field: &str, max_bytes: usize) -> Result<&'a str, String> {
    value[field]
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= max_bytes)
        .ok_or_else(|| format!("invalid acquisition field: {field}"))
}

fn lower_hex(byte: u8) -> bool {
    matches!(byte, b'0'..=b'9' | b'a'..=b'f')
}

pub(super) fn valid_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(i, byte)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                lower_hex(byte)
            }
        })
}

fn operation<'a>(
    row: &'a Value,
    registered: &'a CallRow,
    navigation: bool,
) -> Result<Operation<'a>, String> {
    let (kind, id_key, plan_key) = if navigation {
        ("navigation", "target_id", "navigation_pool_plan")
    } else {
        ("research", "task_id", "pool_plan")
    };
    let operation_id = text(row, id_key, 96)?;
    if operation_id != registered.task_id
        || !operation_id.as_bytes()[0].is_ascii_alphanumeric()
        || !operation_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return Err("acquisition plan operation identity or order mismatch".into());
    }
    let query = text(row, "search_query", 4096)?;
    let target_url = navigation
        .then(|| text(row, "target_url", 2048))
        .transpose()?;
    let plan = &row[plan_key];
    let engines = plan["engines"]
        .as_array()
        .ok_or("explicit acquisition engines required")?
        .iter()
        .map(|item| item.as_str().ok_or("invalid acquisition engine"))
        .collect::<Result<Vec<_>, _>>()?;
    let unique: BTreeSet<_> = engines.iter().copied().collect();
    let limits: BTreeMap<_, _> = ENGINES.into_iter().collect();
    if engines.len() != unique.len() || unique.iter().any(|engine| !limits.contains_key(engine)) {
        return Err("duplicate or unsupported acquisition engine".into());
    }
    if plan["searx_categories"] != json!(["reference"]) {
        return Err("acquisition requires the reference category".into());
    }
    let band = if navigation {
        if engines != ["github"] {
            return Err("navigation acquisition requires GitHub only".into());
        }
        None
    } else {
        let band = text(plan, "band", 24)?;
        if !matches!(
            (band, engines.len()),
            ("research_le_40", 2) | ("research_41_80", 4)
        ) {
            return Err("research band and engine count do not match".into());
        }
        Some(band)
    };
    let configs = plan["engine_configs"]
        .as_object()
        .ok_or("missing acquisition engine configs")?;
    let expected_config = json!({"max_results": MAX_RESULTS});
    if configs.len() != engines.len()
        || engines
            .iter()
            .any(|engine| configs.get(*engine) != Some(&expected_config))
    {
        return Err("engine configs must match the scope and cap each engine at 20 results".into());
    }
    if registered
        .engine_calls
        .rows()
        .iter()
        .any(|(engine, count)| count > &limits[engine] || (*count > 0) != unique.contains(engine))
    {
        return Err("registered engine call count or scope mismatch".into());
    }
    Ok(Operation {
        operation_id,
        kind,
        query,
        band,
        target_url,
        engine_calls: &registered.engine_calls,
        worst_case_requests: engines
            .iter()
            .map(|engine| usize::from(limits[engine]))
            .sum(),
        engines,
    })
}

pub(super) fn prepare(manifest_raw: &[u8], pin: &str, plan_raw: &[u8]) -> Result<Value, String> {
    if !is_digest(pin) || digest(manifest_raw) != pin {
        return Err("acquisition manifest digest mismatch".into());
    }
    let manifest_text =
        std::str::from_utf8(manifest_raw).map_err(|_| "invalid acquisition manifest UTF-8")?;
    let body = manifest_text
        .strip_suffix('\n')
        .ok_or("acquisition manifest must be canonical JSON")?;
    if canonical_json_text(body, JsonProfile::Utf8Compact)
        .map_err(|_| "invalid acquisition manifest JSON")?
        != body.as_bytes()
    {
        return Err("acquisition manifest must be canonical JSON".into());
    }
    let manifest: Value =
        serde_json::from_str(body).map_err(|_| "invalid acquisition manifest JSON")?;
    let fields = manifest
        .as_object()
        .ok_or("acquisition manifest must be an object")?;
    let (profile, seconds, keep_going, field_count) =
        match (manifest["schema"].as_str(), fields.get("execution_profile")) {
            (Some("coverage-live-acquisition-manifest/1"), None) => {
                ("coverage-acquisition-profile/1", 10, false, 11)
            }
            (Some("coverage-live-acquisition-manifest/2"), Some(value))
                if value == "coverage-acquisition-profile/2" =>
            {
                ("coverage-acquisition-profile/2", 30, true, 12)
            }
            _ => return Err("unsupported acquisition manifest schema or execution profile".into()),
        };
    if fields.len() != field_count {
        return Err("acquisition manifest has unexpected fields".into());
    }
    let stage = text(&manifest, "stage", ssx_json::MAX_JSON_BYTES)?;
    let stage_uuid = text(&manifest, "stage_uuid", 36)?;
    let source = text(&manifest, "source_revision", 40)?;
    if !valid_uuid(stage_uuid) || !valid_revision(source) {
        return Err("invalid acquisition stage UUID or source revision".into());
    }
    for field in [
        "source_closure_sha256",
        "protocol_sha256",
        "cohorts_sha256",
        "input_manifest_sha256",
        "acquisition_plan_sha256",
    ] {
        if !is_digest(text(&manifest, field, 64)?) {
            return Err(format!("invalid acquisition digest: {field}"));
        }
    }
    let plan_digest = text(&manifest, "acquisition_plan_sha256", 64)?;
    if digest(plan_raw) != plan_digest {
        return Err("acquisition plan digest mismatch".into());
    }
    let plan: CallPlan =
        serde_json::from_slice(plan_raw).map_err(|_| "invalid acquisition call plan JSON")?;
    if plan.schema != "coverage-study-acquisition-plan/1" || plan.stage_uuid != stage_uuid {
        return Err("acquisition call plan schema or stage mismatch".into());
    }
    let research = manifest["research_cases"]
        .as_array()
        .filter(|rows| rows.len() == 8)
        .ok_or("expected eight acquisition research operations")?;
    let navigation = manifest["navigation_targets"]
        .as_array()
        .filter(|rows| rows.len() == 5)
        .ok_or("expected five acquisition navigation operations")?;
    if plan.tasks.len() != research.len() + navigation.len() {
        return Err("acquisition call plan task count mismatch".into());
    }
    let mut operations = Vec::with_capacity(plan.tasks.len());
    let mut identities = BTreeSet::new();
    for ((row, navigation), registered) in research
        .iter()
        .map(|r| (r, false))
        .chain(navigation.iter().map(|r| (r, true)))
        .zip(&plan.tasks)
    {
        let intent = operation(row, registered, navigation)?;
        if !identities.insert(intent.operation_id) {
            return Err("duplicate acquisition operation identity".into());
        }
        operations.push(intent);
    }
    let reserved = operations
        .iter()
        .map(|item| item.worst_case_requests)
        .sum::<usize>();
    let planned = plan
        .tasks
        .iter()
        .flat_map(|item| item.engine_calls.rows())
        .map(|(_, count)| usize::from(count))
        .sum::<usize>();
    if reserved > STAGE_CAP || planned > STAGE_CAP {
        return Err("acquisition request reservation exceeds 53".into());
    }
    Ok(json!({
        "schema": "slopsearx-coverage-acquisition-schedule/1",
        "stage": stage,
        "stage_uuid": stage_uuid,
        "source_revision": source,
        "manifest_sha256": pin,
        "acquisition_plan_sha256": plan_digest,
        "execution_profile": profile,
        "request_timeout_seconds": seconds,
        "logical_query_timeout_seconds": seconds,
        "continue_after_ordinary_failure": keep_going,
        "query_pacing_microseconds": 7000001,
        "arxiv_physical_pacing_microseconds": 3000001,
        "per_engine_result_limit": MAX_RESULTS,
        "reserved_worst_case_requests": reserved,
        "planned_requests": planned,
        "provider_requests": 0,
        "fresh_execution_authorized": false,
        "operations": operations,
    }))
}

pub(super) fn cli(manifest: &Path, pin: &str, plan: &Path) -> Result<(), String> {
    let receipt = prepare(
        &read_bounded(manifest, ssx_json::MAX_JSON_BYTES)?,
        pin,
        &read_bounded(plan, ssx_json::MAX_JSON_BYTES)?,
    )?;
    let mut stdout = std::io::stdout().lock();
    serde_json::to_writer(&mut stdout, &receipt).map_err(|error| error.to_string())?;
    stdout.write_all(b"\n").map_err(|error| error.to_string())
}
