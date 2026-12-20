//! Reconstruct scoring inputs from a complete retained profile-2 operator run.
use super::{
    answer_pairs, answer_replay,
    answer_wire::Bindings,
    capture_schedule::validate_unique_json_keys,
    frozen_request_ledger::canonical_body,
    operator_inputs::{PoolInputMode, VerifiedOperatorInputs},
    operator_stage::PHASES,
    private_artifacts::read_pinned_file,
    response_archive,
    retained_pairs::{self, EvidencePins, PairArtifacts, private_child},
    transport::{digest, is_digest},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
};

pub(super) const INPUT_SCHEMA: &str = "slopsearx-coverage-retained-evaluation-input/1";
const JSON_LIMIT: usize = 4_000_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    schema: String,
    operator_output: PathBuf,
    operator_report_sha256: String,
    pair_input_sha256: String,
    answer_terminal_sha256: String,
}

fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    value[key]
        .as_str()
        .ok_or_else(|| format!("retained evaluation missing {key}"))
}

fn pin<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    text(value, key).and_then(|pin| {
        if is_digest(pin) {
            Ok(pin)
        } else {
            Err(format!("invalid retained evaluation {key}"))
        }
    })
}

fn rows<'a>(value: &'a Value, name: &str) -> Result<&'a [Value], String> {
    value[name]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| format!("retained evaluation missing {name} inventory"))
}

fn decode(bytes: &[u8]) -> Result<Value, String> {
    validate_unique_json_keys(bytes)?;
    serde_json::from_slice(bytes).map_err(|_| "retained evaluation JSON invalid".into())
}

fn read(path: &Path, expected: &str, line: bool) -> Result<Value, String> {
    let raw = read_pinned_file(path, expected, JSON_LIMIT, true)?;
    let body = if line {
        raw.strip_suffix(b"\n")
            .ok_or("retained evaluation receipt missing final newline")?
    } else {
        &raw
    };
    let text =
        std::str::from_utf8(body).map_err(|_| "retained evaluation receipt must be UTF-8")?;
    let canonical = ssx_json::canonical_json_text(text, ssx_json::JsonProfile::Utf8Compact)
        .map_err(|_| "retained evaluation artifact JSON invalid")?;
    if canonical != body {
        return Err("retained evaluation artifact is not canonical".into());
    }
    decode(body)
}

fn phase_evidence(input: &Input, report: &Value) -> Result<Map<String, Value>, String> {
    let phases = rows(report, "phases")?;
    if phases.len() != PHASES.len() {
        return Err("retained operator phase inventory incomplete".into());
    }
    phases
        .iter()
        .zip(PHASES)
        .map(|(phase, name)| {
            let file = format!("phase-{name}.json");
            if phase["phase"] != *name
                || phase["status"] != "evidence-retained"
                || phase["file"] != file
            {
                return Err("retained operator phase order or disposition invalid".into());
            }
            let data = read(
                &input.operator_output.join(file),
                pin(phase, "sha256")?,
                true,
            )?;
            Ok(((*name).to_owned(), data))
        })
        .collect()
}

fn answer_projection(
    verified: &VerifiedOperatorInputs,
    report: &Value,
    answer_pin: &str,
    material: &Value,
    material_raw: &[u8],
) -> Result<Value, String> {
    let stage = text(&verified.config, "stage_uuid")?;
    let dirs = &verified.checkout.directories;
    let root = private_child(&dirs["answer_results"], &[])?;
    let terminal_name = format!("{stage}.answer-terminal-inventory.json");
    let correction = root.join(format!("{stage}.answer-terminal-correction.json"));
    if !matches!(fs::symlink_metadata(correction), Err(error) if error.kind() == io::ErrorKind::NotFound)
    {
        return Err("retained answer terminal correction present or unavailable".into());
    }
    let terminal = read(&root.join(terminal_name), answer_pin, false)?;
    let controls = &terminal["execution_control_attestation"];
    let tasks = rows(material, "tasks")?;
    let operations = rows(&terminal, "operations")?;
    let requests = rows(controls, "operations")?;
    let expected_count = tasks.len() * 2 + 2;
    if terminal["schema"] != "coverage-answer-stage-result/1"
        || terminal["status"] != "complete-structurally-valid-not-semantically-graded"
        || terminal.get("terminal_reason") != Some(&Value::Null)
        || terminal["semantic_grade"].as_bool() != Some(false)
        || terminal["stage_uuid"] != stage
        || terminal["source_revision"] != verified.checkout.source_revision
        || terminal["protocol_sha256"] != verified.artifact_sha256["protocol"]
        || terminal["cohorts_sha256"] != verified.artifact_sha256["cohorts"]
        || terminal["owned_http_calls"].as_u64() != Some(expected_count as u64)
        || controls["schema"] != "coverage-native-answer-execution-controls/1"
        || controls["operation_plan_sha256"] != terminal["answer_manifest_sha256"]
        || controls["native_transport_sha256"] != report["executable_sha256"]
        || operations.len() != expected_count
        || requests.len() != expected_count
    {
        return Err("retained answer terminal identity or inventory mismatch".into());
    }
    let mut ids = vec!["readiness-1".to_owned(), "readiness-2".to_owned()];
    for task in tasks {
        let id = text(task, "task_id")?;
        for arm in ["w0", "candidate"] {
            ids.push(format!("answer-{id}-{arm}"));
        }
    }
    let compiled = answer_pairs::compile_registered_material(material_raw)?;
    if compiled.len() != expected_count {
        return Err("retained answer request reconstruction incomplete".into());
    }
    let bindings = Bindings {
        stage_uuid: stage.to_owned(),
        source_revision: verified.checkout.source_revision.clone(),
        protocol_sha256: pin(&terminal, "protocol_sha256")?.to_owned(),
        cohorts_sha256: pin(&terminal, "cohorts_sha256")?.to_owned(),
        operation_manifest_sha256: pin(&terminal, "answer_manifest_sha256")?.to_owned(),
        endpoint_sha256: pin(&terminal, "endpoint_sha256")?.to_owned(),
        resolved_destination_sha256: pin(&terminal, "resolved_destination_sha256")?.to_owned(),
        endpoint_security_mode: text(&terminal, "endpoint_security_mode")?.to_owned(),
        operation_ids: ids,
    };
    let archive = private_child(&dirs["answer_archive"], &[])?;
    let slots: BTreeSet<_> = bindings.operation_ids.iter().map(String::as_str).collect();
    response_archive::verify_stage_slots(&archive, stage, &slots)?;
    let mut answers = Vec::with_capacity(expected_count - 2);
    for (index, ((operation, request), id)) in operations
        .iter()
        .zip(requests)
        .zip(&bindings.operation_ids)
        .enumerate()
    {
        let pair_index = index.checked_sub(2);
        let task = pair_index.map(|index| &tasks[index / 2]);
        let arm = pair_index
            .zip(task)
            .map(|(index, task)| &task["answers"][index % 2]);
        let neutral_id = Value::String(format!("neutral-{}", index + 1));
        let (task_id, arm_id, status) = match (task, arm) {
            (Some(task), Some(arm)) => (&task["task_id"], &arm["arm"], "answer-structurally-valid"),
            _ => (&neutral_id, &Value::Null, "readiness-complete"),
        };
        if operation["operation_id"] != *id
            || request["operation_id"] != *id
            || operation["task_id"] != *task_id
            || operation["arm"] != *arm_id
            || request["sequence"].as_u64() != Some(index as u64 + 1)
            || request["transport_dispatch_count"].as_u64() != Some(1)
            || operation["status"] != status
            || !operation["http_status"]
                .as_u64()
                .is_some_and(|code| (200..300).contains(&code))
        {
            return Err("retained answer operation order or completion mismatch".into());
        }
        let archive_pin = pin(operation, "archive_receipt_sha256")?;
        let request_pin = pin(request, "request_sha256")?;
        if compiled[index]["operation_id"] != *id
            || digest(text(&compiled[index], "request_json")?.as_bytes()) != request_pin
        {
            return Err("retained answer wire request differs from regenerated material".into());
        }
        let (result, receipt) = answer_replay::replay_registered_archive(
            &archive,
            archive_pin,
            &bindings,
            id,
            request_pin,
            task,
            arm,
        )?;
        if operation["response_sha256"] != receipt.response_body_sha256
            || operation["http_status"] != receipt.http_status
            || operation["response_bytes"] != receipt.response_body_bytes
            || result["status"] != status
            || result["usage_status"] != operation["usage_status"]
        {
            return Err("retained answer archive result mismatch".into());
        }
        if let (Some(task), Some(arm)) = (task, arm) {
            let answer = text(&result, "answer_json")?;
            let answer_pin = pin(operation, "answer_sha256")?;
            let raw = read_pinned_file(
                &root.join(format!("{stage}.{id}.answer.json")),
                answer_pin,
                super::answer_wire::MAX_RESPONSE,
                true,
            )?;
            if answer.as_bytes() != raw
                || operation["structural_receipt_sha256"] != result["structural_receipt_sha256"]
            {
                return Err("retained answer bytes differ from the native response replay".into());
            }
            answers.push(json!({
                "task_id":task_id, "arm":arm_id, "operation_id":id,
                "answer_sha256":answer_pin, "response_sha256":operation["response_sha256"],
                "archive_receipt_sha256":archive_pin, "wire_request_sha256":request_pin,
                "input_sha256":pin(arm, "body_sha256")?, "catalog_sha256":pin(task, "catalog_sha256")?,
                "delivered_source_ids":arm["delivered_source_ids"],
                "delivered_evidence_ids":arm["delivered_evidence_ids"],
                "words":result["words"],
            }));
        }
    }
    Ok(json!(answers))
}

fn project_tasks(pairs: &PairArtifacts, material: &Value) -> Result<Value, String> {
    let pair_doc = decode(&pairs.pair_bytes)?;
    let pair_rows = pair_doc.as_array().ok_or("retained pairs missing")?;
    let tasks = rows(material, "tasks")?;
    if pair_rows.len() != tasks.len() || pairs.acquired.len() != tasks.len() + 5 {
        return Err("retained material task inventory mismatch".into());
    }
    let tasks = pair_rows.iter().zip(tasks).zip(&pairs.acquired).map(|((pair, task), source)| {
        if pair["task_id"] != task["task_id"] || source["operation_id"] != task["task_id"]
            || source["kind"] != "research" {
            return Err("retained material task identity mismatch".into());
        }
        let catalog = STANDARD.decode(text(task, "catalog_base64")?)
            .map_err(|_| "retained material catalog encoding invalid")?;
        if digest(&catalog) != pin(task, "catalog_sha256")? {
            return Err("retained material catalog digest mismatch".into());
        }
        let catalog = decode(&catalog)?;
        let catalog = catalog.as_object().ok_or("retained material catalog invalid")?
            .iter().map(|(code, entry)| Ok((code.clone(), json!({
                "code":code, "original_evidence_id":text(entry, "original_evidence_id")?,
                "source_id":text(entry, "source_id")?, "passage_sha256":pin(entry, "passage_sha256")?,
            }))))
            .collect::<Result<Map<_, _>, String>>()?;
        Ok(json!({
            "task_id":task["task_id"], "card_ids":pair["card_ids"], "facets":source["facets"],
            "snapshot_sha256":pin(source, "snapshot_sha256")?,
            "critical_checks":task["critical_checks"], "source_id_by_card_id":pair["source_id_by_card_id"],
            "catalog_sha256":task["catalog_sha256"], "catalog":catalog,
        }))
    }).collect::<Result<Vec<_>, String>>()?;
    Ok(json!(tasks))
}

pub(super) async fn derive(
    verified: &VerifiedOperatorInputs,
    raw: &[u8],
    input_sha256: &str,
) -> Result<Value, String> {
    let input: Input =
        serde_json::from_slice(raw).map_err(|_| "invalid retained evaluation input")?;
    if input.schema != INPUT_SCHEMA || verified.pool_mode != PoolInputMode::FrozenPool {
        return Err("retained evaluation requires a registered frozen profile-2 stage".into());
    }
    let root = private_child(&input.operator_output, &[])?;
    let report = read(
        &root.join("operator-execution.json"),
        &input.operator_report_sha256,
        true,
    )?;
    if report["schema"] != "coverage-native-operator-execution/1"
        || report["status"] != "awaiting-independent-verification"
        || report["stage_uuid"] != verified.config["stage_uuid"]
        || report["source_revision"] != verified.checkout.source_revision
        || report["config_sha256"] != verified.config_sha256
        || report["authority_created"].as_bool() != Some(false)
        || report["quality_credit"].as_bool() != Some(false)
    {
        return Err("retained execution report does not identify the verified operator run".into());
    }
    let phases = phase_evidence(&input, &report)?;
    let evidence = EvidencePins::read(
        &root.join("retained-pair-input.json"),
        &input.pair_input_sha256,
        &verified.config,
    )?;
    let pairs = retained_pairs::prepare(verified, &evidence, &input.pair_input_sha256).await?;
    let pair_receipt = decode(&pairs.receipt)?;
    let material_pin = digest(&pairs.material);
    if phases["reference-closure"]["reference_grade_receipt_sha256"]
        != pair_receipt["reference_grade_receipt_sha256"]
        || phases["paired-answer-material"]["answer_task_material_sha256"] != material_pin
        || phases["paired-answer-material"]["answer_pairs_input_sha256"]
            != digest(&pairs.pair_bytes)
        || phases["paired-answer-material"]["answer_source_reference_sha256"]
            != digest(&pairs.source_reference)
        || phases["paired-answer-material"]["retained_pair_receipt_sha256"]
            != digest(&pairs.receipt)
        || phases["answer-execution"]["execution"]["result_sha256"] != input.answer_terminal_sha256
    {
        return Err(
            "retained material or answer terminal differs from the sealed operator phases".into(),
        );
    }
    let material = decode(&pairs.material)?;
    let answers = answer_projection(
        verified,
        &report,
        &input.answer_terminal_sha256,
        &material,
        &pairs.material,
    )?;
    let stage = text(&report, "stage_uuid")?;
    let collection = private_child(
        &verified.checkout.directories["stage_inventory"],
        &[stage, "collection"],
    )?;
    let mut navigation = Map::new();
    for row in pairs
        .acquired
        .iter()
        .filter(|row| row["kind"] == "navigation")
    {
        let task_id = text(row, "operation_id")?;
        let pool = collection.join(format!("pool-{}.json", digest(task_id.as_bytes())));
        let raw = read_pinned_file(&pool, pin(row, "snapshot_sha256")?, JSON_LIMIT, true)?;
        let pool = decode(canonical_body(&raw)?.as_bytes())?;
        let urls = rows(&pool["operation"]["canonical_response"], "results")?
            .iter()
            .map(|card| text(card, "url"))
            .collect::<Result<Vec<_>, _>>()?;
        let first = urls
            .first()
            .ok_or("retained navigation acquisition empty")?;
        let top = pairs.selector["navigation_top_card"][task_id].as_str();
        navigation.insert(
            task_id.to_owned(),
            json!({
                "acquired_urls":urls, "candidate_top1_url":first,
                "w0_rank_one":top.map(|id| id == pool["native_order"][0]),
            }),
        );
    }
    Ok(json!({
        "schema":"slopsearx-coverage-retained-evaluation-derivation/1",
        "stage_uuid":report["stage_uuid"], "packet_stage_uuid":verified.config["packet_stage_uuid"],
        "source_revision":report["source_revision"],
        "source_closure_sha256":verified.artifact_sha256["qualified_source_closure"],
        "config_sha256":report["config_sha256"], "executable_sha256":pin(&report, "executable_sha256")?,
        "retained_input_sha256":input_sha256, "pool_input_mode":verified.pool_mode.as_str(),
        "protocol_sha256":verified.artifact_sha256["protocol"], "cohorts_sha256":verified.artifact_sha256["cohorts"],
        "reference_grade_receipt_sha256":pair_receipt["reference_grade_receipt_sha256"],
        "selector_terminal_sha256":pair_receipt["selector_terminal_sha256"],
        "capture_inventory_sha256":pair_receipt["capture_inventory_sha256"],
        "answer_material_sha256":material_pin, "answer_terminal_sha256":input.answer_terminal_sha256,
        "tasks":project_tasks(&pairs, &material)?, "answers":answers,
        "selector":pairs.selector, "navigation":navigation,
        "provider_requests":0, "authority_created":false, "quality_credit":false,
    }))
}
