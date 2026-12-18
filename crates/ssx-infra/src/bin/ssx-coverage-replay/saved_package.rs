//! Verify the exact byte inventory of a legacy saved collection and capture package.

use super::{
    MAX_ARTIFACT_INVENTORY_TOTAL_BYTES,
    transport::{digest, is_digest},
};
use super::{acquisition::valid_uuid, operator_checkout::valid_revision};
use nix::{
    NixPath,
    dir::Dir,
    errno::Errno,
    fcntl::{AtFlags, OFlag, openat},
    sys::stat::{FileStat, Mode, SFlag, fstat, fstatat},
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Write},
    path::Path,
};

const MAX_FILE_BYTES: u64 = 64_000_000;
const MAX_SIDECAR_BYTES: u64 = 2_000_000;
const PLAN_NAME: &str = "acquisition-plan.json";
const MAX_ORIGIN_ENTRIES: usize = 8_192;
const MAX_ORIGIN_DIRECTORIES: usize = 1_024;
const MAX_ORIGIN_DEPTH: usize = 32;
const REGISTERED_ORIGIN_PROTOCOL_SHA256: &str =
    "647d1a09b9594f04798a9b891e609ed710c37111da62ecbf3e8e34d1b183c2bb";
const REGISTERED_ORIGIN_PROTOCOL: &[u8] = include_bytes!(
    "../../../../../docs/experiments/evidence/coverage-first-study/saved-development-method-materials/protocol.json"
);
pub(super) const DIRECTORY_FLAGS: OFlag = OFlag::O_RDONLY
    .union(OFlag::O_DIRECTORY)
    .union(OFlag::O_NOFOLLOW)
    .union(OFlag::O_CLOEXEC);
const FILE_FLAGS: OFlag = OFlag::O_RDONLY
    .union(OFlag::O_NOFOLLOW)
    .union(OFlag::O_NONBLOCK)
    .union(OFlag::O_CLOEXEC);

// Field order is part of the Python package digest, which uses sorted JSON keys.
#[derive(Serialize)]
pub(super) struct FileRow {
    pub(super) bytes: u64,
    pub(super) name: String,
    pub(super) sha256: String,
    pub(super) tree: &'static str,
}

#[derive(Clone)]
struct EntryObservation {
    name: String,
    stat: FileStat,
    tree: &'static str,
}

fn identity_matches(first: &FileStat, second: &FileStat) -> bool {
    (first.st_dev, first.st_ino, first.st_mode, first.st_size)
        == (second.st_dev, second.st_ino, second.st_mode, second.st_size)
}

fn stable_stat_matches(first: &FileStat, second: &FileStat) -> bool {
    first.st_dev == second.st_dev
        && first.st_ino == second.st_ino
        && first.st_nlink == second.st_nlink
        && first.st_mode == second.st_mode
        && first.st_uid == second.st_uid
        && first.st_gid == second.st_gid
        && first.st_rdev == second.st_rdev
        && first.st_size == second.st_size
        && first.st_blksize == second.st_blksize
        && first.st_blocks == second.st_blocks
        && first.st_mtime == second.st_mtime
        && first.st_mtime_nsec == second.st_mtime_nsec
        && first.st_ctime == second.st_ctime
        && first.st_ctime_nsec == second.st_ctime_nsec
}

pub(super) fn directory_stat(dir: &Dir) -> Result<FileStat, String> {
    let info = fstat(dir).map_err(|error| error.to_string())?;
    if info.st_mode & 0o7777 != 0o700 {
        return Err("saved corpus directory must have mode 0700".into());
    }
    Ok(info)
}

pub(super) fn entry_stat<P: NixPath + ?Sized>(dir: &Dir, entry: &P) -> Result<FileStat, String> {
    fstatat(dir, entry, AtFlags::AT_SYMLINK_NOFOLLOW).map_err(|error| error.to_string())
}

pub(super) fn read_private<P: NixPath + ?Sized>(
    dir: &Dir,
    entry: &P,
    expected: &FileStat,
    limit: u64,
    mut accept: impl FnMut(&[u8]),
) -> Result<u64, String> {
    let expected_bytes =
        u64::try_from(expected.st_size).map_err(|_| "saved corpus file length is invalid")?;
    if SFlag::from_bits_truncate(expected.st_mode) & SFlag::S_IFMT != SFlag::S_IFREG
        || expected.st_mode & 0o7777 != 0o600
        || expected_bytes > limit
    {
        return Err(
            "saved corpus file must be regular, mode 0600 and within the byte limit".into(),
        );
    }
    let fd = openat(dir, entry, FILE_FLAGS, Mode::empty()).map_err(|error| error.to_string())?;
    if !identity_matches(expected, &fstat(&fd).map_err(|error| error.to_string())?) {
        return Err("saved corpus file changed before reading".into());
    }
    let file = File::from(fd);
    let mut limited = (&file).take(limit + 1);
    let mut buffer = [0; 64 * 1024];
    loop {
        let count = limited
            .read(&mut buffer)
            .map_err(|error| error.to_string())?;
        if count == 0 {
            break;
        }
        accept(&buffer[..count]);
    }
    if limit + 1 - limited.limit() != expected_bytes
        || !identity_matches(expected, &fstat(&file).map_err(|error| error.to_string())?)
        || !identity_matches(expected, &entry_stat(dir, entry)?)
    {
        return Err("saved corpus file changed while reading".into());
    }
    Ok(expected_bytes)
}

#[derive(Clone, Copy)]
struct OriginTraversalLimits {
    entries: usize,
    directories: usize,
    depth: usize,
    total_bytes: u64,
}

const REGISTERED_ORIGIN_LIMITS: OriginTraversalLimits = OriginTraversalLimits {
    entries: MAX_ORIGIN_ENTRIES,
    directories: MAX_ORIGIN_DIRECTORIES,
    depth: MAX_ORIGIN_DEPTH,
    total_bytes: MAX_ARTIFACT_INVENTORY_TOTAL_BYTES,
};

#[derive(Default)]
struct OriginTraversalBudget {
    entries: usize,
    directories: usize,
    total_bytes: u64,
}

struct OriginTraversal<'a> {
    limits: Option<OriginTraversalLimits>,
    budget: &'a mut OriginTraversalBudget,
    rows: Option<Vec<FileRow>>,
    observations: Option<&'a mut Vec<EntryObservation>>,
}

fn directory_entries(
    dir: &mut Dir,
    limits: Option<OriginTraversalLimits>,
    budget: &mut OriginTraversalBudget,
) -> Result<Vec<nix::dir::Entry>, String> {
    let mut entries = dir.iter();
    if let Some(limits) = limits {
        entries.try_fold(
            Vec::new(),
            |mut entries, entry| -> Result<Vec<nix::dir::Entry>, String> {
                let entry = entry.map_err(|error| error.to_string())?;
                if matches!(entry.file_name().to_str(), Ok("." | "..")) {
                    return Ok(entries);
                }
                budget.entries = budget
                    .entries
                    .checked_add(1)
                    .filter(|count| *count <= limits.entries)
                    .ok_or("saved corpus origin directory entry limit exceeded")?;
                entries.push(entry);
                Ok(entries)
            },
        )
    } else {
        entries
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())
    }
}

fn collect(
    dir: &mut Dir,
    prefix: &str,
    tree: &'static str,
    depth: usize,
    traversal: &mut OriginTraversal<'_>,
) -> Result<(), String> {
    if traversal.limits.is_some_and(|limits| depth > limits.depth) {
        return Err("saved corpus origin directory depth limit exceeded".into());
    }
    // The origin inspection path caps entries before retaining them. The
    // existing verify-saved-package path preserves its historical behavior.
    let directory_before = if traversal.limits.is_some() {
        Some(fstat(&*dir).map_err(|error| error.to_string())?)
    } else {
        None
    };
    let entries = directory_entries(dir, traversal.limits, traversal.budget)?;
    for entry in entries {
        let entry = entry.file_name();
        let name = entry
            .to_str()
            .map_err(|_| "saved corpus entry name is not UTF-8")?;
        if name == "." || name == ".." {
            continue;
        }
        let relative = if prefix.is_empty() {
            name.to_owned()
        } else {
            format!("{prefix}/{name}")
        };
        let info = entry_stat(dir, entry)?;
        if let Some(observations) = traversal.observations.as_deref_mut() {
            observations.push(EntryObservation {
                name: relative.clone(),
                stat: info,
                tree,
            });
        }
        match SFlag::from_bits_truncate(info.st_mode) & SFlag::S_IFMT {
            SFlag::S_IFDIR => {
                let child_depth = if let Some(limits) = traversal.limits {
                    traversal.budget.directories = traversal
                        .budget
                        .directories
                        .checked_add(1)
                        .filter(|count| *count <= limits.directories)
                        .ok_or("saved corpus origin directory count limit exceeded")?;
                    depth
                        .checked_add(1)
                        .filter(|child_depth| *child_depth <= limits.depth)
                        .ok_or("saved corpus origin directory depth limit exceeded")?
                } else {
                    depth.saturating_add(1)
                };
                let mut child = Dir::openat(&*dir, entry, DIRECTORY_FLAGS, Mode::empty())
                    .map_err(|error| error.to_string())?;
                let opened = directory_stat(&child)?;
                if !identity_matches(&info, &opened) {
                    return Err("saved corpus directory changed before reading".into());
                }
                collect(&mut child, &relative, tree, child_depth, traversal)?;
                let current = entry_stat(dir, entry)?;
                if (traversal.limits.is_some() && !stable_stat_matches(&opened, &current))
                    || !identity_matches(&opened, &current)
                {
                    return Err("saved corpus directory changed while reading".into());
                }
            }
            SFlag::S_IFREG => {
                if let Some(limits) = traversal.limits {
                    let bytes = u64::try_from(info.st_size)
                        .map_err(|_| "saved corpus file length is invalid")?;
                    if bytes > MAX_FILE_BYTES {
                        return Err(
                            "saved corpus file must be regular, mode 0600 and within the byte limit"
                                .into(),
                        );
                    }
                    traversal.budget.total_bytes = traversal
                        .budget
                        .total_bytes
                        .checked_add(bytes)
                        .filter(|total| *total <= limits.total_bytes)
                        .ok_or("saved corpus origin aggregate byte limit exceeded")?;
                }
                if let Some(rows) = traversal.rows.as_mut() {
                    let mut sha = Sha256::new();
                    let bytes =
                        read_private(dir, entry, &info, MAX_FILE_BYTES, |chunk| sha.update(chunk))?;
                    rows.push(FileRow {
                        bytes,
                        name: relative,
                        sha256: sha
                            .finalize()
                            .iter()
                            .map(|byte| format!("{byte:02x}"))
                            .collect(),
                        tree,
                    });
                } else if info.st_mode & 0o7777 != 0o600
                    || u64::try_from(info.st_size).map_or(true, |bytes| bytes > MAX_FILE_BYTES)
                {
                    return Err(
                        "saved corpus file must be regular, mode 0600 and within the byte limit"
                            .into(),
                    );
                }
            }
            _ => return Err("saved corpus contains a symlink or non-regular file".into()),
        }
    }
    if let Some(directory_before) = directory_before {
        let directory_after = fstat(&*dir).map_err(|error| error.to_string())?;
        if !stable_stat_matches(&directory_before, &directory_after) {
            return Err("saved corpus directory changed while reading".into());
        }
    }
    Ok(())
}

fn tree_rows(
    path: &Path,
    tree: &'static str,
    limits: Option<OriginTraversalLimits>,
    budget: &mut OriginTraversalBudget,
    read_files: bool,
    mut observations: Option<&mut Vec<EntryObservation>>,
) -> Result<Vec<FileRow>, String> {
    if let Some(limits) = limits {
        budget.directories = budget
            .directories
            .checked_add(1)
            .filter(|count| *count <= limits.directories)
            .ok_or("saved corpus origin directory count limit exceeded")?;
    }
    let mut root =
        Dir::open(path, DIRECTORY_FLAGS, Mode::empty()).map_err(|error| error.to_string())?;
    let opened = directory_stat(&root)?;
    if let Some(observations) = observations.as_deref_mut() {
        observations.push(EntryObservation {
            name: String::new(),
            stat: opened,
            tree,
        });
    }
    let mut traversal = OriginTraversal {
        limits,
        budget,
        rows: read_files.then(Vec::new),
        observations,
    };
    collect(&mut root, "", tree, 0, &mut traversal)?;
    let current =
        Dir::open(path, DIRECTORY_FLAGS, Mode::empty()).map_err(|error| error.to_string())?;
    let current_stat = directory_stat(&current)?;
    if (limits.is_some() && !stable_stat_matches(&opened, &current_stat))
        || (limits.is_none() && !identity_matches(&opened, &current_stat))
    {
        return Err("saved corpus package root changed while reading".into());
    }
    let mut rows = traversal.rows.unwrap_or_default();
    rows.sort_unstable_by(|left, right| left.name.cmp(&right.name));
    Ok(rows)
}

fn verify_registered_origin(
    collection: &Path,
    capture: &Path,
    limits: OriginTraversalLimits,
    expected: &str,
) -> Result<Vec<FileRow>, String> {
    verify_with_limits(collection, capture, Some(limits), expected)
}

pub(super) fn verify_import_package(
    collection: &Path,
    capture: &Path,
    expected: &str,
    plan: PlanPin<'_>,
    runner: RunnerSourcePin<'_>,
) -> Result<Vec<FileRow>, String> {
    let rows = verify_registered_origin(collection, capture, REGISTERED_ORIGIN_LIMITS, expected)?;
    verify_plan(collection, capture, &rows, plan)?;
    verify_runner_source(collection, capture, runner)?;
    Ok(rows)
}

fn verify(collection: &Path, capture: &Path, expected: &str) -> Result<Vec<FileRow>, String> {
    verify_with_limits(collection, capture, None, expected)
}

fn verify_with_limits(
    collection: &Path,
    capture: &Path,
    limits: Option<OriginTraversalLimits>,
    expected: &str,
) -> Result<Vec<FileRow>, String> {
    verify_with_limits_and_after_read(collection, capture, limits, expected, || {})
}

fn verify_with_limits_and_after_read(
    collection: &Path,
    capture: &Path,
    limits: Option<OriginTraversalLimits>,
    expected: &str,
    after_read: impl FnOnce(),
) -> Result<Vec<FileRow>, String> {
    if !is_digest(expected) {
        return Err("invalid saved corpus package SHA-256 pin".into());
    }
    let mut budget = OriginTraversalBudget::default();
    let mut observations = limits.map(|_| Vec::new());
    let mut rows = tree_rows(
        collection,
        "collection",
        limits,
        &mut budget,
        true,
        observations.as_mut(),
    )?;
    rows.extend(tree_rows(
        capture,
        "capture",
        limits,
        &mut budget,
        true,
        observations.as_mut(),
    )?);
    let mut encoded = serde_json::to_vec(&rows).map_err(|error| error.to_string())?;
    encoded.push(b'\n');
    if digest(&encoded) != expected {
        return Err("saved corpus package digest mismatch".into());
    }
    after_read();
    if let (Some(limits), Some(mut original)) = (limits, observations) {
        original.sort_unstable_by(|left, right| {
            (left.tree, &left.name).cmp(&(right.tree, &right.name))
        });
        let mut current = Vec::new();
        let mut rewalk_budget = OriginTraversalBudget::default();
        let _ = tree_rows(
            collection,
            "collection",
            Some(limits),
            &mut rewalk_budget,
            false,
            Some(&mut current),
        )?;
        let _ = tree_rows(
            capture,
            "capture",
            Some(limits),
            &mut rewalk_budget,
            false,
            Some(&mut current),
        )?;
        current.sort_unstable_by(|left, right| {
            (left.tree, &left.name).cmp(&(right.tree, &right.name))
        });
        if original.len() != current.len()
            || original.iter().zip(&current).any(|(before, after)| {
                before.tree != after.tree
                    || before.name != after.name
                    || !stable_stat_matches(&before.stat, &after.stat)
            })
        {
            return Err("saved corpus package changed after reading".into());
        }
    }
    Ok(rows)
}

pub(super) struct PlanPin<'a> {
    pub(super) sha256: &'a str,
    pub(super) sidecar: Option<&'a Path>,
}

fn read_material(parent: &Path, name: &std::ffi::OsStr) -> Result<Option<Vec<u8>>, String> {
    let dir =
        Dir::open(parent, DIRECTORY_FLAGS, Mode::empty()).map_err(|error| error.to_string())?;
    let entry = match fstatat(&dir, name, AtFlags::AT_SYMLINK_NOFOLLOW) {
        Ok(entry) => entry,
        Err(Errno::ENOENT) => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    let mut bytes = Vec::new();
    read_private(&dir, name, &entry, MAX_SIDECAR_BYTES, |chunk| {
        bytes.extend_from_slice(chunk);
    })?;
    Ok(Some(bytes))
}

fn read_sidecar(collection: &Path, capture: &Path, sidecar: &Path) -> Result<Vec<u8>, String> {
    if !sidecar.is_absolute() {
        return Err("saved corpus sidecar must be an absolute file path".into());
    }
    let name = sidecar
        .file_name()
        .ok_or("saved corpus sidecar has no name")?;
    let parent = sidecar
        .parent()
        .ok_or("saved corpus sidecar has no parent")?
        .canonicalize()
        .map_err(|error| error.to_string())?;
    let normalized = parent.join(name);
    for root in [collection, capture] {
        if normalized.starts_with(root.canonicalize().map_err(|error| error.to_string())?) {
            return Err("saved corpus sidecar must be outside both package trees".into());
        }
    }
    read_material(&parent, name)?.ok_or_else(|| "saved corpus sidecar file unavailable".into())
}

pub(super) struct RunnerSourcePin<'a> {
    pub(super) sha256: &'a str,
    pub(super) sidecar: &'a Path,
}

struct OriginRegistrationPin {
    protocol_sha256: String,
    stage_uuid: String,
    source_revision: String,
    package_sha256: String,
    capture_producer_source_sha256: String,
}

fn registered_origin_pin() -> Result<OriginRegistrationPin, String> {
    let protocol_sha256 = digest(REGISTERED_ORIGIN_PROTOCOL);
    if protocol_sha256 != REGISTERED_ORIGIN_PROTOCOL_SHA256 {
        return Err("registered saved-origin protocol pin mismatch".into());
    }
    super::capture_schedule::validate_unique_json_keys(REGISTERED_ORIGIN_PROTOCOL)
        .map_err(|_| "registered saved-origin protocol is invalid")?;
    let protocol: serde_json::Value = serde_json::from_slice(REGISTERED_ORIGIN_PROTOCOL)
        .map_err(|_| "registered saved-origin protocol is invalid")?;
    let origin = protocol
        .get("saved_development_origin")
        .and_then(serde_json::Value::as_object)
        .ok_or("registered saved-origin protocol binding is invalid")?;
    let stage_uuid = origin
        .get("stage_uuid")
        .and_then(serde_json::Value::as_str)
        .ok_or("registered saved-origin protocol binding is invalid")?;
    let source_revision = origin
        .get("source_revision")
        .and_then(serde_json::Value::as_str)
        .ok_or("registered saved-origin protocol binding is invalid")?;
    let package_sha256 = origin
        .get("package_sha256")
        .and_then(serde_json::Value::as_str)
        .ok_or("registered saved-origin protocol binding is invalid")?;
    let capture_producer_source_sha256 = origin
        .get("capture_producer_source_sha256")
        .and_then(serde_json::Value::as_str)
        .ok_or("registered saved-origin protocol binding is invalid")?;
    if protocol.get("schema").and_then(serde_json::Value::as_str)
        != Some("coverage-first-study-protocol/3")
        || protocol
            .get("pool_input_mode")
            .and_then(serde_json::Value::as_str)
            != Some("frozen-pool/1")
        || protocol
            .get("pool_input_mode_by_stage")
            .and_then(serde_json::Value::as_object)
            .is_none_or(|modes| {
                modes.len() != 2
                    || modes.get("development").and_then(serde_json::Value::as_str)
                        != Some("saved-corpus/1")
                    || modes
                        .get("confirmation")
                        .and_then(serde_json::Value::as_str)
                        != Some("frozen-pool/1")
            })
        || protocol
            .get("inputs")
            .and_then(serde_json::Value::as_object)
            .and_then(|inputs| inputs.get("source_artifact_reuse"))
            .and_then(serde_json::Value::as_str)
            != Some("development-only")
        || origin.len() != 6
        || origin.keys().any(|key| {
            !matches!(
                key.as_str(),
                "stage_uuid"
                    | "source_revision"
                    | "package_sha256"
                    | "capture_producer_source_sha256"
                    | "historical_grades_reused"
                    | "original_quality_credit"
            )
        })
        || !valid_uuid(stage_uuid)
        || !valid_revision(source_revision)
        || !is_digest(package_sha256)
        || !is_digest(capture_producer_source_sha256)
        || origin
            .get("historical_grades_reused")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || origin
            .get("original_quality_credit")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
    {
        return Err("registered saved-origin protocol binding is invalid".into());
    }
    Ok(OriginRegistrationPin {
        protocol_sha256,
        stage_uuid: stage_uuid.to_owned(),
        source_revision: source_revision.to_owned(),
        package_sha256: package_sha256.to_owned(),
        capture_producer_source_sha256: capture_producer_source_sha256.to_owned(),
    })
}

fn inspect_origin_package(
    collection: &Path,
    capture: &Path,
    pin: &OriginRegistrationPin,
) -> Result<serde_json::Value, String> {
    let rows = verify_registered_origin(
        collection,
        capture,
        REGISTERED_ORIGIN_LIMITS,
        &pin.package_sha256,
    )?;
    Ok(serde_json::json!({
        "schema": "slopsearx-saved-origin-inspection/1",
        "status": "historical-origin-package-verified",
        "scope": "historical-origin-package-integrity-only",
        "inventory_observation": "entry identity and checked metadata matched on the bounded rewalk",
        "inspection_limitations": "no locks or atomic snapshot; entries can change after their last observation",
        "registered_protocol_sha256": pin.protocol_sha256.as_str(),
        "origin_stage_uuid": pin.stage_uuid.as_str(),
        "origin_source_revision": pin.source_revision.as_str(),
        "origin_package_sha256": pin.package_sha256.as_str(),
        "registered_capture_producer_source_sha256": pin.capture_producer_source_sha256.as_str(),
        "capture_producer_source": "not independently verified; only its public protocol pin is recorded",
        "historical_operation_runner_source": "not verified; no public source-sidecar digest is registered",
        "acquisition_plan": "not verified; no origin acquisition-plan digest is registered",
        "traversal_limits": {
            "entries": MAX_ORIGIN_ENTRIES,
            "directories": MAX_ORIGIN_DIRECTORIES,
            "depth": MAX_ORIGIN_DEPTH,
            "file_bytes": MAX_FILE_BYTES,
            "total_bytes": MAX_ARTIFACT_INVENTORY_TOTAL_BYTES,
        },
        "files": rows,
        "target_stage_eligible": false,
        "authority": "none",
        "import_performed": false,
        "historical_grades_reused": false,
        "original_quality_credit": false,
        "quality_credit": false,
        "current_search_calls": 0,
        "current_capture_calls": 0,
    }))
}

pub(super) fn inspect_registered_origin_cli(
    collection: &Path,
    capture: &Path,
) -> Result<(), String> {
    let pin = registered_origin_pin()?;
    let report = inspect_origin_package(collection, capture, &pin)?;
    let mut stdout = std::io::stdout().lock();
    serde_json::to_writer(&mut stdout, &report).map_err(|error| error.to_string())?;
    stdout.write_all(b"\n").map_err(|error| error.to_string())
}

fn verify_runner_source(
    collection: &Path,
    capture: &Path,
    pin: RunnerSourcePin<'_>,
) -> Result<serde_json::Value, String> {
    if !is_digest(pin.sha256) {
        return Err("invalid saved corpus historical runner source SHA-256 pin".into());
    }
    let bytes = read_sidecar(collection, capture, pin.sidecar)?;
    if digest(&bytes) != pin.sha256 {
        return Err("saved corpus historical runner source digest mismatch".into());
    }
    Ok(serde_json::json!({"sha256": pin.sha256, "bytes": bytes.len(), "executed": false}))
}

fn verify_plan(
    collection: &Path,
    capture: &Path,
    rows: &[FileRow],
    pin: PlanPin<'_>,
) -> Result<serde_json::Value, String> {
    if !is_digest(pin.sha256) {
        return Err("invalid saved corpus acquisition plan SHA-256 pin".into());
    }
    let archived = rows
        .iter()
        .find(|row| row.tree == "collection" && row.name == PLAN_NAME);
    let embedded = read_material(collection, std::ffi::OsStr::new(PLAN_NAME))?;
    match (archived, embedded.as_deref()) {
        (None, None) => {}
        (Some(row), Some(bytes)) if row.sha256 == digest(bytes) => {}
        _ => return Err("saved corpus embedded plan changed after package verification".into()),
    }
    let (bytes, source) = if let Some(sidecar) = pin.sidecar {
        let bytes = read_sidecar(collection, capture, sidecar)?;
        if embedded.as_ref().is_some_and(|plan| *plan != bytes) {
            return Err(
                "saved corpus plan sidecar conflicts with the verified embedded plan".into(),
            );
        }
        (bytes, "sidecar")
    } else {
        let bytes = embedded.ok_or("saved corpus has no embedded acquisition plan")?;
        (bytes, "embedded")
    };
    if digest(&bytes) != pin.sha256 {
        return Err("saved corpus acquisition plan digest mismatch".into());
    }
    Ok(serde_json::json!({"sha256": pin.sha256, "bytes": bytes.len(), "source": source}))
}

pub(super) fn cli(
    collection: &Path,
    capture: &Path,
    expected: &str,
    plan: Option<PlanPin<'_>>,
    runner_source: Option<RunnerSourcePin<'_>>,
) -> Result<(), String> {
    let rows = verify(collection, capture, expected)?;
    let verified_plan = plan
        .map(|pin| verify_plan(collection, capture, &rows, pin))
        .transpose()?;
    let verified_runner_source = runner_source
        .map(|pin| verify_runner_source(collection, capture, pin))
        .transpose()?;
    let receipt = serde_json::json!({
        "schema": "slopsearx-saved-corpus-package-verification/1",
        "package_sha256": expected,
        "files": rows,
        "acquisition_plan": verified_plan,
        "historical_runner_source": verified_runner_source,
        "current_search_calls": 0,
        "current_capture_calls": 0,
    });
    let mut stdout = std::io::stdout().lock();
    serde_json::to_writer(&mut stdout, &receipt).map_err(|error| error.to_string())?;
    stdout.write_all(b"\n").map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    mod test_temp_root {
        include!("../../../tests/support/test_temp_root.rs");
    }
    use std::{
        fs::{self, DirBuilder, OpenOptions},
        os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt, symlink},
        path::PathBuf,
        sync::atomic::{AtomicUsize, Ordering},
        time::{SystemTime, UNIX_EPOCH},
    };

    const PACKAGE: &str = "8a04a2947da3301e38281cb4e34a692e8c33a5577bba80d3495f4c9bb8ec6268";

    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn create_directory(path: &Path) {
        DirBuilder::new().mode(0o700).create(path).unwrap();
    }

    fn file(path: &Path, contents: &[u8]) -> File {
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .unwrap();
        output.write_all(contents).unwrap();
        output
    }

    fn fixture() -> (Scratch, PathBuf, PathBuf) {
        static NEXT_FIXTURE: AtomicUsize = AtomicUsize::new(0);
        let temp =
            test_temp_root::configured_scratch_root(std::env::var_os("SLOPSEARX_TEST_TEMP_ROOT"))
                .expect("configure SLOPSEARX_TEST_TEMP_ROOT for saved-package tests");
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let sequence = NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed);
        let root = Scratch(temp.join(format!(
            "ssx-saved-package-{}-{nonce}-{sequence}",
            std::process::id()
        )));
        let collection = root.0.join("collection");
        let capture = root.0.join("capture");
        for dir in [&root.0, &collection, &capture, &collection.join("a")] {
            create_directory(dir);
        }
        file(&collection.join("a/first"), b"evidence");
        file(&collection.join("é\t.json"), b"");
        file(&collection.join("a.json"), b"pool\n");
        file(&capture.join("inventory.json"), b"{}\n");
        (root, collection, capture)
    }

    fn assert_origin_limit_refusal(
        collection: &Path,
        capture: &Path,
        limits: OriginTraversalLimits,
        expected: &str,
    ) {
        let error = verify_registered_origin(collection, capture, limits, PACKAGE)
            .err()
            .expect("origin traversal limit refuses the package");
        assert!(error.contains(expected), "{error}");
    }

    #[cfg(test)]
    fn synthetic_test_registration() -> OriginRegistrationPin {
        OriginRegistrationPin {
            protocol_sha256: "3333333333333333333333333333333333333333333333333333333333333333"
                .into(),
            stage_uuid: "00000000-0000-4000-8000-000000000001".into(),
            source_revision: "1111111111111111111111111111111111111111".into(),
            package_sha256: PACKAGE.into(),
            capture_producer_source_sha256:
                "2222222222222222222222222222222222222222222222222222222222222222".into(),
        }
    }

    #[test]
    fn registered_saved_origin_pin_matches_the_checked_in_public_protocol() {
        let pin = registered_origin_pin().unwrap();
        assert_eq!(pin.protocol_sha256, REGISTERED_ORIGIN_PROTOCOL_SHA256);
        assert_eq!(pin.stage_uuid, "8a0d2ff4-aa6f-4780-b720-0d1b7c273e8b");
        assert_eq!(
            pin.source_revision,
            "d1d4cd35cb1e5653404d605345377e4447938704"
        );
        assert_eq!(
            pin.package_sha256,
            "c86991cf20eda03037fcfdc9e2989ded6a3e7a6cc91994d653e406a4aec7f558"
        );
        assert_eq!(
            pin.capture_producer_source_sha256,
            "a3aa05578c593965d7fb5bd7791d882a111b0385c7cf7312151be74e0cef7b69"
        );
        assert!(valid_uuid(&pin.stage_uuid));
        assert!(valid_revision(&pin.source_revision));
        assert!(is_digest(&pin.package_sha256));
        assert!(is_digest(&pin.capture_producer_source_sha256));
    }

    #[test]
    fn registered_saved_origin_protocol_matches_its_public_registration_snapshots() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let origin_protocol = fs::read(
            root.join("docs/experiments/evidence/coverage-first-study/saved-development-method-materials/protocol.json"),
        )
        .unwrap();
        assert_eq!(digest(&origin_protocol), REGISTERED_ORIGIN_PROTOCOL_SHA256);
        let origin_protocol_value: serde_json::Value =
            serde_json::from_slice(&origin_protocol).unwrap();
        assert_eq!(
            origin_protocol_value["saved_development_origin"]["stage_uuid"],
            "8a0d2ff4-aa6f-4780-b720-0d1b7c273e8b"
        );
        assert_eq!(
            origin_protocol_value["saved_development_origin"]["source_revision"],
            "d1d4cd35cb1e5653404d605345377e4447938704"
        );
        assert_eq!(
            origin_protocol_value["saved_development_origin"]["package_sha256"],
            "c86991cf20eda03037fcfdc9e2989ded6a3e7a6cc91994d653e406a4aec7f558"
        );
        assert_eq!(
            origin_protocol_value["saved_development_origin"]["capture_producer_source_sha256"],
            "a3aa05578c593965d7fb5bd7791d882a111b0385c7cf7312151be74e0cef7b69"
        );
        for snapshot in [
            "schema-fixed-registration-2026-10-15",
            "atomic-handoff-registration-2026-10-15",
            "float-compatible-saved-development-registration",
        ] {
            let directory = root
                .join("docs/experiments/evidence/coverage-first-study")
                .join(snapshot);
            let protocol_bytes = fs::read(directory.join("protocol.json")).unwrap();
            let protocol: serde_json::Value = serde_json::from_slice(&protocol_bytes).unwrap();
            let status: serde_json::Value = serde_json::from_slice(
                &fs::read(directory.join("static-registration-status.json")).unwrap(),
            )
            .unwrap();
            let registration_bytes =
                fs::read(directory.join("development/initial-registration.json")).unwrap();
            let registration: serde_json::Value =
                serde_json::from_slice(&registration_bytes).unwrap();
            let target_protocol_sha256 = digest(&protocol_bytes);
            assert_eq!(
                status["protocol"]["sha256"], target_protocol_sha256,
                "{snapshot}"
            );
            assert_eq!(
                registration["pins"]["protocol"], target_protocol_sha256,
                "{snapshot}"
            );
            assert_eq!(
                protocol["saved_development_origin"],
                origin_protocol_value["saved_development_origin"],
                "{snapshot}"
            );
            assert_eq!(
                protocol["pool_input_mode_by_stage"]["development"], "saved-corpus/1",
                "{snapshot}"
            );
            assert_eq!(
                protocol["pool_input_mode_by_stage"]["confirmation"], "frozen-pool/1",
                "{snapshot}"
            );
            assert_eq!(
                status["stages"]["development"]["initial_registration_sha256"],
                digest(&registration_bytes),
                "{snapshot}"
            );
            assert_eq!(
                status["stages"]["development"]["stage_uuid"], registration["stage_uuid"],
                "{snapshot}"
            );
            assert_eq!(registration["stage_kind"], "development", "{snapshot}");
        }
    }

    #[test]
    fn synthetic_registration_exercises_historical_package_inspection_without_authority() {
        let (_root, collection, capture) = fixture();
        let report =
            inspect_origin_package(&collection, &capture, &synthetic_test_registration()).unwrap();
        assert_eq!(report["status"], "historical-origin-package-verified");
        assert_eq!(report["scope"], "historical-origin-package-integrity-only");
        assert_eq!(
            report["inventory_observation"],
            "entry identity and checked metadata matched on the bounded rewalk"
        );
        assert_eq!(
            report["inspection_limitations"],
            "no locks or atomic snapshot; entries can change after their last observation"
        );
        assert_eq!(
            report["origin_stage_uuid"],
            "00000000-0000-4000-8000-000000000001"
        );
        assert_eq!(report["origin_package_sha256"], PACKAGE);
        assert_eq!(report["historical_grades_reused"], false);
        assert_eq!(report["original_quality_credit"], false);
        assert_eq!(report["target_stage_eligible"], false);
        assert_eq!(report["authority"], "none");
        assert_eq!(report["import_performed"], false);
        assert!(report["traversal_limits"].get("files").is_none());
        assert_eq!(report["quality_credit"], false);
        assert_eq!(report["traversal_limits"]["entries"], MAX_ORIGIN_ENTRIES);
        assert_eq!(
            report["traversal_limits"]["total_bytes"],
            MAX_ARTIFACT_INVENTORY_TOTAL_BYTES
        );
        assert_eq!(report["current_search_calls"], 0);
        assert_eq!(report["current_capture_calls"], 0);
    }

    #[test]
    fn registered_origin_inspection_counts_entries_across_both_roots() {
        let (_root, collection, capture) = fixture();
        create_directory(&collection.join("empty-directory"));
        create_directory(&capture.join("empty-directory"));
        // Collection has five entries and capture has two; each is below six
        // alone, while the shared budget includes empty directories in total.
        let limits = OriginTraversalLimits {
            entries: 6,
            directories: 10,
            depth: 10,
            total_bytes: 100,
        };
        let mut collection_budget = OriginTraversalBudget::default();
        tree_rows(
            &collection,
            "collection",
            Some(limits),
            &mut collection_budget,
            true,
            None,
        )
        .unwrap();
        let mut capture_budget = OriginTraversalBudget::default();
        tree_rows(
            &capture,
            "capture",
            Some(limits),
            &mut capture_budget,
            true,
            None,
        )
        .unwrap();
        assert_eq!(collection_budget.entries, 5);
        assert_eq!(capture_budget.entries, 2);
        assert_origin_limit_refusal(&collection, &capture, limits, "entry limit");

        let (_root, collection, capture) = fixture();
        let limits = OriginTraversalLimits {
            entries: 10,
            directories: 2,
            depth: 10,
            total_bytes: 100,
        };
        assert_origin_limit_refusal(&collection, &capture, limits, "directory count limit");

        let (_root, collection, capture) = fixture();
        let limits = OriginTraversalLimits {
            entries: 10,
            directories: 10,
            depth: 0,
            total_bytes: 100,
        };
        assert_origin_limit_refusal(&collection, &capture, limits, "depth limit");

        let (_root, collection, capture) = fixture();
        let limits = OriginTraversalLimits {
            entries: 10,
            directories: 10,
            depth: 10,
            total_bytes: 15,
        };
        assert_origin_limit_refusal(&collection, &capture, limits, "aggregate byte limit");

        let (_root, collection, capture) = fixture();
        create_directory(&capture.join("empty-directory"));
        let limits = OriginTraversalLimits {
            entries: 10,
            directories: 3,
            depth: 10,
            total_bytes: 100,
        };
        assert_origin_limit_refusal(&collection, &capture, limits, "directory count limit");
    }

    #[test]
    fn registered_origin_rejects_same_size_file_replacement_after_hashing() {
        let (_root, collection, capture) = fixture();
        let original = collection.join("a/first");
        let replacement = collection.join("a/replacement");
        let result = verify_with_limits_and_after_read(
            &collection,
            &capture,
            Some(REGISTERED_ORIGIN_LIMITS),
            PACKAGE,
            || {
                drop(file(&replacement, b"evidencX"));
                fs::rename(&replacement, &original).unwrap();
            },
        );
        assert_eq!(
            result.err().as_deref(),
            Some("saved corpus package changed after reading")
        );
    }

    #[test]
    fn registered_origin_rejects_replaced_parent_and_changed_entry_inventory() {
        let (root, collection, capture) = fixture();
        let original_parent = collection.join("a");
        let displaced_parent = root.0.join("displaced-a");
        let replacement_parent = collection.join("a");
        let result = verify_with_limits_and_after_read(
            &collection,
            &capture,
            Some(REGISTERED_ORIGIN_LIMITS),
            PACKAGE,
            || {
                fs::rename(&original_parent, &displaced_parent).unwrap();
                create_directory(&replacement_parent);
                drop(file(&replacement_parent.join("first"), b"evidence"));
            },
        );
        assert_eq!(
            result.err().as_deref(),
            Some("saved corpus package changed after reading")
        );
    }

    #[test]
    fn saved_package_matches_legacy_digest_and_rejects_altered_bytes() {
        let (_root, collection, capture) = fixture();
        let rows = verify(&collection, &capture, PACKAGE).unwrap();
        let names: Vec<_> = rows
            .iter()
            .map(|row| (row.tree, row.name.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                ("collection", "a.json"),
                ("collection", "a/first"),
                ("collection", "é\t.json"),
                ("capture", "inventory.json"),
            ]
        );
        let path = collection.join("a/first");
        fs::write(&path, b"modified").unwrap();
        assert_eq!(
            verify(&collection, &capture, PACKAGE).err().as_deref(),
            Some("saved corpus package digest mismatch"),
        );
        assert_eq!(fs::read(path).unwrap(), b"modified");
    }

    #[test]
    fn saved_package_rejects_links_nonprivate_files_and_oversized_entries() {
        let (root, collection, capture) = fixture();
        let outside = root.0.join("outside");
        file(&outside, b"outside");
        let link = collection.join("link");
        symlink(&outside, &link).unwrap();
        assert_eq!(
            verify(&collection, &capture, PACKAGE).err().as_deref(),
            Some("saved corpus contains a symlink or non-regular file"),
        );
        fs::remove_file(&link).unwrap();
        let linked_root = root.0.join("linked-root");
        symlink(&collection, &linked_root).unwrap();
        assert!(verify(&linked_root, &capture, PACKAGE).is_err());

        let path = capture.join("inventory.json");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(verify(&collection, &capture, PACKAGE).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let oversize = collection.join("oversize");
        file(&oversize, b"").set_len(MAX_FILE_BYTES + 1).unwrap();
        assert!(verify(&collection, &capture, PACKAGE).is_err());
        fs::remove_file(&oversize).unwrap();
        assert!(verify(&collection, &capture, PACKAGE).is_ok());
    }

    #[test]
    fn saved_plan_requires_the_registered_bytes_and_explicit_sidecar_location() {
        let (root, collection, capture) = fixture();
        let rows = verify(&collection, &capture, PACKAGE).unwrap();
        let contents = b"{\"registered\":true}\n";
        let sha256 = digest(contents);
        let sidecar = root.0.join("plan.json");
        file(&sidecar, contents);
        let pin = |location| PlanPin {
            sha256: &sha256,
            sidecar: location,
        };

        let accepted = verify_plan(&collection, &capture, &rows, pin(Some(&sidecar))).unwrap();
        assert_eq!(accepted["source"], "sidecar");
        assert_eq!(accepted["sha256"], sha256);
        assert!(verify_plan(&collection, &capture, &rows, pin(None)).is_err());
        assert!(
            verify_plan(
                &collection,
                &capture,
                &rows,
                pin(Some(Path::new("plan.json")))
            )
            .is_err()
        );

        let inside = capture.join("inventory.json");
        assert!(verify_plan(&collection, &capture, &rows, pin(Some(&inside))).is_err());
        let link = root.0.join("link.json");
        symlink(&sidecar, &link).unwrap();
        assert!(verify_plan(&collection, &capture, &rows, pin(Some(&link))).is_err());

        let embedded = collection.join(PLAN_NAME);
        create_directory(&embedded);
        let rows_with_directory = verify(&collection, &capture, PACKAGE).unwrap();
        assert!(
            verify_plan(
                &collection,
                &capture,
                &rows_with_directory,
                pin(Some(&sidecar))
            )
            .is_err()
        );
        fs::remove_dir(&embedded).unwrap();
        file(&embedded, contents);
        assert!(verify_plan(&collection, &capture, &rows, pin(Some(&sidecar))).is_err());
        let rows = tree_rows(
            &collection,
            "collection",
            None,
            &mut OriginTraversalBudget::default(),
            true,
            None,
        )
        .unwrap();
        let accepted = verify_plan(&collection, &capture, &rows, pin(None)).unwrap();
        assert_eq!(accepted["source"], "embedded");
        assert!(verify_plan(&collection, &capture, &rows, pin(Some(&sidecar))).is_ok());

        fs::write(&sidecar, b"changed").unwrap();
        assert_eq!(
            verify_plan(&collection, &capture, &rows, pin(Some(&sidecar)))
                .err()
                .as_deref(),
            Some("saved corpus plan sidecar conflicts with the verified embedded plan"),
        );
        fs::write(&embedded, b"changed").unwrap();
        assert!(verify_plan(&collection, &capture, &rows, pin(None)).is_err());
        fs::write(&sidecar, contents).unwrap();
        assert!(verify_plan(&collection, &capture, &rows, pin(Some(&sidecar))).is_err());
    }

    #[test]
    fn saved_runner_source_must_be_explicitly_pinned_and_outside_the_package() {
        let (root, collection, capture) = fixture();
        let source = b"raise RuntimeError('historical source is receipt material')";
        let sha256 = digest(source);
        let path = root.0.join("historical-runner.py");
        file(&path, source);
        let pin = |sidecar| RunnerSourcePin {
            sha256: &sha256,
            sidecar,
        };
        let witness = verify_runner_source(&collection, &capture, pin(&path)).unwrap();
        assert_eq!(
            witness,
            serde_json::json!({
                "sha256": sha256, "bytes": source.len(), "executed": false,
            })
        );

        let embedded = collection.join("embedded.py");
        file(&embedded, source);
        assert!(verify_runner_source(&collection, &capture, pin(&embedded)).is_err());
        let link = root.0.join("linked-source.py");
        symlink(&path, &link).unwrap();
        assert!(verify_runner_source(&collection, &capture, pin(&link)).is_err());

        fs::write(&path, b"changed source").unwrap();
        assert_eq!(
            verify_runner_source(&collection, &capture, pin(&path))
                .err()
                .as_deref(),
            Some("saved corpus historical runner source digest mismatch"),
        );
    }
}
