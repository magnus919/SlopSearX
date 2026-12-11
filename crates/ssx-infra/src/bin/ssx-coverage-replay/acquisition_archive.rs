//! Private, source-bound physical attempt receipts for a frozen replay.

use super::{
    acquisition::STAGE_CAP,
    frozen_pools::{document, sync_directory, write_once},
    read_bounded,
    transport::{Engine, digest, is_digest},
};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use ssx_infra::http::Request;
#[cfg(unix)]
use std::os::unix::fs::DirBuilderExt;
use std::{
    fs::{self, DirBuilder},
    path::{Path, PathBuf},
    sync::Mutex,
};

const DIRECTORY: &str = "http-attempts";
const START_SCHEMA: &str = "slopsearx-coverage-replay-http-start/1";
const FINAL_SCHEMA: &str = "slopsearx-coverage-replay-http-final/1";
const MAX_RECEIPT_BYTES: usize = 4096;

pub(super) fn request_digest(request: &Request) -> String {
    let mut material = Sha256::new();
    material.update(request.method.as_str());
    material.update([0]);
    material.update(request.url.as_str());
    material.update([0]);
    for (index, (name, value)) in request.headers.iter().enumerate() {
        if index != 0 {
            material.update(b"\n");
        }
        material.update(name.as_str());
        material.update(b":");
        material.update(value.as_bytes());
    }
    material.update([0]);
    material.update(&request.body);
    material
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub(super) struct AcquisitionArchive {
    root: PathBuf,
    state: Mutex<ArchiveState>,
}

#[derive(Default)]
struct ArchiveState {
    slots: Vec<Slot>,
    overflowed: bool,
}

struct Slot {
    start_sha256: String,
    final_sha256: Option<String>,
    dispatched: bool,
}

#[derive(Serialize)]
pub(super) struct TerminalAttempt {
    pub(super) dispatched: bool,
    pub(super) outcome: &'static str,
    pub(super) response_status: Option<u16>,
    pub(super) response_bytes: usize,
    pub(super) response_sha256: Option<String>,
}

impl AcquisitionArchive {
    pub(super) fn create(root: &Path) -> Result<Self, String> {
        let path = root.join(DIRECTORY);
        let mut builder = DirBuilder::new();
        #[cfg(unix)]
        builder.mode(0o700);
        builder.create(&path).map_err(|error| error.to_string())?;
        sync_directory(root).map_err(|error| error.to_string())?;
        Ok(Self {
            root: path,
            state: Mutex::default(),
        })
    }

    pub(super) fn start(
        &self,
        operation: &str,
        engine: Engine,
        request: &Request,
        request_bytes: usize,
    ) -> Result<usize, String> {
        let mut state = self.state.lock().expect("acquisition archive mutex");
        if state.slots.len() >= STAGE_CAP {
            state.overflowed = true;
            return Err("acquisition HTTP attempt archive limit exceeded".into());
        }
        let sequence = state.slots.len() + 1;
        let request_sha256 = request_digest(request);
        let bytes = document(&json!({
            "schema": START_SCHEMA,
            "sequence": sequence,
            "operation_id": operation,
            "engine": engine,
            "request_sha256": request_sha256,
            "request_bytes": request_bytes,
            "fresh_execution_authorized": false,
        }))?;
        state.slots.push(Slot {
            start_sha256: digest(&bytes),
            final_sha256: None,
            dispatched: false,
        });
        write_once(
            &self.root.join(format!("http-{sequence:04}-start.json")),
            &bytes,
        )?;
        sync_directory(&self.root).map_err(|error| error.to_string())?;
        Ok(sequence)
    }

    pub(super) fn finish(&self, sequence: usize, result: TerminalAttempt) -> Result<(), String> {
        let mut state = self.state.lock().expect("acquisition archive mutex");
        let slot = sequence
            .checked_sub(1)
            .and_then(|index| state.slots.get_mut(index))
            .ok_or("unknown acquisition HTTP attempt sequence")?;
        let bytes = document(&json!({
            "schema": FINAL_SCHEMA,
            "sequence": sequence,
            "start_sha256": slot.start_sha256,
            "attempt": result,
        }))?;
        write_once(
            &self.root.join(format!("http-{sequence:04}-final.json")),
            &bytes,
        )?;
        sync_directory(&self.root).map_err(|error| error.to_string())?;
        slot.final_sha256 = Some(digest(&bytes));
        slot.dispatched = result.dispatched;
        Ok(())
    }

    pub(super) fn inventory(&self, admitted: usize) -> Result<Value, String> {
        let state = self.state.lock().expect("acquisition archive mutex");
        let slots = &state.slots;
        if state.overflowed
            || slots.iter().any(|slot| slot.final_sha256.is_none())
            || slots.iter().filter(|slot| slot.dispatched).count() != admitted
        {
            return Err("acquisition HTTP attempt archive is incomplete".into());
        }
        let rows: Vec<_> = slots
            .iter()
            .enumerate()
            .map(|(index, slot)| {
                json!({
                    "sequence": index + 1,
                    "start_sha256": slot.start_sha256,
                    "final_sha256": slot.final_sha256,
                })
            })
            .collect();
        Ok(json!({"directory": DIRECTORY, "attempts": rows}))
    }
}

fn read_receipt(path: &Path, pin: &Value) -> Result<Value, String> {
    if !fs::symlink_metadata(path).is_ok_and(|info| info.is_file()) {
        return Err("frozen replay HTTP receipt requires a regular file".into());
    }
    let raw = read_bounded(path, MAX_RECEIPT_BYTES)?;
    if *pin != digest(&raw) {
        return Err("frozen replay HTTP receipt digest mismatch".into());
    }
    let value = serde_json::from_slice(&raw).map_err(|_| "invalid frozen replay HTTP receipt")?;
    if document(&value)? != raw {
        return Err("frozen replay HTTP receipt is not canonical".into());
    }
    Ok(value)
}

pub(super) fn verify_inventory(
    root: &Path,
    index: &Value,
    operations: &[Value],
) -> Result<(), String> {
    let Some(archive) = index.get("http_attempt_archive") else {
        return Ok(());
    };
    let rows = archive["attempts"]
        .as_array()
        .filter(|rows| rows.len() <= STAGE_CAP && archive["directory"] == DIRECTORY)
        .ok_or("invalid frozen replay HTTP receipt inventory")?;
    let directory = root.join(DIRECTORY);
    if !fs::symlink_metadata(&directory).is_ok_and(|info| info.is_dir()) {
        return Err("frozen replay HTTP receipt directory is missing or invalid".into());
    }
    let expected_files = rows.len() * 2;
    if fs::read_dir(&directory)
        .map_err(|error| error.to_string())?
        .take(expected_files + 1)
        .count()
        != expected_files
    {
        return Err("frozen replay HTTP receipt inventory is incomplete".into());
    }
    let mut dispatched = 0;
    for (offset, row) in rows.iter().enumerate() {
        let seq = offset + 1;
        let start = read_receipt(
            &directory.join(format!("http-{seq:04}-start.json")),
            &row["start_sha256"],
        )?;
        let end = read_receipt(
            &directory.join(format!("http-{seq:04}-final.json")),
            &row["final_sha256"],
        )?;
        if row["sequence"] != seq
            || start["schema"] != START_SCHEMA
            || end["schema"] != FINAL_SCHEMA
            || start["sequence"] != seq
            || end["sequence"] != seq
            || end["start_sha256"] != row["start_sha256"]
            || start["fresh_execution_authorized"] != false
            || !start["request_sha256"].as_str().is_some_and(is_digest)
            || !operations
                .iter()
                .any(|op| op["operation_id"] == start["operation_id"])
        {
            return Err("frozen replay HTTP receipt binding mismatch".into());
        }
        let was_dispatched = end["attempt"]["dispatched"]
            .as_bool()
            .ok_or("frozen replay HTTP receipt missing dispatch status")?;
        dispatched += usize::from(was_dispatched);
    }
    if index["admitted_replay_requests"] != dispatched {
        return Err("frozen replay HTTP admission count mismatch".into());
    }
    Ok(())
}
