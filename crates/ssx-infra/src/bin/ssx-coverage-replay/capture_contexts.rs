//! Project sealed capture artifacts into per-task source contexts without network access.
use super::{
    answer_pairs::identifier, capture_schedule::eligible_source_key, read_bounded,
    transport::digest,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    path::Path,
};

const MAX_INPUT_BYTES: usize = 96 * 1024 * 1024;
const MAX_INVENTORY_BYTES: usize = 4_000_000;
const MAX_CONTEXT_BYTES: usize = 64_000;
const MAX_CONTEXT_CHARS: usize = 8_000;
const MAX_ROWS: usize = 640;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Input {
    pub(super) stage_uuid: String,
    pub(super) inventory_json: String,
    pub(super) inventory_sha256: String,
    pub(super) context_artifacts: BTreeMap<String, String>,
}

impl Input {
    pub(super) fn inventory_sha256(&self) -> &str {
        &self.inventory_sha256
    }
}

#[derive(Deserialize)]
struct Inventory {
    schema: String,
    stage_uuid: String,
    status: String,
    source_manifest_sha256: Option<String>,
    sources: Vec<Source>,
}

#[derive(Deserialize)]
struct Source {
    task_id: String,
    source_id: String,
    status: String,
    url: Option<String>,
    result_index: Option<usize>,
    title: Option<String>,
    engine: Option<String>,
    context_artifact: Option<String>,
    context_artifact_sha256: Option<String>,
    context_sha256: Option<String>,
    context_characters: Option<usize>,
}

#[derive(Deserialize)]
struct Artifact {
    schema: String,
    task_id: String,
    source_id: String,
    source_url: Option<String>,
    result_index: Option<usize>,
    title: Option<String>,
    engine: Option<String>,
    context: String,
    context_sha256: String,
    context_characters: usize,
}

fn artifact_name(name: &str) -> bool {
    name.strip_prefix("context-")
        .and_then(|suffix| suffix.strip_suffix(".json"))
        .is_some_and(|digits| digits.len() == 4 && digits.bytes().all(|byte| byte.is_ascii_digit()))
}

fn project_capture(owner: &Source, raw: &str) -> Result<Value, String> {
    if raw.len() > MAX_CONTEXT_BYTES
        || owner
            .context_artifact_sha256
            .as_ref()
            .is_some_and(|pin| digest(raw.as_bytes()) != *pin)
    {
        return Err("capture context artifact bound or pin".into());
    }
    let parsed: Artifact = serde_json::from_str(raw).map_err(|_| "invalid capture context JSON")?;
    if parsed.schema != "coverage-source-context/1"
        || parsed.task_id != owner.task_id
        || parsed.source_id != owner.source_id
        || parsed.source_url != owner.url
        || parsed.result_index != owner.result_index
        || parsed.title != owner.title
        || parsed.engine != owner.engine
    {
        return Err("capture context provenance mismatch".into());
    }
    let count = parsed.context.chars().count();
    let sha = digest(parsed.context.as_bytes());
    if count > MAX_CONTEXT_CHARS
        || count != parsed.context_characters
        || Some(count) != owner.context_characters
        || sha != parsed.context_sha256
        || Some(sha.as_str()) != owner.context_sha256.as_deref()
    {
        return Err("capture context text binding mismatch".into());
    }
    Ok(json!({"state": "success", "context": parsed.context, "context_sha256": sha}))
}

fn project(input: Input, pin: &str) -> Result<Value, String> {
    project_inventory(input, pin, None, "coverage-source-capture-inventory/1")
}

pub(super) fn project_bound(
    input: Input,
    pin: &str,
    stage: &str,
    manifest_pin: &str,
    sources: &[Value],
) -> Result<Value, String> {
    if input.stage_uuid != stage {
        return Err("frozen capture stage binding mismatch".into());
    }
    project_inventory(
        input,
        pin,
        Some((manifest_pin, sources)),
        "coverage-source-capture-inventory/1",
    )
}

#[cfg(target_os = "linux")]
pub(super) fn project_saved(
    input: Input,
    manifest_pin: &str,
    sources: &[Value],
) -> Result<Value, String> {
    let pin = input.inventory_sha256.clone();
    project_inventory(
        input,
        &pin,
        Some((manifest_pin, sources)),
        "coverage-saved-source-capture-inventory/1",
    )
}

pub(super) fn project_bound_raw(
    raw: &[u8],
    pin: &str,
    stage: &str,
    manifest_pin: &str,
    sources: &[Value],
) -> Result<Value, String> {
    if raw.len() > MAX_INPUT_BYTES || digest(raw) != pin {
        return Err("capture context input bound or pin mismatch".into());
    }
    let input = serde_json::from_slice(raw).map_err(|_| "invalid capture context input")?;
    project_bound(input, pin, stage, manifest_pin, sources)
}

fn project_inventory(
    input: Input,
    pin: &str,
    binding: Option<(&str, &[Value])>,
    schema: &str,
) -> Result<Value, String> {
    if input.inventory_json.len() > MAX_INVENTORY_BYTES
        || digest(input.inventory_json.as_bytes()) != input.inventory_sha256
    {
        return Err("capture inventory bound or pin".into());
    }
    let inventory: Inventory = serde_json::from_str(&input.inventory_json)
        .map_err(|_| "invalid capture inventory JSON")?;
    if inventory.schema != schema
        || inventory.stage_uuid != input.stage_uuid
        || !matches!(
            inventory.status.as_str(),
            "complete" | "complete-with-source-failures"
        )
        || !(1..=MAX_ROWS).contains(&inventory.sources.len())
    {
        return Err("capture inventory stage, status, or row count".into());
    }

    if let Some((manifest_pin, sources)) = binding {
        if inventory.source_manifest_sha256.as_deref() != Some(manifest_pin) {
            return Err("frozen capture inventory manifest pin mismatch".into());
        }
        let mut owners = BTreeMap::new();
        if sources.len() != inventory.sources.len() {
            return Err("frozen capture source order or provenance mismatch".into());
        }
        for (source, row) in sources.iter().zip(&inventory.sources) {
            if source["task_id"] != row.task_id
                || source["source_id"] != row.source_id
                || source["url"] != json!(row.url)
                || source["result_index"] != json!(row.result_index)
                || source["title"] != json!(row.title)
                || source["engine"] != json!(row.engine)
            {
                return Err("frozen capture source order or provenance mismatch".into());
            }
            // Preserve unavailable rows, including unsupported URLs. Only an
            // eligible source or an eligible alias of its first owner may
            // supply context to the paired answer material.
            let key = row.url.as_deref().and_then(eligible_source_key);
            if matches!(
                row.status.as_str(),
                "captured" | "duplicate_url_not_attempted"
            ) && key.is_none()
            {
                return Err("frozen capture context URL is ineligible".into());
            }
            let owner = owners.get(&row.source_id);
            if row.status == "captured"
                && (owner.is_some()
                    || !row
                        .context_artifact_sha256
                        .as_deref()
                        .is_some_and(super::transport::is_digest))
                || row.status == "duplicate_url_not_attempted" && owner != Some(&key)
            {
                return Err("frozen capture ownership or artifact pin mismatch".into());
            }
            owners.entry(&row.source_id).or_insert(key);
        }
    }
    let mut captures = BTreeMap::new();
    let mut artifacts = BTreeSet::new();
    for row in &inventory.sources {
        if !identifier(&row.task_id) || !identifier(&row.source_id) {
            return Err("invalid capture task or source identity".into());
        }
        if row.status != "captured" {
            continue;
        }
        let name = row
            .context_artifact
            .as_deref()
            .filter(|name| artifact_name(name))
            .ok_or("invalid capture context artifact name")?;
        if !artifacts.insert(name) || captures.contains_key(&row.source_id) {
            return Err("duplicate capture owner or artifact".into());
        }
        let raw = input
            .context_artifacts
            .get(name)
            .ok_or("capture context artifact missing")?;
        captures.insert(&row.source_id, project_capture(row, raw)?);
    }
    if artifacts.len() != input.context_artifacts.len() {
        return Err("unexpected capture context artifact".into());
    }

    let mut tasks: BTreeMap<&str, BTreeMap<&str, Value>> = BTreeMap::new();
    for row in &inventory.sources {
        let context = match row.status.as_str() {
            "captured" | "duplicate_url_not_attempted" => captures.get(&row.source_id).cloned(),
            _ => None,
        }
        .unwrap_or_else(|| json!({"state": row.status, "context": null, "context_sha256": null}));
        if tasks
            .entry(&row.task_id)
            .or_default()
            .insert(&row.source_id, context)
            .is_some()
        {
            return Err("duplicate capture task source".into());
        }
    }
    Ok(json!({
        "schema": "slopsearx-coverage-capture-contexts/1",
        "input_sha256": pin,
        "inventory_sha256": input.inventory_sha256,
        "stage_uuid": input.stage_uuid,
        "tasks": tasks,
        "provider_requests": 0,
    }))
}

pub(super) fn cli(path: &Path, pin: &str) -> Result<(), String> {
    let raw = read_bounded(path, MAX_INPUT_BYTES)?;
    if digest(&raw) != pin {
        return Err("capture context input pin mismatch".into());
    }
    let input = serde_json::from_slice(&raw).map_err(|_| "invalid capture context input")?;
    let receipt = project(input, pin)?;
    let mut stdout = std::io::stdout().lock();
    serde_json::to_writer(&mut stdout, &receipt).map_err(|error| error.to_string())?;
    stdout.write_all(b"\n").map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> (Value, Value) {
        let text = "Two Unicode scalars: é🦀";
        let chars = text.chars().count();
        let checksum = digest(text.as_bytes());
        let artifact = json!({
            "schema": "coverage-source-context/1",
            "task_id": "one", "source_id": "shared", "source_url": "https://example.test/",
            "engine": "fixture", "title": "Owner", "result_index": 1,
            "context": text, "context_sha256": checksum, "context_characters": chars,
        });
        let inventory = json!({
            "schema": "coverage-source-capture-inventory/1",
            "stage_uuid": "stage", "status": "complete-with-source-failures",
            "sources": [
                {
                    "task_id": "two", "source_id": "shared", "status": "duplicate_url_not_attempted",
                },
                {
                    "task_id": "one", "source_id": "shared", "status": "captured",
                    "url": "https://example.test/", "engine": "fixture", "title": "Owner",
                    "result_index": 1, "context_artifact": "context-0002.json",
                    "context_sha256": checksum, "context_characters": chars,
                    "context_artifact_sha256": digest(artifact.to_string().as_bytes()),
                },
                {"task_id": "two", "source_id": "failed", "status": "source_response_failure"},
                {"task_id": "one", "source_id": "absent", "status": "duplicate_url_not_attempted"},
            ],
        });
        (inventory, artifact)
    }

    fn input(inventory: &Value, artifact: &Value) -> Input {
        let inventory_json = inventory.to_string();
        Input {
            stage_uuid: "stage".into(),
            inventory_sha256: digest(inventory_json.as_bytes()),
            inventory_json,
            context_artifacts: BTreeMap::from([("context-0002.json".into(), artifact.to_string())]),
        }
    }

    #[test]
    fn native_capture_contexts_resolve_aliases_and_preserve_unavailable_sources() {
        let (inventory, artifact) = sample();
        let receipt = project(input(&inventory, &artifact), "input-pin").unwrap();
        let tasks = &receipt["tasks"];
        assert_eq!(receipt["provider_requests"], 0);
        assert_eq!(tasks["one"]["shared"]["context"], artifact["context"]);
        assert_eq!(tasks["one"]["shared"], tasks["two"]["shared"]);
        assert_eq!(
            tasks["one"]["absent"],
            json!({
                "state": "duplicate_url_not_attempted", "context": null, "context_sha256": null,
            })
        );
        assert_eq!(tasks["two"]["failed"]["state"], "source_response_failure");
        assert!(tasks["two"]["failed"]["context"].is_null());
    }

    #[test]
    fn native_bound_capture_contexts_require_eligible_sources_and_exact_alias_identity() {
        let (mut inventory, artifact) = sample();
        let rows = inventory["sources"].as_array_mut().unwrap();
        rows.swap(0, 1);
        rows.pop();
        rows[1]["url"] = json!("https://example.test/?utm_source=fixture");
        rows[2]["url"] = json!("https://127.0.0.1/");
        rows.push(json!({
            "task_id": "one", "source_id": "ineligible",
            "status": "unsupported_url_not_attempted", "url": "https://[::1]/",
        }));

        // Match each mutated manifest and inventory fully, including every
        // source field, exact bytes and artifact digest.
        let run = |mut inventory: Value, artifact: &Value| {
            let sources = inventory["sources"].as_array().unwrap().clone();
            let manifest_pin = digest(serde_json::to_vec(&sources).unwrap().as_slice());
            inventory["source_manifest_sha256"] = json!(manifest_pin);
            let input = input(&inventory, artifact);
            let raw = serde_json::to_vec(&json!({
                "stage_uuid":input.stage_uuid, "inventory_json":input.inventory_json,
                "inventory_sha256":input.inventory_sha256, "context_artifacts":input.context_artifacts,
            })).unwrap();
            let input_pin = digest(&raw);
            let typed = serde_json::from_slice(&raw).unwrap();
            let result = project_bound(typed, &input_pin, "stage", &manifest_pin, &sources);
            assert_eq!(
                result,
                project_bound_raw(&raw, &input_pin, "stage", &manifest_pin, &sources)
            );
            result
        };
        let valid = run(inventory.clone(), &artifact).unwrap();
        assert_eq!(
            valid["tasks"]["one"]["shared"]["context"],
            artifact["context"]
        );
        assert_eq!(
            valid["tasks"]["two"]["shared"],
            valid["tasks"]["one"]["shared"]
        );
        assert_eq!(
            valid["tasks"]["two"]["failed"]["state"],
            "source_response_failure"
        );
        assert!(valid["tasks"]["two"]["failed"]["context"].is_null());
        assert_eq!(
            valid["tasks"]["one"]["ineligible"]["state"],
            "unsupported_url_not_attempted"
        );
        assert!(valid["tasks"]["one"]["ineligible"]["context"].is_null());

        for url in ["https://127.0.0.1/", "https://10.2.3.4/", "https://[::1]/"] {
            let mut invalid = inventory.clone();
            let mut matching_artifact = artifact.clone();
            invalid["sources"][0]["url"] = json!(url);
            matching_artifact["source_url"] = json!(url);
            invalid["sources"][0]["context_artifact_sha256"] =
                json!(digest(matching_artifact.to_string().as_bytes()));
            assert_eq!(
                run(invalid, &matching_artifact).unwrap_err(),
                "frozen capture context URL is ineligible"
            );
        }
        for (url, reason) in [
            (
                "https://127.0.0.1/",
                "frozen capture context URL is ineligible",
            ),
            (
                "https://example.org/",
                "frozen capture ownership or artifact pin mismatch",
            ),
        ] {
            let mut invalid = inventory.clone();
            invalid["sources"][1]["url"] = json!(url);
            assert_eq!(run(invalid, &artifact).unwrap_err(), reason);
        }
    }

    #[test]
    fn native_capture_contexts_reject_stale_stage_pins_and_duplicate_rows() {
        let (mut inventory, mut artifact) = sample();
        let mut stale = input(&inventory, &artifact);
        stale.stage_uuid = "another-stage".into();
        assert!(project(stale, "").is_err());
        let mut stale = input(&inventory, &artifact);
        stale.inventory_sha256 = "stale".into();
        assert!(project(stale, "").is_err());
        artifact["title"] = json!("Spliced metadata");
        assert!(project(input(&inventory, &artifact), "").is_err());
        let duplicate = inventory["sources"][0].clone();
        inventory["sources"].as_array_mut().unwrap().push(duplicate);
        let (_, original_artifact) = sample();
        assert!(project(input(&inventory, &original_artifact), "").is_err());
    }
}
