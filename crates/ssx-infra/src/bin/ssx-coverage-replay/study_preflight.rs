//! Offline verification of externally sealed study inputs. This module grants no authority.
use super::{
    acquisition::valid_uuid,
    coverage_request,
    coverage_response::UniqueMap,
    intent_replay,
    operator_checkout::valid_revision,
    selector_stage,
    transport::{digest, is_digest},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json, value::RawValue};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::Read,
    path::Path,
};

const MAX_FIELD_BYTES: usize = 64_000_000;
const MAX_DECODED_BYTES: usize = 128_000_000;
const MAX_ENVELOPE_BYTES: usize = 192_000_000;
const PINS: [&str; 11] = [
    "protocol",
    "qualified_source_closure",
    "coverage_source",
    "production_rerank_source",
    "dependency_lock",
    "task_input_manifest",
    "source_capture_manifest",
    "reference_manifest",
    "answer_assessment_plan",
    "acquisition_plan",
    "capture_plan",
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    registration_base64: String,
    expected_registration_sha256: String,
    expected_stage_uuid: String,
    forbidden_stage_uuids: Vec<String>,
    expected_source_revision: String,
    observed_source_revision: String,
    materials_base64: BTreeMap<String, String>,
    expected_pins: BTreeMap<String, String>,
    acquisition_plan_base64: String,
    capture_plan_base64: String,
    task_ids: Vec<String>,
    navigation_skip_reasons: Vec<Option<String>>,
    development_receipt_base64: Option<String>,
    expected_development_receipt_sha256: Option<String>,
    expected_development_stage_uuid: Option<String>,
    band_companion_base64: Option<String>,
    expected_band_companion_sha256: Option<String>,
    expected_source_pins: Option<BTreeMap<String, String>>,
}

fn decoded_size(raw: &str, limit: usize) -> Result<usize, String> {
    if !raw.len().is_multiple_of(4) {
        return Err("input-base64".into());
    }
    // For canonical padded Base64 only the final quantum can have padding.
    // The decoder still verifies the alphabet, padding, and unused bits.
    let padding = usize::from(raw.ends_with('=')) + usize::from(raw.ends_with("=="));
    let bytes = raw.len() / 4 * 3 - padding;
    if bytes > limit {
        return Err("input-size".into());
    }
    Ok(bytes)
}

fn check_decode_budget(input: &Input, limit: usize) -> Result<(), String> {
    let envelope_fields = [
        Some(input.registration_base64.as_str()),
        Some(input.acquisition_plan_base64.as_str()),
        Some(input.capture_plan_base64.as_str()),
        input.development_receipt_base64.as_deref(),
        input.band_companion_base64.as_deref(),
    ];
    let mut total = 0usize;
    for field in envelope_fields
        .into_iter()
        .flatten()
        .chain(input.materials_base64.values().map(String::as_str))
    {
        total = total
            .checked_add(decoded_size(field, MAX_FIELD_BYTES)?)
            .filter(|total| *total <= limit)
            .ok_or("preflight-decoded-size")?;
    }
    Ok(())
}

fn decode(raw: &str) -> Result<Vec<u8>, String> {
    // Allocate only the already-budgeted decoded length. STANDARD checks
    // canonical padding and unused bits without a second encoding pass.
    let len = decoded_size(raw, MAX_FIELD_BYTES)?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(len)
        .map_err(|_| "preflight-material-allocation")?;
    bytes.resize(len, 0);
    let written = STANDARD
        .decode_slice(raw, &mut bytes)
        .map_err(|_| "input-base64")?;
    if written != len {
        return Err("input-base64".into());
    }
    Ok(bytes)
}

fn envelope_size(bytes: u64) -> Result<usize, String> {
    usize::try_from(bytes)
        .ok()
        .filter(|size| *size <= MAX_ENVELOPE_BYTES)
        .ok_or_else(|| "preflight-envelope-size".into())
}

fn read_envelope(path: &Path) -> Result<Vec<u8>, String> {
    let metadata = path.metadata().map_err(|error| error.to_string())?;
    if !metadata.is_file() {
        return Err("preflight-envelope-regular-file".into());
    }
    envelope_size(metadata.len())?;
    let mut file = File::open(path).map_err(|error| error.to_string())?;
    let metadata = file.metadata().map_err(|error| error.to_string())?;
    if !metadata.is_file() {
        return Err("preflight-envelope-regular-file".into());
    }
    let len = envelope_size(metadata.len())?;
    let mut raw = Vec::new();
    raw.try_reserve_exact(len)
        .map_err(|_| "preflight-envelope-allocation")?;
    raw.resize(len, 0);
    file.read_exact(&mut raw)
        .map_err(|error| error.to_string())?;
    if file.read(&mut [0]).map_err(|error| error.to_string())? != 0 {
        return Err("preflight-envelope-size-changed".into());
    }
    Ok(raw)
}

// Scan structure once before serde constructs any owned containers. Strings
// and number tokens are individually checked by serde_json. No ancestor
// retains a copy of a descendant's raw bytes.
const MAX_JSON_DEPTH: usize = 100;
const MAX_JSON_NODES: usize = 1_000_000;
const MAX_JSON_KEY_BYTES: usize = 1_024;
const MAX_JSON_KEY_TOTAL: usize = 4_000_000;
const MAX_JSON_STRING_BYTES: usize = MAX_FIELD_BYTES.div_ceil(3) * 4 + 2;
const MAX_JSON_NUMBER_BYTES: usize = 4_301;

struct JsonScanner<'a> {
    raw: &'a [u8],
    at: usize,
    nodes_left: usize,
    key_bytes_left: usize,
    protocol: bool,
}

impl<'a> JsonScanner<'a> {
    fn whitespace(&mut self) {
        while self
            .raw
            .get(self.at)
            .is_some_and(|b| matches!(b, b' ' | b'\n' | b'\r' | b'\t'))
        {
            self.at += 1;
        }
    }

    fn consume(&mut self, byte: u8) -> bool {
        if self.raw.get(self.at) == Some(&byte) {
            self.at += 1;
            true
        } else {
            false
        }
    }

    fn string(&mut self, key: bool) -> Result<String, String> {
        let start = self.at;
        if !self.consume(b'"') {
            return Err("json-string-invalid".into());
        }
        loop {
            if self.at - start > MAX_JSON_STRING_BYTES
                || (key && self.at - start > MAX_JSON_KEY_BYTES * 6 + 2)
            {
                return Err("json-string-limit".into());
            }
            match self.raw.get(self.at) {
                Some(b'"') => {
                    self.at += 1;
                    return serde_json::from_slice(&self.raw[start..self.at])
                        .map_err(|_| "json-string-invalid".into());
                }
                Some(b'\\') => {
                    self.at = self
                        .at
                        .checked_add(2)
                        .filter(|at| *at <= self.raw.len())
                        .ok_or("json-string-invalid")?;
                }
                Some(_) => self.at += 1,
                None => return Err("json-string-invalid".into()),
            }
        }
    }

    fn value(&mut self, depth: usize) -> Result<(), String> {
        if depth > MAX_JSON_DEPTH {
            return Err("json-depth-limit".into());
        }
        self.nodes_left = self.nodes_left.checked_sub(1).ok_or("json-node-limit")?;
        self.whitespace();
        match self.raw.get(self.at).copied() {
            Some(b'{') => {
                self.at += 1;
                self.whitespace();
                if self.consume(b'}') {
                    return Ok(());
                }
                let mut keys = BTreeSet::new();
                loop {
                    self.whitespace();
                    let key = self.string(true)?;
                    if key.len() > MAX_JSON_KEY_BYTES {
                        return Err("json-key-limit".into());
                    }
                    self.key_bytes_left = self
                        .key_bytes_left
                        .checked_sub(key.len())
                        .ok_or("json-key-limit")?;
                    if !keys.insert(key) {
                        return Err("json-duplicate-key".into());
                    }
                    self.whitespace();
                    if !self.consume(b':') {
                        return Err("json-invalid".into());
                    }
                    self.value(depth + 1)?;
                    self.whitespace();
                    if self.consume(b'}') {
                        break;
                    }
                    if !self.consume(b',') {
                        return Err("json-invalid".into());
                    }
                }
            }
            Some(b'[') => {
                self.at += 1;
                self.whitespace();
                if self.consume(b']') {
                    return Ok(());
                }
                loop {
                    self.value(depth + 1)?;
                    self.whitespace();
                    if self.consume(b']') {
                        break;
                    }
                    if !self.consume(b',') {
                        return Err("json-invalid".into());
                    }
                }
            }
            Some(b'"') => {
                self.string(false)?;
            }
            Some(b'-' | b'0'..=b'9') => {
                let start = self.at;
                while self.raw.get(self.at).is_some_and(|b| {
                    !matches!(b, b',' | b']' | b'}' | b' ' | b'\n' | b'\r' | b'\t')
                }) {
                    self.at += 1;
                }
                let token = &self.raw[start..self.at];
                if token.len() > MAX_JSON_NUMBER_BYTES {
                    return Err("json-number-limit".into());
                }
                let number: &RawValue =
                    serde_json::from_slice(token).map_err(|_| "json-number-invalid")?;
                if !matches!(number.get().as_bytes().first(), Some(b'-' | b'0'..=b'9')) {
                    return Err("json-number-invalid".into());
                }
                if self.protocol {
                    let text = number.get();
                    if text.bytes().any(|b| matches!(b, b'.' | b'e' | b'E')) {
                        if !text.parse::<f64>().is_ok_and(f64::is_finite) {
                            return Err("protocol-number-invalid".into());
                        }
                    } else if text.trim_start_matches('-').len() > 4300 {
                        return Err("protocol-integer-limit".into());
                    }
                }
            }
            Some(b'n' | b't' | b'f') => {
                let literal: &[u8] = match self.raw[self.at] {
                    b'n' => b"null",
                    b't' => b"true",
                    _ => b"false",
                };
                if !self.raw[self.at..].starts_with(literal) {
                    return Err("json-invalid".into());
                }
                self.at += literal.len();
            }
            _ => return Err("json-invalid".into()),
        }
        Ok(())
    }
}

fn validate_json(raw: &[u8], protocol: bool) -> Result<(), String> {
    let mut scanner = JsonScanner {
        raw,
        at: 0,
        nodes_left: MAX_JSON_NODES,
        key_bytes_left: MAX_JSON_KEY_TOTAL,
        protocol,
    };
    scanner.value(0)?;
    scanner.whitespace();
    if scanner.at != raw.len() {
        return Err("json-invalid".into());
    }
    Ok(())
}

fn parse(raw: &[u8]) -> Result<Value, String> {
    if raw.len() > MAX_FIELD_BYTES {
        return Err("json-size".into());
    }
    validate_json(raw, false)?;
    serde_json::from_slice(raw).map_err(|_| "json-invalid".into())
}

fn keys(value: &Value, expected: &[&str]) -> bool {
    value.as_object().is_some_and(|obj| {
        obj.len() == expected.len() && expected.iter().all(|key| obj.contains_key(*key))
    })
}

fn str_eq(value: &Value, expected: &str) -> bool {
    value.as_str() == Some(expected)
}

fn valid_task_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 96
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

fn string_list(value: &Value) -> Result<Vec<&str>, String> {
    value
        .as_array()
        .ok_or("string-list")?
        .iter()
        .map(|v| v.as_str().ok_or_else(|| "string-list".into()))
        .collect()
}

fn verify_manifest(raw: &[u8], stage: &str, tasks: &[String]) -> Result<(), String> {
    let doc = parse(raw)?;
    if !keys(
        &doc,
        &["schema", "stage_uuid", "research_tasks", "navigation_tasks"],
    ) || !str_eq(&doc["schema"], "coverage-study-input-manifest/1")
        || !str_eq(&doc["stage_uuid"], stage)
        || intent_replay::canonical(&doc)? != raw
    {
        return Err("input-manifest-schema-or-canonical".into());
    }
    let research = doc["research_tasks"]
        .as_array()
        .filter(|v| v.len() == 8)
        .ok_or("input-research-task-count")?;
    let navigation = doc["navigation_tasks"]
        .as_array()
        .filter(|v| v.len() == 5)
        .ok_or("input-navigation-task-count")?;
    let mut large = 0;
    for (task, id) in research.iter().zip(&tasks[..8]) {
        if !keys(
            task,
            &[
                "task_id",
                "query",
                "purpose",
                "facets",
                "candidates",
                "incumbent_order",
                "compiled_request_sha256",
            ],
        ) || !str_eq(&task["task_id"], id)
        {
            return Err("input-research-task-shape".into());
        }
        let input = json!({"query":task["query"], "purpose":task["purpose"], "facets":task["facets"], "candidates":task["candidates"], "incumbent_order":task["incumbent_order"]});
        let (body, selection) = coverage_request::compile_manifest_input(input)
            .map_err(|_| "input-research-task-invalid")?;
        if !str_eq(&task["compiled_request_sha256"], &digest(&body)) {
            return Err("input-compiled-request-mismatch".into());
        }
        large += usize::from(selection.candidate_ids.len() >= 41);
    }
    if large < 4 {
        return Err("input-large-pool-minimum".into());
    }
    for (task, id) in navigation.iter().zip(&tasks[8..]) {
        if !keys(
            task,
            &[
                "task_id",
                "query",
                "target_candidate_id",
                "pool_ids",
                "w0_order",
            ],
        ) || !str_eq(&task["task_id"], id)
        {
            return Err("input-navigation-task-shape".into());
        }
        let query = task["query"]
            .as_str()
            .ok_or("input-navigation-query-invalid")?;
        if query.len() > 4096 || query.trim_matches(ssx_json::python_whitespace).is_empty() {
            return Err("input-navigation-query-invalid".into());
        }
        let pool = string_list(&task["pool_ids"])?;
        let order = string_list(&task["w0_order"])?;
        let pool_set: BTreeSet<_> = pool.iter().copied().collect();
        let order_set: BTreeSet<_> = order.iter().copied().collect();
        if pool.is_empty()
            || pool_set.len() != pool.len()
            || order.len() != pool.len()
            || order_set != pool_set
            || !task["target_candidate_id"]
                .as_str()
                .is_some_and(|id| pool_set.contains(id))
        {
            return Err("input-navigation-pool-or-order".into());
        }
    }
    Ok(())
}

fn verify_closure(raw: &[u8], input: &Input) -> Result<(), String> {
    let doc = parse(raw)?;
    let v2 = str_eq(&doc["schema"], "coverage-study-qualified-source-closure/2");
    if !(v2 || str_eq(&doc["schema"], "coverage-study-qualified-source-closure/1"))
        || !keys(
            &doc,
            if v2 {
                &["schema", "source_revision", "material_pins", "source_pins"]
            } else {
                &["schema", "source_revision", "material_pins"]
            },
        )
        || !str_eq(&doc["source_revision"], &input.expected_source_revision)
    {
        return Err("qualified-source-closure-schema".into());
    }
    let source_names = [
        "coverage_source",
        "production_rerank_source",
        "dependency_lock",
    ];
    let mut expected = serde_json::Map::new();
    for name in source_names {
        expected.insert(
            name.into(),
            json!(
                input
                    .expected_pins
                    .get(name)
                    .ok_or("qualified-source-material-pin-shape")?
            ),
        );
    }
    if v2 {
        let pin = input
            .expected_band_companion_sha256
            .as_ref()
            .filter(|s| is_digest(s))
            .ok_or("qualified-source-companion-pin-required")?;
        expected.insert("band_companion".into(), json!(pin));
        let source_pins = input
            .expected_source_pins
            .as_ref()
            .ok_or("qualified-source-code-pins-required")?;
        if doc["source_pins"] != json!(source_pins) {
            return Err("qualified-source-code-pin-mismatch".into());
        }
    } else if input.expected_band_companion_sha256.is_some() || input.expected_source_pins.is_some()
    {
        return Err("qualified-source-v2-required".into());
    }
    if doc["material_pins"] != Value::Object(expected) {
        return Err("qualified-source-material-pin-mismatch".into());
    }
    Ok(())
}

fn verify_plan(raw: &[u8], stage: &str, tasks: &[String], capture: bool) -> Result<u64, String> {
    let doc = parse(raw)?;
    let (schema, fields): (&str, &[&str]) = if capture {
        (
            "coverage-study-capture-plan/1",
            &["schema", "stage_uuid", "tasks", "health_calls"],
        )
    } else {
        (
            "coverage-study-acquisition-plan/1",
            &["schema", "stage_uuid", "tasks"],
        )
    };
    if !keys(&doc, fields)
        || !str_eq(&doc["schema"], schema)
        || !str_eq(&doc["stage_uuid"], stage)
        || (capture && doc["health_calls"].as_u64() != Some(1))
    {
        return Err("plan-schema".into());
    }
    let rows = doc["tasks"]
        .as_array()
        .filter(|v| v.len() == tasks.len())
        .ok_or("plan-count")?;
    let mut total = 0u64;
    for (row, id) in rows.iter().zip(tasks) {
        if !keys(
            row,
            if capture {
                &["task_id", "scraper_calls"]
            } else {
                &["task_id", "engine_calls"]
            },
        ) || !str_eq(&row["task_id"], id)
        {
            return Err("plan-task-inventory".into());
        }
        if capture {
            total = total
                .checked_add(row["scraper_calls"].as_u64().ok_or("capture-call-count")?)
                .ok_or("capture-stage-limit")?;
        } else {
            let calls = &row["engine_calls"];
            let limits = [
                ("wikipedia", 2),
                ("arxiv", 2),
                ("github", 1),
                ("openalex", 1),
            ];
            if !keys(calls, &["wikipedia", "arxiv", "github", "openalex"]) {
                return Err("acquisition-engine-names".into());
            }
            for (name, limit) in limits {
                total += calls[name]
                    .as_u64()
                    .filter(|n| *n <= limit)
                    .ok_or("acquisition-per-task-limit")?;
            }
        }
    }
    if total > if capture { 640 } else { 53 } {
        return Err("plan-stage-limit".into());
    }
    Ok(total)
}

struct PlannedCall {
    operation_id: String,
    family: &'static str,
}

// The shared selector schedule owns the IDs. Families follow the frozen schedule
// boundaries used by the Python selector_inventory contract.
fn selector_inventory(skips: &[Option<String>]) -> Result<Vec<PlannedCall>, String> {
    let ids = selector_stage::expected_registered_operation_ids(8, skips)?;
    Ok(ids
        .into_iter()
        .enumerate()
        .map(|(index, operation_id)| PlannedCall {
            operation_id,
            family: match index {
                0..=1 => "neutral-readiness",
                2..=17 => "research-base",
                18..=33 => "research-variant",
                _ => "navigation",
            },
        })
        .collect())
}

fn protocol_map_schema(raw: &[u8]) -> Result<Option<String>, String> {
    let first = raw.iter().copied().find(|byte| !byte.is_ascii_whitespace());
    if first != Some(b'{') {
        return Ok(None);
    }
    validate_json(raw, true)?;
    let object: UniqueMap<&RawValue> =
        serde_json::from_slice(raw).map_err(|_| "protocol-object-invalid")?;
    let Some(schema) = object.0.get("selector_input_map_schema") else {
        return Ok(None);
    };
    let schema: String =
        serde_json::from_str(schema.get()).map_err(|_| "selector-input-map-schema-unsupported")?;
    if !matches!(
        schema.as_str(),
        "coverage-selector-input-map/2-draft" | "coverage-selector-input-map/2-registered"
    ) {
        return Err("selector-input-map-schema-unsupported".into());
    }
    if schema.ends_with("/2-registered")
        && !object
            .0
            .get("selector_input_map_status")
            .is_some_and(|raw| {
                serde_json::from_str::<String>(raw.get()).is_ok_and(|status| status == "registered")
            })
    {
        return Err("selector-input-map-registration-status-required".into());
    }
    Ok(Some(schema))
}

fn verify(mut input: Input) -> Result<Value, String> {
    check_decode_budget(&input, MAX_DECODED_BYTES)?;
    let registration_raw = decode(&std::mem::take(&mut input.registration_base64))?;
    if !is_digest(&input.expected_registration_sha256)
        || digest(&registration_raw) != input.expected_registration_sha256
    {
        return Err("registration-digest-mismatch".into());
    }
    let stage = &input.expected_stage_uuid;
    if input.forbidden_stage_uuids.len() > 4096 {
        return Err("stage-uuid-not-fresh".into());
    }
    let forbidden: BTreeSet<_> = input.forbidden_stage_uuids.iter().collect();
    if !valid_uuid(stage)
        || forbidden.is_empty()
        || forbidden.len() != input.forbidden_stage_uuids.len()
        || forbidden.contains(stage)
        || forbidden.iter().any(|id| !valid_uuid(id))
    {
        return Err("stage-uuid-not-fresh".into());
    }
    if !valid_revision(&input.expected_source_revision)
        || input.observed_source_revision != input.expected_source_revision
    {
        return Err("source-revision-mismatch".into());
    }
    if input.task_ids.len() != 13
        || input.task_ids.iter().any(|id| !valid_task_id(id))
        || input.task_ids.iter().collect::<BTreeSet<_>>().len() != 13
    {
        return Err("expected-task-inventory-invalid".into());
    }
    if input
        .expected_source_pins
        .as_ref()
        .is_some_and(|pins| pins.len() > 64 || pins.values().any(|pin| !is_digest(pin)))
    {
        return Err("source-code-pin-limit-or-format".into());
    }
    let inventory = selector_inventory(&input.navigation_skip_reasons)?;
    let operations: Vec<_> = inventory
        .iter()
        .map(|call| call.operation_id.clone())
        .collect();
    debug_assert!(inventory.iter().all(|call| !call.family.is_empty()));
    let reg = parse(&registration_raw)?;
    let companion_registered = reg.get("band_companion_sha256");
    let mut reg_keys = vec![
        "schema",
        "stage_uuid",
        "stage_kind",
        "source_revision",
        "pins",
        "operation_ids",
        "navigation_skip_reasons",
        "task_ids",
    ];
    if companion_registered.is_some() {
        reg_keys.push("band_companion_sha256");
    }
    if !keys(&reg, &reg_keys)
        || !str_eq(&reg["schema"], "coverage-study-stage-registration/1")
        || !str_eq(&reg["stage_uuid"], stage)
        || !str_eq(&reg["source_revision"], &input.expected_source_revision)
        || reg["task_ids"] != json!(input.task_ids)
        || reg["operation_ids"] != json!(operations)
        || reg["navigation_skip_reasons"] != json!(input.navigation_skip_reasons)
        || companion_registered
            != input
                .expected_band_companion_sha256
                .as_ref()
                .map(|v| json!(v))
                .as_ref()
    {
        return Err("registration-binding-mismatch".into());
    }
    let kind = reg["stage_kind"]
        .as_str()
        .filter(|v| matches!(*v, "development" | "confirmation"))
        .ok_or("stage-kind-invalid")?;
    if input.materials_base64.len() != PINS.len()
        || input.expected_pins.len() != PINS.len()
        || !keys(&reg["pins"], &PINS)
    {
        return Err("material-inventory-shape".into());
    }
    // Decode and hash each material once. Retain only the JSON documents needed below.
    let mut documents = BTreeMap::new();
    for name in PINS {
        let encoded = input
            .materials_base64
            .remove(name)
            .ok_or("material-inventory-shape")?;
        let raw = decode(&encoded)?;
        let pin = input
            .expected_pins
            .get(name)
            .filter(|p| is_digest(p))
            .ok_or("external-pin-invalid")?;
        if !str_eq(&reg["pins"][name], pin) || digest(&raw) != *pin {
            return Err(format!("material-pin-mismatch:{name}"));
        }
        if !matches!(
            name,
            "coverage_source"
                | "production_rerank_source"
                | "dependency_lock"
                | "acquisition_plan"
                | "capture_plan"
        ) {
            documents.insert(name, raw);
        }
    }
    let companion = input
        .band_companion_base64
        .as_deref()
        .map(decode)
        .transpose()?;
    match (&companion, &input.expected_band_companion_sha256) {
        (None, None) => {}
        (Some(raw), Some(pin)) if is_digest(pin) && digest(raw) == *pin => {}
        _ => return Err("band-companion-binding-incomplete-or-mismatch".into()),
    }
    verify_closure(&documents["qualified_source_closure"], &input)?;
    verify_manifest(&documents["task_input_manifest"], stage, &input.task_ids)?;
    let map_schema = protocol_map_schema(&documents["protocol"])?;
    for name in [
        "source_capture_manifest",
        "reference_manifest",
        "answer_assessment_plan",
    ] {
        let doc = parse(&documents[name])?;
        if doc["schema"].as_str().is_none() || !str_eq(&doc["stage_uuid"], stage) {
            return Err(format!("{name}-stage-mismatch"));
        }
    }
    let acquisition = decode(&input.acquisition_plan_base64)?;
    let capture = decode(&input.capture_plan_base64)?;
    if digest(&acquisition) != input.expected_pins["acquisition_plan"]
        || digest(&capture) != input.expected_pins["capture_plan"]
    {
        return Err("plan-digest-mismatch".into());
    }
    let acquisition_calls = verify_plan(&acquisition, stage, &input.task_ids, false)?;
    let scraper_calls = verify_plan(&capture, stage, &input.task_ids, true)?;
    if kind == "development" {
        if input.development_receipt_base64.is_some()
            || input.expected_development_receipt_sha256.is_some()
            || input.expected_development_stage_uuid.is_some()
        {
            return Err("development-receipt-unexpected".into());
        }
    } else {
        let receipt = decode(
            input
                .development_receipt_base64
                .as_deref()
                .ok_or("confirmation-needs-sealed-development-pass")?,
        )?;
        let pin = input
            .expected_development_receipt_sha256
            .as_deref()
            .filter(|p| is_digest(p))
            .ok_or("development-receipt-pin-invalid")?;
        let expected = input
            .expected_development_stage_uuid
            .as_deref()
            .filter(|s| valid_uuid(s))
            .ok_or("development-stage-uuid-invalid")?;
        if digest(&receipt) != pin {
            return Err("development-receipt-digest-mismatch".into());
        }
        let doc = parse(&receipt)?;
        if !keys(
            &doc,
            &[
                "schema",
                "stage_uuid",
                "stage_kind",
                "status",
                "protocol_sha256",
                "source_revision",
                "source_closure_sha256",
                "result_sha256",
            ],
        ) || !str_eq(&doc["schema"], "coverage-study-development-gate-receipt/1")
            || !str_eq(&doc["stage_uuid"], expected)
            || expected == stage
            || forbidden.contains(&expected.to_string())
            || !str_eq(&doc["stage_kind"], "development")
            || !str_eq(&doc["status"], "passed")
            || !str_eq(&doc["protocol_sha256"], &input.expected_pins["protocol"])
            || !str_eq(&doc["source_revision"], &input.expected_source_revision)
            || !str_eq(
                &doc["source_closure_sha256"],
                &input.expected_pins["qualified_source_closure"],
            )
            || !doc["result_sha256"].as_str().is_some_and(is_digest)
        {
            return Err("development-receipt-binding-mismatch".into());
        }
    }
    Ok(json!({
        "stage_uuid":stage, "stage_kind":kind, "source_revision":input.expected_source_revision,
        "registration_sha256":input.expected_registration_sha256, "pins":input.expected_pins,
        "navigation_skip_reasons":input.navigation_skip_reasons, "operation_ids":operations,
        "acquisition_calls":acquisition_calls, "scraper_calls":scraper_calls, "health_calls":1,
        "status":"preflight-verified-not-admitted", "fresh_execution_authorized":false,
        "selector_input_map_required":map_schema.is_some(), "selector_input_map_schema":map_schema
    }))
}

pub(super) fn cli(args: &[std::ffi::OsString]) -> Result<(), String> {
    let [path, pin] = args else {
        return Err("preflight-study INPUT SHA256".into());
    };
    let pin = pin
        .to_str()
        .filter(|p| is_digest(p))
        .ok_or("preflight-envelope-pin-invalid")?;
    let raw = read_envelope(Path::new(path))?;
    if digest(&raw) != pin {
        return Err("preflight-envelope-digest-mismatch".into());
    }
    validate_json(&raw, false)?;
    let input = serde_json::from_slice(&raw).map_err(|_| "preflight-envelope-schema")?;
    drop(raw);
    let result = verify(input)?;
    println!(
        "{}",
        serde_json::to_string(&result).map_err(|_| "preflight-output")?
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        Input, MAX_ENVELOPE_BYTES, check_decode_budget, decode, decoded_size, envelope_size,
        validate_json,
    };

    #[test]
    fn preflight_size_limits_count_every_decoded_field() {
        let mut input: Input = serde_json::from_slice(include_bytes!(
            "../../../tests/fixtures/study-preflight-development.json"
        ))
        .unwrap();
        for field in input.materials_base64.values_mut() {
            *field = "YQ==".into();
        }
        input.registration_base64 = "YQ==".into();
        input.acquisition_plan_base64 = "YWI=".into();
        input.capture_plan_base64 = "YWJj".into();
        input.development_receipt_base64 = Some("YWI=".into());
        input.band_companion_base64 = Some("YQ==".into());

        // Eleven material bytes and all five envelope fields (1 + 2 + 3 + 2 + 1).
        assert!(check_decode_budget(&input, 20).is_ok());
        assert_eq!(
            check_decode_budget(&input, 19).unwrap_err(),
            "preflight-decoded-size"
        );
        input.development_receipt_base64 = None;
        input.band_companion_base64 = None;
        assert!(check_decode_budget(&input, 17).is_ok());
        assert!(check_decode_budget(&input, 16).is_err());

        for (encoded, bytes) in [("", 0), ("YQ==", 1), ("YWI=", 2), ("YWJj", 3)] {
            assert_eq!(decoded_size(encoded, bytes).unwrap(), bytes);
            assert_eq!(decode(encoded).unwrap().len(), bytes);
            if bytes > 0 {
                assert_eq!(decoded_size(encoded, bytes - 1).unwrap_err(), "input-size");
            }
        }
        assert!(decoded_size("YQ", 3).is_err());
        assert!(decode("YR==").is_err()); // Nonzero unused bits.
        assert!(decode("YQ=").is_err());
        assert!(decode("Y=Q=").is_err());

        let limit = MAX_ENVELOPE_BYTES as u64;
        assert_eq!(envelope_size(limit).unwrap(), MAX_ENVELOPE_BYTES);
        assert_eq!(
            envelope_size(limit + 1).unwrap_err(),
            "preflight-envelope-size"
        );
    }

    #[test]
    fn bounded_json_scanner_rejects_ambiguous_and_deep_values() {
        for raw in [
            br#"{"a":1,"\u0061":2}"#.as_slice(),
            br#"{"a":[1,]}"#,
            br#"{"a":01}"#,
            br#"{"a":"\ud800"}"#,
            br#"{"a":true} trailing"#,
        ] {
            assert!(validate_json(raw, false).is_err());
        }
        assert!(validate_json(br#"{"a":[true,null,{"b":"\ud83d\ude00"}]}"#, false).is_ok());
        assert!(validate_json(br#"{"n":1e9999}"#, true).is_err());
        let nested = format!("{}0{}", "[".repeat(101), "]".repeat(101));
        assert!(validate_json(nested.as_bytes(), false).is_err());
    }
}
