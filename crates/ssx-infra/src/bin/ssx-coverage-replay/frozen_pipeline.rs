//! Compose verified frozen-pool and capture inputs without admitting execution.
use super::{
    answer_pairs, capture_contexts, intent_replay::canonical, read_bounded, transport::digest,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{io::Write, path::Path};

pub(super) const MAX_PIPELINE_BYTES: usize = 32 * 1024 * 1024;
const MAX_CONSUMER_BYTES: usize = 96 * 1024 * 1024;

pub(super) fn canonical_line(value: &Value) -> Result<Vec<u8>, String> {
    let mut bytes = canonical(value)?;
    bytes.push(b'\n');
    Ok(bytes)
}

pub(super) fn capture_url(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > 4_096 {
        return None;
    }
    let [scheme, authority, ..]: [String; 6] = ssx_application::parsed_url(raw)?.try_into().ok()?;
    if !matches!(scheme.as_str(), "http" | "https") || authority.contains('@') {
        return None;
    }
    let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
        let (host, suffix) = bracketed.split_once(']')?;
        (host, suffix.strip_prefix(':').unwrap_or_default())
    } else {
        authority.split_once(':').unwrap_or((&authority, ""))
    };
    if host.is_empty()
        || !port.is_empty()
            && (!port.bytes().all(|byte| byte.is_ascii_digit()) || port.parse::<u16>().is_err())
    {
        return None;
    }
    Some(ssx_application::normalise_url(raw))
}

#[cfg(unix)]
#[derive(Default)]
pub(super) struct Pipeline {
    tasks: Vec<Value>,
    sources: Vec<Value>,
    bindings: Vec<Value>,
    source_ids: std::collections::BTreeSet<String>,
    bytes: usize,
}

#[cfg(unix)]
impl Pipeline {
    pub(super) fn add(
        &mut self,
        plan: &Value,
        pool: &Value,
        projection: &Value,
    ) -> Result<(), String> {
        let results = pool["operation"]["canonical_response"]["results"]
            .as_array()
            .ok_or("frozen pipeline results missing")?;
        let task = plan["task_id"]
            .as_str()
            .ok_or("frozen pipeline task missing")?;
        let mut cards = Vec::with_capacity(results.len());
        let mut card_sources = serde_json::Map::new();
        let mut task_sources = std::collections::BTreeSet::new();
        for (index, result) in results.iter().enumerate() {
            let binding = &projection["capture_bindings"][index];
            let card = &projection["candidates"][index];
            let id = binding["card_id"]
                .as_str()
                .ok_or("frozen pipeline card missing")?;
            let url = result["url"]
                .as_str()
                .ok_or("frozen pipeline URL missing")?;
            let canonical_url = binding["canonical_public_url"]
                .as_str()
                .ok_or("frozen pipeline canonical URL missing")?;
            let url_sha = digest(canonical_url.as_bytes());
            let source = format!("s-{url_sha}");
            if !task_sources.insert(source.clone()) {
                return Err("duplicate canonical URL within a frozen pool".into());
            }
            let metadata = card_metadata(result)?;
            let metadata_bytes = canonical_line(&metadata)?;
            let projection_bytes = canonical_line(card)?;
            self.bytes = self
                .bytes
                .checked_add(metadata_bytes.len() + projection_bytes.len())
                .filter(|bytes| *bytes <= MAX_PIPELINE_BYTES)
                .ok_or("frozen pipeline metadata exceeds its byte bound")?;
            let metadata_sha = digest(&metadata_bytes);
            let projection_sha = digest(&projection_bytes);
            let rank = index + 1;
            cards.push(json!({
                "card_id":id, "task_id":task, "source_id":source, "native_rank":rank,
                "source_url":url, "source_url_sha256":digest(url.as_bytes()),
                "canonical_public_url_sha256":url_sha, "full_metadata":metadata,
                "full_metadata_sha256":metadata_sha, "ranking_projection":card,
                "ranking_projection_sha256":projection_sha,
            }));
            self.sources.push(json!({
                "task_id":task, "source_id":source, "result_index":rank, "url":url,
                "title":result["title"], "engine":result["engine"],
            }));
            self.bindings.push(json!({
                "task_id":task,"card_id":id,"source_id":source,"native_rank":rank,
                "full_metadata_sha256":metadata_sha,"ranking_projection_sha256":projection_sha,
            }));
            card_sources.insert(id.into(), json!(source));
            self.source_ids.insert(source);
        }
        self.tasks.push(json!({
            "task_id":task, "query":projection["query"], "purpose":projection["purpose"],
            "facets":projection["facets"], "band":plan["pool_plan"]["band"],
            "pool_engines":plan["pool_plan"]["engines"], "intent":plan["intent"],
            "cards":cards, "native_order":projection["incumbent_order"],
            "ranking_candidates":projection["candidates"], "source_id_by_card_id":card_sources,
        }));
        Ok(())
    }

    pub(super) fn finish_saved(self, manifest: &Value, evidence: &Value) -> Result<Value, String> {
        if self.tasks.len() != 8 || !(8..=640).contains(&self.sources.len()) {
            return Err("frozen pipeline task or source inventory mismatch".into());
        }
        let capture = json!({
            "schema":"coverage-source-capture-manifest/1",
            "stage":manifest["stage"], "stage_uuid":manifest["stage_uuid"],
            "source_revision":manifest["source_revision"], "protocol_sha256":manifest["protocol_sha256"],
            "cohorts_sha256":manifest["cohorts_sha256"],
            "candidate_identity_sha256":evidence["candidate_identity_sha256"],
            "candidate_endpoint_sha256":evidence["candidate_endpoint_sha256"],
            "sources":self.sources,
        });
        Ok(json!({
            "schema":"coverage-pipeline-inputs/1", "stage":manifest["stage"], "stage_uuid":manifest["stage_uuid"],
            "candidate_identity_sha256":evidence["candidate_identity_sha256"],
            "candidate_endpoint_sha256":evidence["candidate_endpoint_sha256"],
            "capture_manifest_sha256":digest(&canonical_line(&capture)?), "capture_manifest":capture,
            "card_bindings_sha256":digest(&canonical_line(&json!(&self.bindings))?),
            "tasks":self.tasks, "card_bindings":self.bindings,
            "source_count":self.source_ids.len(), "card_count":self.sources.len(),
            "quality_credit":false, "admission_created":false,
        }))
    }

    pub(super) fn finish(
        self,
        manifest: &Value,
        admission_pin: &str,
        registration: &Value,
        evidence: &Value,
    ) -> Result<Value, String> {
        let mut output = self.finish_saved(manifest, evidence)?;
        let native = json!({
            "source_revision":manifest["source_revision"], "execution_profile":"coverage-acquisition-profile/2",
            "stage_manifest_sha256":registration["stage_manifest_sha256"],
            "admission_sha256":admission_pin,
            "snapshot_index_sha256":registration["snapshot_index_sha256"],
            "collector_receipt_sha256":registration["collector_receipt_sha256"],
            "frozen_pool_evidence_sha256":registration["frozen_pool_evidence_sha256"],
            "task_input_manifest_json":registration["task_input_manifest_json"],
            "fresh_execution_authorized":false, "provider_requests":0,
        });
        output
            .as_object_mut()
            .expect("pipeline object")
            .extend(native.as_object().expect("native pipeline fields").clone());
        Ok(output)
    }
}

#[cfg(unix)]
fn card_metadata(result: &Value) -> Result<Value, String> {
    let mut metadata = result
        .as_object()
        .cloned()
        .ok_or("invalid frozen result metadata")?;
    let engines = result["engines"]
        .as_array()
        .ok_or("invalid frozen result engines")?
        .iter()
        .map(|engine| engine.as_str().ok_or("invalid frozen result engine"))
        .collect::<Result<std::collections::BTreeSet<_>, _>>()?;
    let media = match result.get("media") {
        None | Some(Value::Null) => Value::Null,
        Some(Value::Object(media)) => {
            let mut full = json!({
                "url":null, "thumbnail":null, "source":null, "width":null, "height":null,
                "duration":null, "media_type":null
            });
            if !media.get("media_type").is_some_and(Value::is_string)
                || media.keys().any(|key| full.get(key).is_none())
            {
                return Err("invalid frozen result media".into());
            }
            full.as_object_mut()
                .expect("media defaults")
                .extend(media.clone());
            full
        }
        Some(_) => return Err("invalid frozen result media".into()),
    };
    metadata.insert("engines".into(), json!(engines));
    metadata.insert("media".into(), media);
    Ok(Value::Object(metadata))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskInput {
    task_id: String,
    critical_checks: Value,
    orders: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConsumerInput {
    stage_uuid: String,
    capture_manifest_sha256: String,
    capture: capture_contexts::Input,
    tasks: Vec<TaskInput>,
}

fn prepare_consumer(
    pipeline_raw: &[u8],
    pipeline_pin: &str,
    input_raw: &[u8],
    input_pin: &str,
) -> Result<(Value, Vec<u8>), String> {
    if digest(pipeline_raw) != pipeline_pin || digest(input_raw) != input_pin {
        return Err("frozen consumer external input pin mismatch".into());
    }
    let pipeline: Value =
        serde_json::from_slice(pipeline_raw).map_err(|_| "invalid frozen pipeline JSON")?;
    let input: ConsumerInput =
        serde_json::from_slice(input_raw).map_err(|_| "invalid frozen consumer JSON")?;
    if pipeline["schema"] != "coverage-pipeline-inputs/1"
        || pipeline["execution_profile"] != "coverage-acquisition-profile/2"
        || pipeline["stage_uuid"] != input.stage_uuid
        || !super::acquisition::valid_uuid(&input.stage_uuid)
        || pipeline["fresh_execution_authorized"] != false
        || pipeline["admission_created"] != false
        || pipeline["quality_credit"] != false
        || pipeline["provider_requests"] != 0
    {
        return Err("frozen consumer pipeline provenance mismatch".into());
    }
    let capture = &pipeline["capture_manifest"];
    if capture["schema"] != "coverage-source-capture-manifest/1"
        || capture["stage_uuid"] != input.stage_uuid
        || pipeline["capture_manifest_sha256"] != input.capture_manifest_sha256
        || digest(&canonical_line(capture)?) != input.capture_manifest_sha256
    {
        return Err("frozen consumer capture manifest binding mismatch".into());
    }
    let sources = capture["sources"]
        .as_array()
        .ok_or("frozen consumer sources missing")?;
    let tasks = pipeline["tasks"]
        .as_array()
        .filter(|tasks| tasks.len() == 8 && input.tasks.len() == tasks.len())
        .ok_or("frozen consumer task inventory mismatch")?;
    let capture_inventory_pin = input.capture.inventory_sha256().to_owned();
    let contexts = capture_contexts::project_bound(
        input.capture,
        input_pin,
        &input.stage_uuid,
        &input.capture_manifest_sha256,
        sources,
    )?;
    let mut requests = Vec::with_capacity(tasks.len());
    for (index, (task, supplied)) in tasks.iter().zip(input.tasks).enumerate() {
        if task["task_id"] != supplied.task_id {
            return Err("frozen consumer task order mismatch".into());
        }
        let captures = contexts["tasks"]
            .get(&supplied.task_id)
            .ok_or("frozen consumer task contexts missing")?;
        let sources = task["source_id_by_card_id"]
            .as_object()
            .ok_or("frozen consumer card sources missing")?;
        let order = task["native_order"]
            .as_array()
            .ok_or("frozen consumer card order missing")?;
        let task_sources = capture["sources"]
            .as_array()
            .expect("verified sources")
            .iter()
            .filter(|source| source["task_id"] == supplied.task_id);
        if order.len() != sources.len()
            || order
                .iter()
                .zip(task_sources)
                .enumerate()
                .any(|(rank, (card, source))| {
                    card.as_str().and_then(|card| sources.get(card)) != source.get("source_id")
                        || source["result_index"] != rank + 1
                })
            || !captures
                .as_object()
                .is_some_and(|captures| captures.len() == order.len())
        {
            return Err("frozen consumer card source order mismatch".into());
        }
        requests.push(compose_pair_input(
            index,
            task,
            &supplied.critical_checks,
            &supplied.orders,
            captures,
        )?);
    }
    let pair_input = serde_json::to_vec(&json!(requests)).map_err(|error| error.to_string())?;
    let material = answer_pairs::prepare_material(&pair_input, &input.stage_uuid)?;
    let answer_material: Value =
        serde_json::from_slice(&material).map_err(|_| "invalid frozen answer material")?;
    let report = json!({
        "schema":"slopsearx-coverage-frozen-consumer-inputs/1","stage_uuid":input.stage_uuid,
        "pipeline_sha256":pipeline_pin,"input_sha256":input_pin,
        "capture_manifest_sha256":input.capture_manifest_sha256,
        "capture_inventory_sha256":capture_inventory_pin,
        "answer_pair_input_sha256":digest(&pair_input),
        "answer_task_material_sha256":digest(&material),"answer_task_material":answer_material,
        "provider_requests":0,"fresh_execution_authorized":false,"quality_credit":false,
    });
    Ok((report, pair_input))
}

pub(super) fn compose_pair_input(
    index: usize,
    task: &Value,
    critical_checks: &Value,
    orders: &Value,
    captures: &Value,
) -> Result<Value, String> {
    Ok(json!({
        "task_index":index + 1, "task_id":task["task_id"], "task_question":task["query"],
        "purpose":task["purpose"], "critical_checks":critical_checks, "card_ids":task["native_order"],
        "source_id_by_card_id":task["source_id_by_card_id"], "captures":captures,
        "expected_capture_inventory_sha256":digest(&canonical(captures)?),
        "orders":orders,
    }))
}

pub(super) fn write_output(value: &Value) -> Result<(), String> {
    let mut bytes = serde_json::to_vec(value).map_err(|error| error.to_string())?;
    bytes.push(b'\n');
    if bytes.len() > MAX_PIPELINE_BYTES {
        return Err("frozen pipeline output exceeds its byte bound".into());
    }
    std::io::stdout()
        .lock()
        .write_all(&bytes)
        .map_err(|error| error.to_string())
}

pub(super) fn consumer_cli(
    pipeline: &Path,
    pipeline_pin: &str,
    input: &Path,
    input_pin: &str,
    export_pair_input: bool,
) -> Result<(), String> {
    let (report, pair_input) = prepare_consumer(
        &read_bounded(pipeline, MAX_PIPELINE_BYTES)?,
        pipeline_pin,
        &read_bounded(input, MAX_CONSUMER_BYTES)?,
        input_pin,
    )?;
    if export_pair_input {
        if pair_input.len() > answer_pairs::MAX_INPUT_BYTES {
            return Err("frozen answer pair input exceeds its byte bound".into());
        }
        return std::io::stdout()
            .lock()
            .write_all(&pair_input)
            .map_err(|error| error.to_string());
    }
    write_output(&report)
}

#[cfg(all(test, unix))]
pub(super) mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn consumer_fixture(pipeline: &Value) -> (Value, Value) {
        let mut seen = BTreeSet::new();
        let mut artifacts = serde_json::Map::new();
        let mut rows = Vec::new();
        for source in pipeline["capture_manifest"]["sources"].as_array().unwrap() {
            let source_id = source["source_id"].as_str().unwrap();
            let mut row = source.clone();
            if !seen.insert(source_id) {
                row["status"] = json!("duplicate_url_not_attempted");
            } else if rows.is_empty() {
                let text = "Retained café 🦀 excerpt.";
                let hash = digest(text.as_bytes());
                let name = "context-0001.json";
                let artifact = json!({
                    "schema":"coverage-source-context/1","task_id":source["task_id"],"source_id":source_id,
                    "source_url":source["url"],"result_index":source["result_index"],
                    "title":source["title"],"engine":source["engine"],
                    "context":text,"context_sha256":hash,"context_characters":text.chars().count(),
                });
                let bytes = canonical_line(&artifact).unwrap();
                row["status"] = json!("captured");
                row["context_artifact"] = json!(name);
                row["context_artifact_sha256"] = json!(digest(&bytes));
                row["context_sha256"] = json!(hash);
                row["context_characters"] = json!(text.chars().count());
                artifacts.insert(name.into(), json!(String::from_utf8(bytes).unwrap()));
            } else {
                row["status"] = json!("http_error");
            }
            rows.push(row);
        }
        let inventory = json!({
            "schema":"coverage-source-capture-inventory/1","stage_uuid":pipeline["stage_uuid"],
            "status":"complete-with-source-failures","source_manifest_sha256":pipeline["capture_manifest_sha256"],"sources":rows,
        });
        let input = json!({
            "stage_uuid":pipeline["stage_uuid"],"capture_manifest_sha256":pipeline["capture_manifest_sha256"],
            "capture":{"stage_uuid":pipeline["stage_uuid"],"context_artifacts":artifacts},
            "tasks":pipeline["tasks"].as_array().unwrap().iter().map(|task| {
                let order = task["native_order"].as_array().unwrap();
                json!({
                    "task_id":task["task_id"],"critical_checks":[{"id":"check1","description":"Check the retained source"}],
                    "orders":{"w0":order,"candidate":order.iter().rev().collect::<Vec<_>>()},
                })
            }).collect::<Vec<_>>(),
        });
        (input, inventory)
    }

    pub(crate) fn assert_complete_collection_flows_to_paired_material(pipeline: &Value) {
        let (input, inventory) = consumer_fixture(pipeline);
        let pipeline_raw = serde_json::to_vec(pipeline).unwrap();
        let pipeline_pin = digest(&pipeline_raw);
        let run = |mut input: Value, inventory: &Value| {
            let bytes = canonical_line(inventory).unwrap();
            input["capture"]["inventory_sha256"] = json!(digest(&bytes));
            input["capture"]["inventory_json"] = json!(String::from_utf8(bytes).unwrap());
            let raw = canonical(&input).unwrap();
            prepare_consumer(&pipeline_raw, &pipeline_pin, &raw, &digest(&raw))
        };
        assert_eq!(pipeline["provider_requests"], 0);
        assert_eq!(pipeline["admission_created"], false);
        assert_eq!(pipeline["tasks"][0]["native_order"], json!(["c0", "c1"]));
        assert!(
            pipeline["card_count"].as_u64().unwrap() > pipeline["source_count"].as_u64().unwrap()
        );
        let (result, pair_input) = run(input.clone(), &inventory).unwrap();
        assert_eq!(result["answer_pair_input_sha256"], digest(&pair_input));
        assert_eq!(
            answer_pairs::prepare_material(&pair_input, pipeline["stage_uuid"].as_str().unwrap())
                .unwrap(),
            canonical(&result["answer_task_material"]).unwrap(),
        );
        assert_eq!(result["fresh_execution_authorized"], false);
        assert_eq!(result["provider_requests"], 0);
        let tasks = result["answer_task_material"]["tasks"].as_array().unwrap();
        assert_eq!(tasks.len(), 8);
        let source = &pipeline["capture_manifest"]["sources"][0]["source_id"];
        for (task, projected) in tasks.iter().zip(pipeline["tasks"].as_array().unwrap()) {
            assert_eq!(task["task_id"], projected["task_id"]);
            assert_eq!(task["answers"].as_array().unwrap().len(), 2);
            assert_eq!(task["answers"][0]["delivered_source_ids"], json!([source]));
            let candidate_sources = if projected["native_order"].as_array().unwrap().len() > 10 {
                json!([])
            } else {
                json!([source])
            };
            assert_eq!(
                task["answers"][1]["delivered_source_ids"],
                candidate_sources
            );
        }
        assert_eq!(
            result["answer_task_material_sha256"],
            digest(&canonical(&result["answer_task_material"]).unwrap())
        );

        let mut reordered = inventory.clone();
        reordered["sources"].as_array_mut().unwrap().swap(0, 1);
        assert_eq!(
            run(input.clone(), &reordered).unwrap_err(),
            "frozen capture source order or provenance mismatch"
        );
        let mut bad = input.clone();
        bad["tasks"][0]["orders"]["w0"] = json!(["c0", "c0"]);
        assert!(
            run(bad, &inventory)
                .unwrap_err()
                .contains("invalid paired answer order")
        );
        let mut bad = input.clone();
        bad["tasks"].as_array_mut().unwrap().swap(0, 1);
        assert_eq!(
            run(bad, &inventory).unwrap_err(),
            "frozen consumer task order mismatch"
        );
        let mut bad = input.clone();
        bad["capture"]["context_artifacts"]["context-0001.json"] = json!("unsealed context");
        assert_eq!(
            run(bad, &inventory).unwrap_err(),
            "capture context artifact bound or pin"
        );
        let mut missing_pin = inventory.clone();
        missing_pin["sources"][0]["context_artifact_sha256"] = Value::Null;
        assert_eq!(
            run(input.clone(), &missing_pin).unwrap_err(),
            "frozen capture ownership or artifact pin mismatch"
        );
        let mut wrong_manifest = input.clone();
        wrong_manifest["capture_manifest_sha256"] = json!("0".repeat(64));
        assert_eq!(
            run(wrong_manifest, &inventory).unwrap_err(),
            "frozen consumer capture manifest binding mismatch"
        );
        assert_eq!(
            prepare_consumer(&pipeline_raw, &"0".repeat(64), b"{}", &digest(b"{}")).unwrap_err(),
            "frozen consumer external input pin mismatch"
        );

        if let Some(directory) = std::env::var_os("SSX_FROZEN_PIPELINE_DIFFERENTIAL_DIR") {
            let path = Path::new(&directory);
            let inventory_bytes = canonical_line(&inventory).unwrap();
            let mut input = input;
            input["capture"]["inventory_sha256"] = json!(digest(&inventory_bytes));
            input["capture"]["inventory_json"] = json!(String::from_utf8(inventory_bytes).unwrap());
            for (name, value) in [
                ("pipeline.json", pipeline),
                ("consumer.json", &input),
                ("expected.json", &result),
            ] {
                std::fs::write(path.join(name), serde_json::to_vec(value).unwrap()).unwrap();
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::selector_inputs::project_cards;

    fn result(task: usize, index: usize) -> Value {
        json!({
            "url": format!("https://example.test/D-R{task:02}/card/{index}"),
            "title": format!("Synthetic card {index}"),
            "content": format!("Visible result description {index}"),
            "engine": "github", "engines": ["wikipedia", "github"],
            "payload": {"kind": "test", "nested": [1, "two"]},
        })
    }

    fn append(pipeline: &mut Pipeline, task: usize, results: &[Value]) -> Result<(), String> {
        let cards = project_cards(results)?;
        let bindings: Vec<_> = cards
            .iter()
            .zip(results)
            .map(|(card, row)| {
                json!({
                    "card_id": card.id,
                    "canonical_public_url": capture_url(row["url"].as_str().unwrap()).unwrap(),
                })
            })
            .collect();
        let order: Vec<_> = cards.iter().map(|card| &card.id).collect();
        pipeline.add(
            &json!({
                "task_id": format!("D-R{task:02}"),
                "pool_plan": {"band": "research_41_80", "engines": ["arxiv", "github", "openalex", "wikipedia"]},
            }),
            &json!({"operation": {"canonical_response": {"results": results}}}),
            &json!({"capture_bindings": bindings, "candidates": &cards, "incumbent_order": order}),
        )
    }

    fn build(pool_size: usize, changed_content: Option<&str>) -> Value {
        let mut pipeline = Pipeline::default();
        for task in 1..=8 {
            let mut rows: Vec<_> = (0..pool_size).map(|index| result(task, index)).collect();
            if let Some(content) = changed_content.filter(|_| task == 1) {
                rows[0]["content"] = json!(content);
            }
            append(&mut pipeline, task, &rows).unwrap();
        }
        pipeline
            .finish_saved(&json!({"stage": "development"}), &json!({}))
            .unwrap()
    }

    #[test]
    fn frozen_projection_preserves_full_pools_hashes_and_canonical_uniqueness() {
        let output = build(80, None);
        assert_eq!(output["card_count"], 640);
        assert_eq!(output["source_count"], 640);
        assert_eq!(output["tasks"].as_array().unwrap().len(), 8);
        for task in output["tasks"].as_array().unwrap() {
            assert_eq!(task["cards"].as_array().unwrap().len(), 80);
            assert_eq!(task["native_order"][0], "c0");
            assert_eq!(task["native_order"][79], "c79");
        }

        let original = build(3, None);
        let replay = build(3, None);
        assert_eq!(
            canonical_line(&original["capture_manifest"]).unwrap(),
            canonical_line(&replay["capture_manifest"]).unwrap()
        );
        assert_eq!(
            original["card_bindings_sha256"],
            replay["card_bindings_sha256"]
        );
        let changed = build(3, Some("different snippet"));
        let original_card = &original["tasks"][0]["cards"][0];
        let changed_card = &changed["tasks"][0]["cards"][0];
        assert_ne!(
            original_card["full_metadata_sha256"],
            changed_card["full_metadata_sha256"]
        );
        assert_ne!(
            original_card["ranking_projection_sha256"],
            changed_card["ranking_projection_sha256"]
        );

        let mut duplicate = vec![result(1, 0), result(1, 1), result(1, 2)];
        duplicate[1]["url"] = json!("https://example.test/D-R01/card/0?utm_campaign=duplicate");
        assert_eq!(
            append(&mut Pipeline::default(), 1, &duplicate).unwrap_err(),
            "duplicate canonical URL within a frozen pool"
        );
    }
}
