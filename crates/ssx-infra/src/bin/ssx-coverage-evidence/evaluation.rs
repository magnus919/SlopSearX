//! Offline evaluation of independently sealed study evidence.

use serde_json::Value;
use std::collections::BTreeSet;

#[cfg(target_os = "linux")]
mod answer_closure;
#[cfg(target_os = "linux")]
mod answer_packets;
#[cfg(any(target_os = "linux", test))]
mod assessment_schema;
mod bootstrap;
mod calculator;
#[cfg(target_os = "linux")]
mod checkpoint;
mod closeout;
mod exact;
use exact::decode;
#[cfg(target_os = "linux")]
pub(super) mod frozen_grader;
#[cfg(any(target_os = "linux", test))]
mod host;
#[cfg(target_os = "linux")]
mod invocation;
mod materials;
#[cfg(target_os = "linux")]
mod native;
#[cfg(target_os = "linux")]
mod provider_schema;
#[cfg(target_os = "linux")]
mod reference_closure;
#[cfg(target_os = "linux")]
mod reference_packets;
mod resources;
mod scores;
#[cfg(target_os = "linux")]
mod synthetic_host;
#[cfg(target_os = "linux")]
pub(super) use synthetic_host::peer as synthetic_grader_peer;

#[cfg(target_os = "linux")]
pub(super) use invocation::dispatch;

type Result<T> = std::result::Result<T, String>;

const GATE_ORACLE: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../docs/rust-rewrite/o08/gate-oracle-v1.json"
));

fn digest(raw: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    use std::fmt::Write as _;
    Sha256::digest(raw)
        .iter()
        .fold(String::with_capacity(64), |mut hex, byte| {
            write!(&mut hex, "{byte:02x}").expect("formatting a byte into a String");
            hex
        })
}

fn canonical(value: &Value) -> Result<Vec<u8>> {
    ssx_json::canonical_json_text(&value.to_string(), ssx_json::JsonProfile::Utf8Compact)
        .map_err(|_| "evaluation data cannot be canonicalized".into())
}

fn canonical_document(raw: &[u8]) -> Result<Value> {
    let body = raw.strip_suffix(b"\n").unwrap_or(raw);
    let text = std::str::from_utf8(body).map_err(|_| "evaluation JSON must be UTF-8")?;
    let expected = ssx_json::canonical_json_text(text, ssx_json::JsonProfile::Utf8Compact)
        .map_err(|_| "invalid evaluation JSON object")?;
    if expected != body {
        return Err("evaluation JSON is not canonical or repeats object keys".into());
    }
    let value = decode(body)?;
    if !value.is_object() {
        return Err("evaluation JSON must be an object".into());
    }
    Ok(value)
}

fn string_set(value: &Value) -> Option<BTreeSet<&str>> {
    let rows = value.as_array()?;
    let set = rows
        .iter()
        .map(Value::as_str)
        .collect::<Option<BTreeSet<_>>>()?;
    (set.len() == rows.len()).then_some(set)
}

fn status(gates: &serde_json::Map<String, Value>) -> &'static str {
    if gates.values().any(Value::is_null) {
        "inconclusive"
    } else if gates.values().any(|value| value.as_bool() == Some(false)) {
        "fail"
    } else {
        "pass"
    }
}

#[cfg(test)]
mod oracle;
