//! Index the actual private HTTP artifacts of a frozen collection.

use super::{
    acquisition::{STAGE_CAP, valid_uuid},
    acquisition_guard::{RESPONSE_LIMIT, STAGE_TRANSFER_LIMIT},
    frozen_pools::document,
    saved_package::{DIRECTORY_FLAGS, directory_stat, entry_stat, read_private},
    transport::{digest, is_digest},
};
use nix::{dir::Dir, sys::stat::Mode};
use serde_json::{Value, json};
use ssx_json::{JsonProfile, canonical_json_text};
use std::{io::Write, path::Path};

const RECEIPT_SCHEMA: &str = "coverage-acquisition-http-receipt/1";
const RECEIPT_LIMIT: u64 = 64_000;
const BINDINGS: &[&str] = &[
    "schema",
    "sequence",
    "operation_id",
    "engine",
    "method",
    "host",
    "path",
    "request_sha256",
    "request_bytes",
    "timeout_seconds",
];

pub(super) fn read(dir: &Dir, name: &str, max_bytes: u64) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    read_private(dir, name, &entry_stat(dir, name)?, max_bytes, |chunk| {
        bytes.extend_from_slice(chunk);
    })?;
    Ok(bytes)
}

pub(super) fn canonical_body(raw: &[u8]) -> Result<&str, String> {
    let body = std::str::from_utf8(raw)
        .ok()
        .and_then(|text| text.strip_suffix('\n'))
        .ok_or("invalid frozen collection JSON")?;
    if canonical_json_text(body, JsonProfile::Utf8Compact)
        .map_err(|_| "invalid frozen collection JSON")?
        != body.as_bytes()
    {
        return Err("noncanonical frozen collection JSON".into());
    }
    Ok(body)
}

fn parse(raw: &[u8]) -> Result<Value, String> {
    serde_json::from_str(canonical_body(raw)?).map_err(|_| "invalid frozen collection JSON".into())
}

fn ledger_entry(dir: &Dir, sequence: usize) -> Result<Value, String> {
    let start_name = format!("http-{sequence:04}-start.json");
    let final_name = format!("http-{sequence:04}-final.json");
    let raw_name = format!("http-{sequence:04}-response.bin");
    let start_raw = read(dir, &start_name, RECEIPT_LIMIT)?;
    let final_raw = read(dir, &final_name, RECEIPT_LIMIT)?;
    let start = parse(&start_raw)?;
    let end = parse(&final_raw)?;
    if start["schema"] != RECEIPT_SCHEMA
        || start["sequence"] != sequence
        || start["status"] != "attempted"
        || !start["request_sha256"].as_str().is_some_and(is_digest)
        || !["operation_id", "engine"].into_iter().all(|key| {
            start
                .get(key)
                .is_some_and(|value| value.is_null() || value.is_string())
        })
        || BINDINGS.iter().any(|key| {
            let bound = start.get(key);
            bound.is_none() || bound != end.get(key)
        })
    {
        return Err(format!(
            "frozen collection HTTP receipt binding mismatch at slot {sequence}"
        ));
    }

    let raw = read(dir, &raw_name, (RESPONSE_LIMIT + 1) as u64)?;
    let raw_digest = digest(&raw);
    let dispatched = end["dispatched"]
        .as_bool()
        .ok_or("invalid frozen collection dispatch status")?;
    let complete = match end.get("complete") {
        Some(Value::Bool(value)) => *value,
        None if !dispatched => false,
        _ => {
            return Err(format!(
                "invalid frozen collection response completion at slot {sequence}"
            ));
        }
    };
    let overflow = raw.len() > RESPONSE_LIMIT;
    let response_bytes = end["response_bytes"]
        .as_u64()
        .ok_or("invalid recorded response length")?;
    let response_matches = if overflow {
        !complete
            && dispatched
            && end["failure_code"] == "response_body_cap"
            && (raw.len() as u64..=STAGE_TRANSFER_LIMIT as u64).contains(&response_bytes)
            && end["response_sha256"] == digest(&raw[..RESPONSE_LIMIT])
    } else if complete {
        dispatched && response_bytes == raw.len() as u64 && end["response_sha256"] == raw_digest
    } else if dispatched {
        // Below the cap, the live receiver and raw archive observe the same
        // partial body. The terminal receipt must authenticate that prefix.
        end["failure_code"] != "response_body_cap"
            && response_bytes == raw.len() as u64
            && if raw.is_empty() {
                end["response_sha256"].is_null()
            } else {
                end["response_sha256"] == raw_digest
            }
    } else {
        end["failure_code"] != "response_body_cap"
            && raw.is_empty()
            && response_bytes == 0
            && end["response_sha256"].is_null()
    };
    if !response_matches {
        return Err(format!(
            "frozen collection HTTP response mismatch at slot {sequence}"
        ));
    }

    Ok(json!({
        "sequence": sequence,
        "operation_id": start["operation_id"],
        "engine": start["engine"],
        "start_file": start_name,
        "start_sha256": digest(&start_raw),
        "start_bytes": start_raw.len(),
        "final_file": final_name,
        "final_sha256": digest(&final_raw),
        "final_bytes": final_raw.len(),
        "raw_response_file": raw_name,
        "raw_response_sha256": raw_digest,
        "raw_response_bytes": raw.len(),
        "raw_response_complete": complete,
        "raw_response_overflow_witness": overflow,
    }))
}

fn index(root: &Path, manifest_pin: &str, attempts: usize) -> Result<Vec<u8>, String> {
    let mut dir =
        Dir::open(root, DIRECTORY_FLAGS, Mode::empty()).map_err(|error| error.to_string())?;
    directory_stat(&dir)?;
    index_in_directory(&mut dir, manifest_pin, attempts)
}

pub(super) fn index_in_directory(
    dir: &mut Dir,
    manifest_pin: &str,
    attempts: usize,
) -> Result<Vec<u8>, String> {
    if attempts > STAGE_CAP || !is_digest(manifest_pin) {
        return Err("invalid frozen collection request count or manifest pin".into());
    }
    let manifest_raw = read(
        dir,
        "acquisition-manifest.json",
        ssx_json::MAX_JSON_BYTES as u64,
    )?;
    if digest(&manifest_raw) != manifest_pin {
        return Err("frozen collection manifest digest mismatch".into());
    }
    let manifest = parse(&manifest_raw)?;
    let stage_uuid = manifest["stage_uuid"]
        .as_str()
        .filter(|uuid| valid_uuid(uuid))
        .ok_or("invalid frozen collection stage UUID")?;

    let mut files = 0;
    for entry in dir.iter() {
        let entry = entry.map_err(|error| error.to_string())?;
        let name = entry.file_name().to_bytes();
        if name.starts_with(b"http-")
            && [b"-start.json".as_slice(), b"-final.json", b"-response.bin"]
                .into_iter()
                .any(|suffix| name.ends_with(suffix))
        {
            files += 1;
            if files > attempts * 3 {
                return Err("unexpected frozen collection HTTP files".into());
            }
        }
    }
    if files != attempts * 3 {
        return Err("incomplete frozen collection HTTP inventory".into());
    }

    let entries = (1..=attempts)
        .map(|sequence| ledger_entry(dir, sequence))
        .collect::<Result<Vec<_>, _>>()?;
    document(&json!({
        "schema": "coverage-frozen-request-ledger-index/1",
        "stage_uuid": stage_uuid,
        "entries": entries,
    }))
}

pub(super) fn cli(root: &Path, manifest_pin: &str, attempts: usize) -> Result<(), String> {
    let bytes = index(root, manifest_pin, attempts)?;
    std::io::stdout()
        .lock()
        .write_all(&bytes)
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frozen_pools::{tests::scratch, write_once};
    use std::{fs, os::unix::fs::DirBuilderExt};

    const UUID: &str = "7a52c9ff-8b36-4af7-a005-625cb5689bec";

    fn manifest(root: &Path) -> String {
        fs::DirBuilder::new().mode(0o700).create(root).unwrap();
        let bytes = document(&json!({"stage_uuid": UUID})).unwrap();
        write_once(&root.join("acquisition-manifest.json"), &bytes).unwrap();
        digest(&bytes)
    }

    fn receipts(root: &Path, raw: &[u8], mutate: impl FnOnce(&mut Value)) -> (Vec<u8>, Vec<u8>) {
        let start = json!({
            "schema": RECEIPT_SCHEMA, "sequence": 1, "operation_id": "research-1",
            "engine": "wikipedia", "method": "GET", "host": "example.test", "path": "/",
            "request_sha256": digest(b"request"), "request_bytes": 7,
            "timeout_seconds": 5.0, "status": "attempted",
        });
        let mut end = start.clone();
        end["status"] = json!("complete");
        end["dispatched"] = json!(true);
        end["complete"] = json!(true);
        end["failure_code"] = Value::Null;
        end["response_bytes"] = json!(raw.len());
        end["response_sha256"] = json!(digest(raw));
        mutate(&mut end);
        let start_raw = document(&start).unwrap();
        let final_raw = document(&end).unwrap();
        for (name, bytes) in [
            ("http-0001-start.json", start_raw.as_slice()),
            ("http-0001-final.json", final_raw.as_slice()),
            ("http-0001-response.bin", raw),
        ] {
            write_once(&root.join(name), bytes).unwrap();
        }
        (start_raw, final_raw)
    }

    #[test]
    fn indexes_actual_private_receipts_and_response_bytes() {
        let root = scratch();
        let pin = manifest(&root.0);
        let (start, final_receipt) = receipts(&root.0, b"response", |_| {});
        let output = index(&root.0, &pin, 1).unwrap();
        let expected = json!({
            "schema": "coverage-frozen-request-ledger-index/1",
            "stage_uuid": UUID,
            "entries": [{
                "sequence": 1, "operation_id": "research-1", "engine": "wikipedia",
                "start_file": "http-0001-start.json", "start_sha256": digest(&start),
                "start_bytes": start.len(), "final_file": "http-0001-final.json",
                "final_sha256": digest(&final_receipt), "final_bytes": final_receipt.len(),
                "raw_response_file": "http-0001-response.bin", "raw_response_sha256": digest(b"response"),
                "raw_response_bytes": 8, "raw_response_complete": true,
                "raw_response_overflow_witness": false,
            }],
        });
        assert_eq!(output, document(&expected).unwrap());
        assert!(index(&root.0, &pin, 0).is_err());
        assert!(index(&root.0, &digest(b"other manifest"), 1).is_err());
        fs::write(root.0.join("http-0001-response.bin"), b"tampered").unwrap();
        assert!(index(&root.0, &pin, 1).is_err());
    }

    #[test]
    fn retains_only_a_one_byte_overflow_witness() {
        let root = scratch();
        let pin = manifest(&root.0);
        let raw = vec![b'x'; RESPONSE_LIMIT + 1];
        receipts(&root.0, &raw, |end| {
            end["status"] = json!("partial-or-transport-failure");
            end["complete"] = json!(false);
            end["failure_code"] = json!("response_body_cap");
            end["response_sha256"] = json!(digest(&raw[..RESPONSE_LIMIT]));
        });
        let output = parse(&index(&root.0, &pin, 1).unwrap()).unwrap();
        assert_eq!(output["entries"][0]["raw_response_overflow_witness"], true);
        assert_eq!(output["entries"][0]["raw_response_complete"], false);
        fs::write(
            root.0.join("http-0001-response.bin"),
            [raw, vec![b'x']].concat(),
        )
        .unwrap();
        assert!(index(&root.0, &pin, 1).is_err());
    }

    #[test]
    fn records_a_before_dispatch_rejection_as_empty_and_incomplete() {
        let root = scratch();
        let pin = manifest(&root.0);
        receipts(&root.0, b"", |end| {
            end["status"] = json!("rejected-before-dispatch");
            end["dispatched"] = json!(false);
            end["failure_code"] = json!("unexpected_endpoint");
            end["response_sha256"] = Value::Null;
            end.as_object_mut().unwrap().remove("complete");
        });
        let output = parse(&index(&root.0, &pin, 1).unwrap()).unwrap();
        let row = &output["entries"][0];
        assert_eq!(row["raw_response_bytes"], 0);
        assert_eq!(row["raw_response_sha256"], digest(b""));
        assert_eq!(row["raw_response_complete"], false);
        fs::write(root.0.join("http-0001-response.bin"), b"unexpected").unwrap();
        assert!(
            index(&root.0, &pin, 1)
                .unwrap_err()
                .contains("response mismatch")
        );
    }

    #[test]
    fn authenticates_incomplete_response_bytes() {
        let root = scratch();
        let pin = manifest(&root.0);
        receipts(&root.0, b"partial", |end| {
            end["status"] = json!("partial-or-transport-failure");
            end["complete"] = json!(false);
            end["failure_code"] = json!("transport_or_partial_response");
        });
        let output = parse(&index(&root.0, &pin, 1).unwrap()).unwrap();
        let row = &output["entries"][0];
        assert_eq!(row["raw_response_bytes"], 7);
        assert_eq!(row["raw_response_sha256"], digest(b"partial"));
        assert_eq!(row["raw_response_complete"], false);
        assert_eq!(row["raw_response_overflow_witness"], false);

        let raw_path = root.0.join("http-0001-response.bin");
        for altered in [b"altered".as_slice(), b"partia".as_slice()] {
            fs::write(&raw_path, altered).unwrap();
            assert!(
                index(&root.0, &pin, 1)
                    .unwrap_err()
                    .contains("response mismatch")
            );
        }
    }

    #[test]
    fn rejects_wrong_operation_and_missing_artifacts() {
        let root = scratch();
        let pin = manifest(&root.0);
        receipts(&root.0, b"response", |end| {
            end["operation_id"] = json!("other")
        });
        assert!(
            index(&root.0, &pin, 1)
                .unwrap_err()
                .contains("binding mismatch")
        );
        fs::remove_file(root.0.join("http-0001-final.json")).unwrap();
        assert!(index(&root.0, &pin, 1).unwrap_err().contains("incomplete"));
    }
}
