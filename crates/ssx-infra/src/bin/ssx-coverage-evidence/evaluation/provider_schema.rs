//! Project a frozen grader schema for preview, independently of dispatch.

use super::{Result, canonical, canonical_document, digest, host};
use crate::linux::Pin;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;

const INVALID: &str = "invalid grader output schema";
const LIMIT: &str = "grader output schema exceeds projection limits";
const OBJECT: &str = "grader output schema requires a closed object with every property required";
const MAP: &str = "grader output schema requires a bounded map with one to six distinct keys";

fn object(value: &Value) -> Result<&Map<String, Value>> {
    value.as_object().ok_or_else(|| INVALID.into())
}

fn array(value: &Value) -> Result<&[Value]> {
    value
        .as_array()
        .filter(|items| !items.is_empty())
        .map(Vec::as_slice)
        .ok_or_else(|| INVALID.into())
}

fn strings(values: &[Value]) -> Result<BTreeSet<&str>> {
    let names = values
        .iter()
        .map(|v| v.as_str().ok_or(INVALID))
        .collect::<std::result::Result<BTreeSet<_>, _>>()?;
    if names.len() != values.len() {
        return Err(INVALID.into());
    }
    Ok(names)
}

fn ref_name(reference: &Value) -> Result<String> {
    let name = reference
        .as_str()
        .and_then(|r| r.strip_prefix("#/$defs/"))
        .filter(|name| !name.contains('/'))
        .ok_or("unsupported grader schema reference")?;
    Ok(name.replace("~1", "/").replace("~0", "~"))
}

// Legacy projection traces references through the entire source before removing
// unused definitions. Bound recursion over both containment and reference edges.
fn reachable(
    value: &Value,
    definitions: &Map<String, Value>,
    seen: &mut BTreeSet<String>,
    depth: usize,
) -> Result<()> {
    if depth > 128 {
        return Err(LIMIT.into());
    }
    match value {
        Value::Object(node) => {
            if let Some(reference) = node.get("$ref") {
                let name = ref_name(reference)?;
                if seen.insert(name.clone()) {
                    let target = definitions
                        .get(&name)
                        .ok_or("unknown grader schema reference")?;
                    reachable(target, definitions, seen, depth + 1)?;
                }
            }
            for (key, child) in node {
                if !matches!(key.as_str(), "$defs" | "$ref") {
                    reachable(child, definitions, seen, depth + 1)?;
                }
            }
        }
        Value::Array(items) => {
            for child in items {
                reachable(child, definitions, seen, depth + 1)?;
            }
        }
        _ => (),
    }
    Ok(())
}

#[derive(Default)]
struct Budget {
    nodes: usize,
    properties: usize,
    enums: usize,
    chars: usize,
    payload_bytes: usize,
}

impl Budget {
    fn check(&self) -> Result<()> {
        if self.nodes > 25_000
            || self.properties > 5_000
            || self.enums > 1_000
            || self.chars > 120_000
            || self.payload_bytes > host::PACKET_CAP
        {
            return Err(LIMIT.into());
        }
        Ok(())
    }
}

fn kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(n) if n.is_f64() => "number",
        Value::Number(_) => "integer",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn closed(properties: Map<String, Value>, required: Vec<String>) -> Value {
    json!({"type":"object","properties":properties,"required":required,"additionalProperties":false})
}

fn text(node: &Value, projected: &mut Value) -> Result<()> {
    for key in ["title", "description"] {
        if let Some(value) = node.get(key) {
            if !value.is_string() {
                return Err(INVALID.into());
            }
            projected[key] = value.clone();
        }
    }
    Ok(())
}

fn project(value: &Value, budget: &mut Budget, depth: usize, root: bool) -> Result<Value> {
    let node = object(value)?;
    let is_object = value["type"] == "object";
    if root && !is_object {
        return Err(OBJECT.into());
    }
    budget.nodes += 1;
    for (key, child) in node {
        if matches!(
            key.as_str(),
            "enum" | "const" | "pattern" | "format" | "title" | "description"
        ) {
            budget.payload_bytes += serde_json::to_vec(child).map_err(|_| INVALID)?.len();
        }
    }
    budget.check()?;
    if let Some(names) = node.get("propertyNames") {
        let keys = array(&names["enum"]).map_err(|_| MAP)?;
        if root
            || !is_object
            || object(names)?.len() != 1
            || keys.len() > 6
            || strings(keys)?.contains("")
            || node.keys().any(|key| {
                !matches!(
                    key.as_str(),
                    "type" | "propertyNames" | "additionalProperties" | "title" | "description"
                )
            })
        {
            return Err(MAP.into());
        }
        let keys = keys
            .iter()
            .map(|v| v.as_str().ok_or(MAP))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let extra = &value["additionalProperties"];
        object(extra)?;
        let mut variants = Vec::new();
        for mask in 0..(1 << keys.len()) {
            if depth >= 10 {
                return Err(LIMIT.into());
            }
            let mut properties = Map::new();
            let mut required = Vec::new();
            for (offset, key) in keys.iter().enumerate() {
                if mask & (1 << offset) != 0 {
                    budget.properties += 1;
                    budget.chars += key.chars().count();
                    properties.insert((*key).into(), project(extra, budget, depth + 1, false)?);
                    required.push((*key).to_owned());
                }
            }
            variants.push(closed(properties, required));
        }
        let mut result = json!({"anyOf":variants});
        text(value, &mut result)?;
        return Ok(result);
    }
    let mut result = json!({});
    if is_object {
        let properties = object(&value["properties"]).map_err(|_| OBJECT)?;
        let required = match node.get("required") {
            Some(required) => required.as_array().ok_or(OBJECT)?.as_slice(),
            None => &[],
        };
        if value["additionalProperties"] != false
            || strings(required)? != properties.keys().map(String::as_str).collect()
            || node.keys().any(|key| {
                !matches!(
                    key.as_str(),
                    "type"
                        | "properties"
                        | "required"
                        | "additionalProperties"
                        | "$id"
                        | "$schema"
                        | "$defs"
                        | "title"
                        | "description"
                )
            })
        {
            return Err(OBJECT.into());
        }
        if depth >= 10 {
            return Err(LIMIT.into());
        }
        budget.properties += properties.len();
        budget.chars += properties
            .keys()
            .map(|key| key.chars().count())
            .sum::<usize>();
        budget.check()?;
        let properties = properties
            .iter()
            .map(|(key, child)| Ok((key.clone(), project(child, budget, depth + 1, false)?)))
            .collect::<Result<Map<_, _>>>()?;
        let mut required: Vec<_> = properties.keys().cloned().collect();
        required.sort_unstable();
        result = closed(properties, required);
    }
    let depth = depth + usize::from(is_object);
    for (key, child) in node {
        match key.as_str() {
            "type" if is_object => (),
            "properties" | "required" | "additionalProperties" if is_object => (),
            "title" | "description" => (),
            "$id" | "$schema" if child.is_string() => (),
            "$defs" if root => {
                let defs = object(child)?;
                budget.chars += defs.keys().map(|key| key.chars().count()).sum::<usize>();
                budget.check()?;
                result[key] = Value::Object(
                    defs.iter()
                        .map(|(name, schema)| {
                            Ok((name.clone(), project(schema, budget, depth, false)?))
                        })
                        .collect::<Result<Map<_, _>>>()?,
                );
            }
            "$ref" => {
                ref_name(child)?;
                result[key] = child.clone();
            }
            "type" => {
                let valid = |v: &Value| {
                    matches!(
                        v.as_str(),
                        Some("array" | "boolean" | "integer" | "null" | "number" | "string")
                    )
                };
                if !valid(child)
                    && !(array(child)
                        .is_ok_and(|items| strings(items).is_ok() && items.iter().all(valid)))
                {
                    return Err(INVALID.into());
                }
                result[key] = child.clone();
            }
            "uniqueItems" if child.is_boolean() => (),
            "items" => result[key] = project(child, budget, depth, false)?,
            "anyOf" => {
                result[key] = Value::Array(
                    array(child)?
                        .iter()
                        .map(|item| project(item, budget, depth, false))
                        .collect::<Result<_>>()?,
                )
            }
            "const" | "enum" => (),
            "format" | "pattern" if child.is_string() => result[key] = child.clone(),
            "minimum" | "maximum" | "exclusiveMinimum" | "exclusiveMaximum"
                if child.is_number() =>
            {
                result[key] = child.clone()
            }
            "multipleOf" if child.as_f64().is_some_and(|n| n > 0.0) => result[key] = child.clone(),
            "minItems" | "maxItems" | "minLength" | "maxLength" if child.as_u64().is_some() => {
                result[key] = child.clone()
            }
            _ => return Err(format!("unsupported grader schema keyword: {key}")),
        }
    }
    let declared = node.get("enum").map(array).transpose()?;
    let values = if let Some(constant) = node.get("const") {
        if declared.is_some_and(|items| !items.contains(constant)) {
            return Err("contradictory grader schema const and enum".into());
        }
        Some(std::slice::from_ref(constant))
    } else {
        declared
    };
    if let Some(values) = values {
        let chars = values
            .iter()
            .filter_map(Value::as_str)
            .map(|s| s.chars().count())
            .sum::<usize>();
        if values.len() > 250 && chars > 15_000 {
            return Err(LIMIT.into());
        }
        budget.enums += values.len();
        budget.chars += chars;
        if result.get("type").is_none() {
            let first = kind(&values[0]);
            if first == "object" || values.iter().any(|v| kind(v) != first) {
                return Err("unrepresentable grader schema enum".into());
            }
            result["type"] = json!(first);
        }
        result["enum"] = json!(values);
    }
    budget.check()?;
    text(value, &mut result)?;
    Ok(result)
}

fn forbid_external_references(value: &Value) -> Result<()> {
    match value {
        Value::Object(node) => {
            if node.get("$ref").is_some_and(|reference| {
                !reference
                    .as_str()
                    .is_some_and(|reference| reference.starts_with('#'))
            }) {
                return Err("external grader schema reference".into());
            }
            node.values().try_for_each(forbid_external_references)
        }
        Value::Array(items) => items.iter().try_for_each(forbid_external_references),
        _ => Ok(()),
    }
}

pub(super) fn preview(pin: Pin) -> Result<Value> {
    let raw = pin.read(host::PACKET_CAP)?;
    let packet = canonical_document(&raw)?;
    let original = &packet["output_schema"];
    forbid_external_references(original)?;
    let mut schema = object(original)?.clone();
    let definitions = schema.remove("$defs").unwrap_or_else(|| json!({}));
    let mut names = BTreeSet::new();
    let defs = object(&definitions)?;
    let mut schema = Value::Object(schema);
    reachable(&schema, defs, &mut names, 0)?;
    if !names.is_empty() {
        schema["$defs"] = Value::Object(
            names
                .into_iter()
                .map(|name| {
                    let value = defs[&name].clone();
                    (name, value)
                })
                .collect(),
        );
    }
    let projected = project(&schema, &mut Budget::default(), 0, true)?;
    let bytes = canonical(&projected)?;
    if bytes.len() > host::PACKET_CAP {
        return Err(LIMIT.into());
    }
    Ok(json!({
        "schema":"slopsearx-o08-provider-schema-preview/1",
        "profile":"structured-outputs-frozen-grader/1",
        "packet_sha256":pin.sha256,
        "output_schema_sha256":digest(&canonical(original)?),
        "projected_schema_sha256":digest(&bytes),
        "projected_schema":projected,
    }))
}
