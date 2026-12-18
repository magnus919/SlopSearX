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

pub(super) const RECEIPT_SCHEMA: &str = "coverage-acquisition-http-receipt/1";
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

/// Owns the private receipt slot and wire observation together. Dropping an
/// in-flight exchange cannot discard bytes already received by that slot.
#[cfg(any(target_os = "linux", test))]
pub(super) struct CapturedExchange {
    dir: std::os::fd::OwnedFd,
    sequence: usize,
    binding: Value,
    wire: super::acquisition_wire::Attempt,
    dispatch_offset_us: Option<u64>,
    exchange_started: bool,
    close_started: bool,
}

#[cfg(any(target_os = "linux", test))]
impl CapturedExchange {
    pub(super) fn start(
        dir: &impl std::os::fd::AsFd,
        sequence: usize,
        binding: Value,
    ) -> Result<Self, String> {
        if !(1..=STAGE_CAP).contains(&sequence)
            || binding["sequence"] != sequence
            || binding["schema"] != RECEIPT_SCHEMA
            || BINDINGS.iter().any(|key| binding.get(key).is_none())
            || binding["status"] != "attempted"
            || !binding["request_sha256"].as_str().is_some_and(is_digest)
        {
            return Err("invalid frozen collection request receipt binding".into());
        }
        let stat = nix::sys::stat::fstat(dir).map_err(|error| error.to_string())?;
        if stat.st_mode & 0o7777 != 0o700
            || nix::sys::stat::SFlag::from_bits_truncate(stat.st_mode)
                & nix::sys::stat::SFlag::S_IFMT
                != nix::sys::stat::SFlag::S_IFDIR
        {
            return Err("capture does not own a private directory".into());
        }
        let owned = dir
            .as_fd()
            .try_clone_to_owned()
            .map_err(|error| error.to_string())?;
        let raw = canonical_document(&binding)?;
        if raw.len() as u64 > RECEIPT_LIMIT {
            return Err("frozen collection request receipt exceeds its byte limit".into());
        }
        write_capture_file(dir, &format!("http-{sequence:04}-start.json"), &raw)?;
        Ok(Self {
            dir: owned,
            sequence,
            binding,
            wire: super::acquisition_wire::Attempt::default(),
            dispatch_offset_us: None,
            exchange_started: false,
            close_started: false,
        })
    }

    pub(super) fn sequence(&self) -> usize {
        self.sequence
    }

    pub(super) fn wire(&self) -> &super::acquisition_wire::Attempt {
        &self.wire
    }

    pub(super) async fn exchange(
        &mut self,
        transport: &super::acquisition_wire::AcquisitionWire,
        request: reqwest::Request,
        deadline: tokio::time::Instant,
        stage_start: tokio::time::Instant,
        on_dispatch: impl FnOnce(tokio::time::Instant),
    ) -> Result<(), String> {
        if self.exchange_started {
            return Err("frozen collection request receipt already used".into());
        }
        self.exchange_started = true;
        let offset = &mut self.dispatch_offset_us;
        transport
            .exchange_into(request, deadline, &mut self.wire, |instant| {
                *offset =
                    u64::try_from(instant.saturating_duration_since(stage_start).as_micros()).ok();
                on_dispatch(instant);
            })
            .await;
        Ok(())
    }

    pub(super) fn finish(
        mut self,
        failure: Option<&str>,
    ) -> Result<super::acquisition_wire::Attempt, String> {
        use super::acquisition_wire::Failure;

        let wire_failure = match self.wire.failure {
            Some(Failure::Deadline) if self.wire.dispatched => Some("request_timeout"),
            Some(Failure::Deadline) => Some("request_deadline_before_dispatch"),
            Some(Failure::Limit) => Some("response_body_cap"),
            Some(Failure::Connect | Failure::Stream) => Some("transport_or_partial_response"),
            None => None,
        };
        let fully_received = self.wire.complete;
        let failure = wire_failure.or(failure);
        if !fully_received && failure.is_none() {
            return Err("undispatched frozen collection request has no failure code".into());
        }
        self.close(fully_received, failure)?;
        Ok(std::mem::take(&mut self.wire))
    }

    fn close(&mut self, complete: bool, failure: Option<&str>) -> Result<(), String> {
        self.close_started = true;
        let raw = &self.wire.raw;
        let overflow = raw.len() > RESPONSE_LIMIT;
        if overflow
            && (raw.len() != RESPONSE_LIMIT + 1
                || failure != Some("response_body_cap")
                || self.wire.observed_bytes > STAGE_TRANSFER_LIMIT)
        {
            return Err("invalid frozen collection response overflow witness".into());
        }
        if !overflow && self.wire.observed_bytes != raw.len() {
            return Err("invalid frozen collection response prefix length".into());
        }
        let dispatched = self.wire.dispatched;
        let status = match (dispatched, complete, failure.is_some()) {
            (false, _, _) => "failed-before-dispatch",
            (true, false, _) => "partial-or-transport-failure",
            (true, true, true) => "rejected-response",
            (true, true, false) => "complete",
        };
        let body = &raw[..raw.len().min(RESPONSE_LIMIT)];
        let receipt = self
            .binding
            .as_object_mut()
            .ok_or("invalid frozen collection receipt object")?;
        receipt.insert("status".into(), json!(status));
        receipt.insert("failure_code".into(), json!(failure));
        receipt.insert("dispatched".into(), json!(dispatched));
        receipt.insert(
            "dispatch_offset_us".into(),
            json!(self.dispatch_offset_us.filter(|_| dispatched)),
        );
        receipt.insert(
            "response_status".into(),
            json!(self.wire.response.as_ref().map(|head| head.status.as_u16())),
        );
        receipt.insert("complete".into(), json!(complete));
        receipt.insert("response_bytes".into(), json!(self.wire.observed_bytes));
        receipt.insert(
            "response_sha256".into(),
            json!((complete || !body.is_empty()).then(|| digest(body))),
        );
        let final_bytes = canonical_document(&self.binding)?;
        if final_bytes.len() as u64 > RECEIPT_LIMIT {
            return Err("frozen collection final receipt exceeds its byte limit".into());
        }
        let sequence = self.sequence;
        write_capture_file(&self.dir, &format!("http-{sequence:04}-response.bin"), raw)?;
        write_capture_file(
            &self.dir,
            &format!("http-{sequence:04}-final.json"),
            &final_bytes,
        )
    }
}

#[cfg(any(target_os = "linux", test))]
impl Drop for CapturedExchange {
    fn drop(&mut self) {
        if !self.close_started {
            // Publication is fail-closed if this cannot write a complete slot.
            let _ = self.close(false, Some("collection_exchange_cancelled"));
        }
    }
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn write_capture_file(
    dir: &impl std::os::fd::AsFd,
    name: &str,
    bytes: &[u8],
) -> Result<(), String> {
    use nix::{
        fcntl::{OFlag, openat},
        unistd::fsync,
    };
    use std::fs::File;

    let fd = openat(
        dir,
        name,
        OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        Mode::S_IRUSR | Mode::S_IWUSR,
    )
    .map_err(|error| format!("{name}: {error}"))?;
    let mut file = File::from(fd);
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|error| format!("{name}: {error}"))?;
    fsync(dir).map_err(|error| format!("{name}: {error}"))
}

pub(super) fn read(dir: &Dir, name: &str, max_bytes: u64) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    read_private(dir, name, &entry_stat(dir, name)?, max_bytes, |chunk| {
        bytes.extend_from_slice(chunk);
    })?;
    Ok(bytes)
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn canonical_document(value: &impl serde::Serialize) -> Result<Vec<u8>, String> {
    let raw = serde_json::to_string(value).map_err(|error| error.to_string())?;
    let mut bytes =
        canonical_json_text(&raw, JsonProfile::Utf8Compact).map_err(|error| error.to_string())?;
    bytes.push(b'\n');
    if bytes.len() > ssx_json::MAX_JSON_BYTES {
        return Err("native collection document exceeds its byte limit".into());
    }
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

#[cfg(any(target_os = "linux", test))]
pub(super) struct DispatchEvidence {
    pub(super) offsets: Vec<Value>,
    pub(super) transfer_bytes: u64,
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn dispatch_evidence(dir: &Dir, index: &[u8]) -> Result<DispatchEvidence, String> {
    let ledger = parse(index)?;
    let entries = ledger["entries"]
        .as_array()
        .filter(|entries| entries.len() <= STAGE_CAP)
        .ok_or("invalid native dispatch receipt inventory")?;
    let mut offsets = Vec::new();
    let mut transfer_bytes = 0_u64;
    for (position, row) in entries.iter().enumerate() {
        let sequence = position + 1;
        let name = format!("http-{sequence:04}-final.json");
        if row["sequence"] != sequence || row["final_file"] != name {
            return Err("native dispatch receipt sequence mismatch".into());
        }
        let raw = read(dir, &name, RECEIPT_LIMIT)?;
        if row["final_sha256"] != digest(&raw) {
            return Err("native dispatch receipt digest mismatch".into());
        }
        let final_receipt = parse(&raw)?;
        if final_receipt["dispatched"] == false {
            if !final_receipt["dispatch_offset_us"].is_null() {
                return Err("undispatched native request has a dispatch offset".into());
            }
            continue;
        }
        if final_receipt["dispatched"] != true
            || final_receipt["dispatch_offset_us"].as_u64().is_none()
        {
            return Err("native request dispatch offset missing".into());
        }
        let request = final_receipt["request_bytes"]
            .as_u64()
            .ok_or("native request length missing")?;
        let response = final_receipt["response_bytes"]
            .as_u64()
            .ok_or("native response length missing")?;
        transfer_bytes = transfer_bytes
            .checked_add(request)
            .and_then(|total| total.checked_add(response))
            .filter(|&total| total <= STAGE_TRANSFER_LIMIT as u64)
            .ok_or("native acquisition transfer cap exceeded")?;
        offsets.push(json!({
            "sequence": sequence,
            "operation_id": final_receipt["operation_id"],
            "engine": final_receipt["engine"],
            "dispatch_offset_us": final_receipt["dispatch_offset_us"],
        }));
    }
    Ok(DispatchEvidence {
        offsets,
        transfer_bytes,
    })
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

    fn request_binding() -> Value {
        json!({
            "schema": RECEIPT_SCHEMA, "sequence": 1, "operation_id": "research-1",
            "engine": "wikipedia", "method": "GET", "host": "example.test", "path": "/",
            "request_sha256": digest(b"request"), "request_bytes": 7,
            "timeout_seconds": 5.0, "status": "attempted",
        })
    }

    fn receipts(root: &Path, raw: &[u8], mutate: impl FnOnce(&mut Value)) -> (Vec<u8>, Vec<u8>) {
        let start = request_binding();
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

    #[tokio::test]
    async fn cancellation_publishes_the_actual_partial_response_as_incomplete() {
        use crate::{acquisition_wire::AcquisitionWire, owned_wire};
        use std::time::Duration;
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpListener,
            time::Instant,
        };

        let root = scratch();
        let pin = manifest(&root.0);
        let dir = Dir::open(&root.0, DIRECTORY_FLAGS, Mode::empty()).unwrap();
        let mut slot = CapturedExchange::start(&dir, 1, request_binding()).unwrap();
        assert!(CapturedExchange::start(&dir, 1, request_binding()).is_err());
        assert!(index(&root.0, &pin, 1).is_err());
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let client = owned_wire::client_builder()
            .https_only(false)
            .build()
            .unwrap();
        let request = client
            .get(format!("http://{}/", listener.local_addr().unwrap()))
            .build()
            .unwrap();
        let wire = AcquisitionWire::with_test_client(client, RESPONSE_LIMIT);
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(stream.read_u8().await.unwrap());
                assert!(request.len() < 4096);
            }
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nabc")
                .await
                .unwrap();
            let mut byte = [0];
            assert_eq!(stream.read(&mut byte).await.unwrap(), 0);
        });
        let outcome = tokio::time::timeout(
            Duration::from_secs(2),
            slot.exchange(
                &wire,
                request,
                Instant::now() + Duration::from_secs(8),
                Instant::now(),
                |_| {},
            ),
        )
        .await;
        assert!(outcome.is_err());
        drop(slot);
        server.await.unwrap();

        let result = parse(&index(&root.0, &pin, 1).unwrap()).unwrap();
        assert_eq!(result["entries"][0]["raw_response_bytes"], 3);
        assert_eq!(result["entries"][0]["raw_response_complete"], false);
        assert_eq!(result["entries"][0]["raw_response_sha256"], digest(b"abc"));
        let terminal = parse(&read(&dir, "http-0001-final.json", RECEIPT_LIMIT).unwrap()).unwrap();
        assert_eq!(terminal["failure_code"], "collection_exchange_cancelled");
        assert_eq!(terminal["response_status"], 200);
        assert!(terminal["dispatch_offset_us"].is_u64());
        let dispatches = dispatch_evidence(&dir, &index(&root.0, &pin, 1).unwrap()).unwrap();
        assert_eq!(dispatches.transfer_bytes, 10);
        assert_eq!(
            dispatches.offsets,
            vec![json!({
                "sequence": 1, "operation_id": "research-1", "engine": "wikipedia",
                "dispatch_offset_us": terminal["dispatch_offset_us"],
            })]
        );
    }

    #[test]
    fn finished_exchange_is_indexed_and_cannot_be_replaced() {
        let root = scratch();
        let pin = manifest(&root.0);
        let dir = Dir::open(&root.0, DIRECTORY_FLAGS, Mode::empty()).unwrap();
        let mut slot = CapturedExchange::start(&dir, 1, request_binding()).unwrap();
        slot.wire.dispatched = true;
        slot.wire.complete = true;
        slot.wire.raw = b"ok".to_vec();
        slot.wire.observed_bytes = 2;
        slot.dispatch_offset_us = Some(52);
        let response = slot.finish(None).unwrap();
        assert_eq!(response.raw, b"ok");

        let result = parse(&index(&root.0, &pin, 1).unwrap()).unwrap();
        assert_eq!(result["entries"][0]["raw_response_complete"], true);
        assert_eq!(result["entries"][0]["raw_response_sha256"], digest(b"ok"));
        assert!(CapturedExchange::start(&dir, 1, request_binding()).is_err());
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
