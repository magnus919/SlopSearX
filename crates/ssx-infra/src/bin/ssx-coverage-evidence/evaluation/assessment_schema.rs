//! Fail-closed response validation for the frozen assessment schemas.

use super::Result;
use serde_json::{Map, Value};

const KEYWORDS: &[&str] = &[
    "$schema",
    "$id",
    "$defs",
    "$ref",
    "title",
    "description",
    "type",
    "properties",
    "additionalProperties",
    "required",
    "propertyNames",
    "items",
    "minItems",
    "maxItems",
    "uniqueItems",
    "minLength",
    "maxLength",
    "minimum",
    "maximum",
    "enum",
    "const",
    "pattern",
];

fn within(length: usize, schema: &Map<String, Value>, min: &str, max: &str) -> bool {
    schema
        .get(min)
        .is_none_or(|value| value.as_u64().is_some_and(|n| length as u64 >= n))
        && schema
            .get(max)
            .is_none_or(|value| value.as_u64().is_some_and(|n| length as u64 <= n))
}

fn validate(value: &Value, schema: &Value, root: &Value, depth: usize) -> Result<()> {
    if depth == 32 {
        return Err("assessment output schema recursion limit reached".into());
    }
    let schema = schema
        .as_object()
        .ok_or("assessment schema object required")?;
    if schema.keys().any(|key| !KEYWORDS.contains(&key.as_str())) {
        return Err("unrecognized assessment schema keyword".into());
    }
    if let Some(reference) = schema.get("$ref") {
        let location = reference
            .as_str()
            .and_then(|r| r.strip_prefix("#/$defs/"))
            .filter(|name| !name.is_empty() && !name.contains('/'))
            .ok_or("assessment schema reference is outside local definitions")?;
        validate(
            value,
            root["$defs"]
                .get(location)
                .ok_or("assessment schema definition missing")?,
            root,
            depth + 1,
        )?;
    }
    if let Some(types) = schema.get("type") {
        let matches_type = |kind: &str| match kind {
            "object" => value.is_object(),
            "array" => value.is_array(),
            "integer" => value.as_i64().is_some() || value.as_u64().is_some(),
            "string" => value.is_string(),
            "boolean" => value.is_boolean(),
            "null" => value.is_null(),
            "number" => value.is_number(),
            _ => false,
        };
        let matches = types.as_str().is_some_and(matches_type)
            || types.as_array().is_some_and(|items| {
                items
                    .iter()
                    .any(|item| item.as_str().is_some_and(matches_type))
            });
        if !matches {
            return Err("assessment output type mismatch".into());
        }
    }
    if schema
        .get("const")
        .is_some_and(|expected| value != expected)
        || schema.get("enum").is_some_and(|expected| {
            expected
                .as_array()
                .is_none_or(|options| !options.contains(value))
        })
    {
        return Err("assessment output is outside the allowed values".into());
    }
    if let Some(fields) = value.as_object() {
        validate_object(fields, schema, root, depth)?;
    }
    if let Some(items) = value.as_array() {
        if !within(items.len(), schema, "minItems", "maxItems") {
            return Err("assessment output item count mismatch".into());
        }
        if schema.get("uniqueItems") == Some(&Value::Bool(true)) {
            let mut unique = std::collections::BTreeSet::new();
            for item in items {
                if !unique.insert(super::canonical(item)?) {
                    return Err("duplicate assessment output item".into());
                }
            }
        }
        if let Some(item_schema) = schema.get("items") {
            for item in items {
                validate(item, item_schema, root, depth + 1)?;
            }
        }
    }
    if let Some(text) = value.as_str() {
        if !within(text.chars().count(), schema, "minLength", "maxLength") {
            return Err("assessment output text length mismatch".into());
        }
        if let Some(pattern) = schema.get("pattern") {
            if pattern != "^[0-9a-f]{64}$" || !super::host::is_sha256(text) {
                return Err("assessment output digest pattern mismatch".into());
            }
        }
    }
    if let Some(number) = value.as_f64() {
        if schema
            .get("minimum")
            .is_some_and(|min| min.as_f64().is_none_or(|min| number < min))
            || schema
                .get("maximum")
                .is_some_and(|max| max.as_f64().is_none_or(|max| number > max))
        {
            return Err("assessment output number is outside the allowed range".into());
        }
    }
    Ok(())
}

fn validate_object(
    fields: &Map<String, Value>,
    schema: &Map<String, Value>,
    root: &Value,
    depth: usize,
) -> Result<()> {
    if let Some(required) = schema.get("required") {
        let required = required
            .as_array()
            .ok_or("assessment required fields invalid")?;
        if required
            .iter()
            .any(|key| key.as_str().is_none_or(|key| !fields.contains_key(key)))
        {
            return Err("assessment output is missing required fields".into());
        }
    }
    let defined = schema
        .get("properties")
        .map(|properties| {
            properties
                .as_object()
                .ok_or("assessment schema properties invalid")
        })
        .transpose()?;
    for (key, field) in fields {
        if let Some(names) = schema.get("propertyNames") {
            validate(&Value::String(key.clone()), names, root, depth + 1)?;
        }
        if let Some(field_schema) = defined.and_then(|properties| properties.get(key)) {
            validate(field, field_schema, root, depth + 1)?;
        } else if let Some(others) = schema.get("additionalProperties") {
            match others {
                Value::Bool(true) => (),
                Value::Bool(false) => return Err("unknown assessment output property".into()),
                field_schema => validate(field, field_schema, root, depth + 1)?,
            }
        }
    }
    Ok(())
}

pub(super) fn verify(value: &Value, schema: &Value) -> Result<()> {
    validate(value, schema, schema, 0)
}
