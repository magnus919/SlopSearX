//! Read-only verification of a registered source checkout and private roots.
//!
//! The checkout path is supplied explicitly by the operator. This module does
//! not infer a checkout from the executable, run checkout sources, create
//! private roots, or read secret files.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

#[cfg(unix)]
use std::{
    fs::OpenOptions,
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
};
#[cfg(unix)]
use std::{
    io::Read,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[cfg(unix)]
const MAX_SOURCE_BYTES: usize = 64_000_000;
#[cfg(unix)]
const MAX_GIT_STDOUT: usize = MAX_SOURCE_BYTES + 1;
#[cfg(unix)]
const MAX_GIT_STDERR: usize = 1_000_000;
#[cfg(unix)]
const MAX_GIT_CONFIG_BYTES: usize = 1_000_000;
#[cfg(unix)]
const GIT_TIMEOUT: Duration = Duration::from_secs(5);

#[cfg(unix)]
const SOURCES: &[(&str, &str)] = &[
    ("coverage_source", "scripts/intent_ranking_coverage.py"),
    ("production_rerank_source", "slopsearx/rerank.py"),
    ("dependency_lock", "uv.lock"),
];

// Exact source inventory used by coverage_operator_runner's qualified-source-closure/2.
pub(super) const QUALIFIED_SOURCE_PINS: &[(&str, &str)] = &[
    ("coverage_study_core", "scripts/coverage_study_core.py"),
    (
        "coverage_gate_calculation",
        "scripts/coverage_gate_calculation.py",
    ),
    (
        "coverage_stage_orchestration",
        "scripts/coverage_stage_orchestration.py",
    ),
    (
        "coverage_stage_finalization",
        "scripts/coverage_stage_finalization.py",
    ),
    (
        "coverage_operator_runner",
        "scripts/coverage_operator_runner.py",
    ),
    (
        "coverage_operator_handoff",
        "scripts/coverage_operator_handoff.py",
    ),
    ("coverage_atomic_io", "scripts/coverage_atomic_io.py"),
    (
        "coverage_stage_runtime",
        "scripts/coverage_stage_runtime.py",
    ),
    (
        "coverage_local_authority",
        "scripts/coverage_local_authority.py",
    ),
    (
        "coverage_frozen_pool_inputs",
        "scripts/coverage_frozen_pool_inputs.py",
    ),
    (
        "coverage_frozen_pool_collect",
        "scripts/coverage_frozen_pool_collect.py",
    ),
    (
        "coverage_resource_evidence",
        "scripts/coverage_resource_evidence.py",
    ),
    (
        "coverage_pipeline_inputs",
        "scripts/coverage_pipeline_inputs.py",
    ),
    (
        "coverage_selector_input_map",
        "scripts/coverage_selector_input_map.py",
    ),
    (
        "coverage_band_companion",
        "scripts/coverage_band_companion.py",
    ),
    (
        "coverage_late_registration",
        "scripts/coverage_late_registration.py",
    ),
];

#[cfg(unix)]
const FROZEN_RERANK_SOURCE: &str =
    "docs/experiments/evidence/coverage-first-study/w0-rerank-v1.py.txt";

const PRIVATE_ROOTS: &[&str] = &[
    "answer_archive",
    "answer_results",
    "capture_receipts",
    "grader_handoff",
    "lease_root",
    "operator_handoff",
    "selector_archive",
    "selector_results",
    "stage_inventory",
];

#[cfg(unix)]
fn private_metadata_is_safe(
    is_directory: bool,
    is_symlink: bool,
    mode: u32,
    owner: u32,
    current_owner: u32,
) -> bool {
    is_directory && !is_symlink && mode & 0o7777 == 0o700 && owner == current_owner
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckoutReport {
    pub source_revision: String,
    pub source_sha256: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrivateRootState {
    Missing,
    Verified,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrivateRootsReport {
    pub roots: BTreeMap<String, PrivateRootState>,
}

#[cfg(unix)]
fn valid_revision(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[cfg(unix)]
fn sha256(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};

    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(unix)]
fn git_command(checkout: &Path, args: &[&str]) -> Command {
    let mut command = Command::new("git");
    command
        .env_clear()
        // Keep command lookup deterministic while discarding GIT_* overrides
        // and user/system Git config inherited by the caller.
        .env("PATH", "/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_PROTOCOL_FROM_USER", "0")
        .arg("--no-pager")
        .arg("--no-replace-objects")
        .arg("-c")
        .arg("core.fsmonitor=false")
        .arg("-c")
        .arg(format!(
            "core.hooksPath={}",
            if cfg!(windows) { "NUL" } else { "/dev/null" }
        ))
        .arg("-C")
        .arg(checkout)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

#[cfg(unix)]
fn read_limited<R: Read + Send + 'static>(
    reader: R,
    limit: usize,
) -> thread::JoinHandle<io::Result<Vec<u8>>> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        reader.take(limit as u64 + 1).read_to_end(&mut bytes)?;
        Ok(bytes)
    })
}

#[cfg(unix)]
fn read_capped_drain<R: Read + Send + 'static>(
    mut reader: R,
    limit: usize,
) -> thread::JoinHandle<io::Result<Vec<u8>>> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let mut chunk = [0_u8; 8192];
        loop {
            let count = reader.read(&mut chunk)?;
            if count == 0 {
                break;
            }
            if bytes.len() <= limit {
                let remaining = limit.saturating_add(1).saturating_sub(bytes.len());
                bytes.extend_from_slice(&chunk[..count.min(remaining)]);
            }
        }
        Ok(bytes)
    })
}

#[cfg(unix)]
fn run_git_status(
    checkout: &Path,
    args: &[&str],
    stdout_limit: usize,
) -> Result<(i32, Vec<u8>), &'static str> {
    let mut child = git_command(checkout, args)
        .spawn()
        .map_err(|_| "operator-checkout-git-unavailable")?;
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("operator-checkout-git-unavailable");
    };
    let Some(stderr) = child.stderr.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("operator-checkout-git-unavailable");
    };
    let stdout_thread = read_limited(stdout, stdout_limit);
    let stderr_thread = read_limited(stderr, MAX_GIT_STDERR);
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() >= GIT_TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_thread.join();
                let _ = stderr_thread.join();
                return Err("operator-checkout-git-timeout");
            }
            Ok(None) => thread::sleep(Duration::from_millis(10)),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_thread.join();
                let _ = stderr_thread.join();
                return Err("operator-checkout-git-unavailable");
            }
        }
    };
    let stdout = stdout_thread
        .join()
        .map_err(|_| "operator-checkout-git-unavailable")?
        .map_err(|_| "operator-checkout-git-unavailable")?;
    let stderr = stderr_thread
        .join()
        .map_err(|_| "operator-checkout-git-unavailable")?
        .map_err(|_| "operator-checkout-git-unavailable")?;
    if stdout.len() > stdout_limit || stderr.len() > MAX_GIT_STDERR {
        return Err("operator-checkout-git-output-over-cap");
    }
    Ok((
        status.code().ok_or("operator-checkout-git-unavailable")?,
        stdout,
    ))
}

#[cfg(unix)]
fn run_git(checkout: &Path, args: &[&str], stdout_limit: usize) -> Result<Vec<u8>, &'static str> {
    let (code, stdout) = run_git_status(checkout, args, stdout_limit)?;
    if code != 0 {
        return Err("operator-checkout-git-unavailable");
    }
    Ok(stdout)
}

#[cfg(unix)]
fn git_text(checkout: &Path, args: &[&str], limit: usize) -> Result<String, &'static str> {
    String::from_utf8(run_git(checkout, args, limit)?)
        .map_err(|_| "operator-checkout-git-output-invalid")
}

#[cfg(unix)]
fn read_metadata_file(path: &Path, limit: usize) -> Result<Option<Vec<u8>>, &'static str> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("operator-checkout-git-config-unavailable"),
    };
    if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() > limit as u64 {
        return Err("operator-checkout-git-config-unavailable");
    }
    let mut options = OpenOptions::new();
    options.read(true).custom_flags(nix::libc::O_NOFOLLOW);
    let file = options
        .open(path)
        .map_err(|_| "operator-checkout-git-config-unavailable")?;
    let opened = file
        .metadata()
        .map_err(|_| "operator-checkout-git-config-unavailable")?;
    if !opened.is_file()
        || opened.len() > limit as u64
        || (opened.dev(), opened.ino()) != (metadata.dev(), metadata.ino())
    {
        return Err("operator-checkout-git-config-unavailable");
    }
    let mut bytes = Vec::with_capacity(opened.len() as usize);
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "operator-checkout-git-config-unavailable")?;
    if bytes.len() > limit || bytes.len() as u64 != opened.len() {
        return Err("operator-checkout-git-config-unavailable");
    }
    Ok(Some(bytes))
}

#[cfg(unix)]
fn parse_config_keys(bytes: &[u8]) -> Result<Vec<String>, &'static str> {
    let mut child = Command::new("git")
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .current_dir("/")
        .arg("config")
        .arg("--file")
        .arg("-")
        .arg("--no-includes")
        .arg("--name-only")
        .arg("--null")
        .arg("--list")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "operator-checkout-git-config-unavailable")?;
    let Some(mut stdin) = child.stdin.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("operator-checkout-git-config-unavailable");
    };
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("operator-checkout-git-config-unavailable");
    };
    let input = bytes.to_vec();
    let writer = thread::spawn(move || stdin.write_all(&input));
    let reader = read_capped_drain(stdout, MAX_GIT_CONFIG_BYTES);
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() >= GIT_TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = writer.join();
                let _ = reader.join();
                return Err("operator-checkout-git-config-unavailable");
            }
            Ok(None) => thread::sleep(Duration::from_millis(10)),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = writer.join();
                let _ = reader.join();
                return Err("operator-checkout-git-config-unavailable");
            }
        }
    };
    if writer
        .join()
        .map_err(|_| "operator-checkout-git-config-unavailable")?
        .is_err()
    {
        return Err("operator-checkout-git-config-unavailable");
    }
    let stdout = reader
        .join()
        .map_err(|_| "operator-checkout-git-config-unavailable")?
        .map_err(|_| "operator-checkout-git-config-unavailable")?;
    if !status.success() || stdout.len() > MAX_GIT_CONFIG_BYTES {
        return Err("operator-checkout-git-config-unavailable");
    }
    stdout
        .split(|byte| *byte == 0)
        .filter(|key| !key.is_empty())
        .map(|key| {
            String::from_utf8(key.to_vec()).map_err(|_| "operator-checkout-git-config-unavailable")
        })
        .collect()
}

#[cfg(unix)]
fn config_file_has_include(path: &Path, required: bool) -> Result<bool, &'static str> {
    let Some(bytes) = read_metadata_file(path, MAX_GIT_CONFIG_BYTES)? else {
        return if required {
            Err("operator-checkout-git-config-unavailable")
        } else {
            Ok(false)
        };
    };
    let keys = parse_config_keys(&bytes)?;
    Ok(keys.iter().any(|key| {
        let key = key.to_ascii_lowercase();
        key.starts_with("include.") || key.starts_with("includeif.")
    }))
}

/// Inspect only the checkout's bounded Git metadata config files. Parsing is
/// fed from stdin to `git config --no-includes`, so even a missing or malformed
/// include target is never opened before repo-aware Git commands are allowed.
#[cfg(unix)]
fn reject_config_includes(checkout: &Path) -> Result<(), &'static str> {
    let dot_git = checkout.join(".git");
    let dot_git_info =
        fs::symlink_metadata(&dot_git).map_err(|_| "operator-checkout-git-config-unavailable")?;
    let git_dir = if dot_git_info.is_dir() && !dot_git_info.file_type().is_symlink() {
        dot_git
    } else if dot_git_info.is_file() && !dot_git_info.file_type().is_symlink() {
        let pointer = read_metadata_file(&dot_git, 8192)?
            .ok_or("operator-checkout-git-config-unavailable")?;
        let pointer = std::str::from_utf8(&pointer)
            .map_err(|_| "operator-checkout-git-config-unavailable")?;
        let value = pointer
            .strip_prefix("gitdir: ")
            .ok_or("operator-checkout-git-config-unavailable")?
            .trim_end_matches(['\r', '\n']);
        if value.is_empty() || value.contains(['\r', '\n']) {
            return Err("operator-checkout-git-config-unavailable");
        }
        let path = PathBuf::from(value);
        let path = if path.is_absolute() {
            path
        } else {
            checkout.join(path)
        };
        let path = path
            .canonicalize()
            .map_err(|_| "operator-checkout-git-config-unavailable")?;
        let metadata =
            fs::symlink_metadata(&path).map_err(|_| "operator-checkout-git-config-unavailable")?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err("operator-checkout-git-config-unavailable");
        }
        path
    } else {
        return Err("operator-checkout-git-config-unavailable");
    };
    let common_dir_file = git_dir.join("commondir");
    let common_dir = match read_metadata_file(&common_dir_file, 8192)? {
        Some(bytes) => {
            let value = std::str::from_utf8(&bytes)
                .map_err(|_| "operator-checkout-git-config-unavailable")?
                .trim_end_matches(['\r', '\n']);
            if value.is_empty() || value.contains(['\r', '\n']) {
                return Err("operator-checkout-git-config-unavailable");
            }
            let path = PathBuf::from(value);
            let path = if path.is_absolute() {
                path
            } else {
                git_dir.join(path)
            };
            let path = path
                .canonicalize()
                .map_err(|_| "operator-checkout-git-config-unavailable")?;
            let metadata = fs::symlink_metadata(&path)
                .map_err(|_| "operator-checkout-git-config-unavailable")?;
            if !metadata.is_dir() || metadata.file_type().is_symlink() {
                return Err("operator-checkout-git-config-unavailable");
            }
            path
        }
        None => git_dir.clone(),
    };
    if config_file_has_include(&common_dir.join("config"), true)?
        || config_file_has_include(&git_dir.join("config.worktree"), false)?
    {
        return Err("operator-checkout-git-config-include-unsupported");
    }
    Ok(())
}

#[cfg(unix)]
fn reject_external_filters(checkout: &Path) -> Result<(), &'static str> {
    let worktree_config = run_git_status(
        checkout,
        &[
            "config",
            "--local",
            "--no-includes",
            "--bool",
            "extensions.worktreeConfig",
        ],
        4096,
    )?;
    if !matches!(worktree_config.0, 0 | 1) {
        return Err("operator-checkout-git-config-unavailable");
    }
    for key in [
        r"^filter\..*\.clean$",
        r"^filter\..*\.smudge$",
        r"^filter\..*\.process$",
    ] {
        for mode in ["--local", "--worktree"] {
            if mode == "--worktree" && !(worktree_config.0 == 0 && worktree_config.1 == b"true\n") {
                continue;
            }
            let result = run_git_status(
                checkout,
                &["config", mode, "--no-includes", "--get-regexp", key],
                MAX_GIT_STDERR,
            )?;
            match result.0 {
                0 if !result.1.is_empty() => {
                    return Err("operator-checkout-external-filter-configured");
                }
                1 => {}
                _ => return Err("operator-checkout-git-config-unavailable"),
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
fn reject_lazy_clone_config(checkout: &Path) -> Result<(), &'static str> {
    let worktree_config = run_git_status(
        checkout,
        &[
            "config",
            "--local",
            "--no-includes",
            "--bool",
            "extensions.worktreeConfig",
        ],
        4096,
    )?;
    if !matches!(worktree_config.0, 0 | 1) {
        return Err("operator-checkout-git-config-unavailable");
    }
    let patterns = [
        r"^extensions\.partialclone$",
        r"^remote\..*\.promisor$",
        r"^remote\..*\.partialclonefilter$",
    ];
    for pattern in patterns {
        for mode in ["--local", "--worktree"] {
            if mode == "--worktree" && !(worktree_config.0 == 0 && worktree_config.1 == b"true\n") {
                continue;
            }
            let result = run_git_status(
                checkout,
                &["config", mode, "--no-includes", "--get-regexp", pattern],
                MAX_GIT_STDERR,
            )?;
            match result.0 {
                0 if !result.1.is_empty() => {
                    return Err("operator-checkout-partial-clone-unsupported");
                }
                1 => {}
                _ => return Err("operator-checkout-git-config-unavailable"),
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
fn reject_gitlinks(checkout: &Path) -> Result<(), &'static str> {
    let entries = run_git(checkout, &["ls-files", "--stage", "-z"], MAX_GIT_STDOUT)?;
    for entry in entries
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty())
    {
        if entry.starts_with(b"160000 ") {
            return Err("operator-checkout-submodule-unsupported");
        }
    }
    Ok(())
}

#[cfg(unix)]
fn reject_unsafe_index_flags(checkout: &Path) -> Result<(), &'static str> {
    let entries = run_git(
        checkout,
        &["ls-files", "-v", "-z", "--sparse"],
        MAX_GIT_STDOUT,
    )?;
    for entry in entries
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty())
    {
        if entry.len() < 3 || entry[1] != b' ' || entry[0] != b'H' {
            return Err("operator-checkout-index-flags-unsupported");
        }
    }
    Ok(())
}

#[cfg(unix)]
fn read_working_source(path: &Path, limit: usize) -> Result<(Vec<u8>, u64), &'static str> {
    let before =
        fs::symlink_metadata(path).map_err(|_| "operator-checkout-source-path-unavailable")?;
    if !before.is_file() || before.file_type().is_symlink() || before.len() > limit as u64 {
        return Err("operator-checkout-source-file-invalid");
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(nix::libc::O_NOFOLLOW);
    #[cfg(not(unix))]
    {
        let _ = options;
        return Err("operator-checkout-source-validation-unavailable");
    }
    #[cfg(unix)]
    let file = options
        .open(path)
        .map_err(|_| "operator-checkout-source-path-unavailable")?;
    #[cfg(unix)]
    {
        let opened = file
            .metadata()
            .map_err(|_| "operator-checkout-source-path-unavailable")?;
        if !opened.is_file()
            || opened.len() > limit as u64
            || (opened.dev(), opened.ino()) != (before.dev(), before.ino())
        {
            return Err("operator-checkout-source-path-changed");
        }
        let mut bytes = Vec::with_capacity(opened.len() as usize);
        file.take(limit as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "operator-checkout-source-path-unavailable")?;
        if bytes.len() > limit {
            return Err("operator-checkout-source-file-over-cap");
        }
        let after =
            fs::symlink_metadata(path).map_err(|_| "operator-checkout-source-path-changed")?;
        if after.file_type().is_symlink()
            || (after.dev(), after.ino()) != (opened.dev(), opened.ino())
            || after.len() != opened.len()
            || bytes.len() as u64 != opened.len()
        {
            return Err("operator-checkout-source-path-changed");
        }
        Ok((bytes, opened.len()))
    }
}

#[cfg(unix)]
fn source_paths(
    checkout: &Path,
    configured_paths: &BTreeMap<String, PathBuf>,
    frozen_pool_mode: bool,
    source_pins: Option<&BTreeMap<String, String>>,
) -> Result<BTreeMap<&'static str, PathBuf>, &'static str> {
    let mut sources = SOURCES
        .iter()
        .map(|(key, relative)| (*key, checkout.join(relative)))
        .collect::<BTreeMap<_, _>>();
    let configured_rerank = configured_paths
        .get("production_rerank_source")
        .ok_or("operator-checkout-source-inventory-invalid")?
        .canonicalize()
        .map_err(|_| "operator-checkout-source-path-unavailable")?;
    let default_rerank = checkout
        .join("slopsearx/rerank.py")
        .canonicalize()
        .map_err(|_| "operator-checkout-source-path-unavailable")?;
    if configured_rerank != default_rerank && frozen_pool_mode {
        let frozen_rerank = checkout
            .join(FROZEN_RERANK_SOURCE)
            .canonicalize()
            .map_err(|_| "operator-checkout-source-path-unavailable")?;
        if configured_rerank == frozen_rerank {
            sources.insert("production_rerank_source", frozen_rerank);
        }
    }
    if sources["production_rerank_source"]
        .canonicalize()
        .map_err(|_| "operator-checkout-source-path-unavailable")?
        != configured_rerank
    {
        return Err("operator-checkout-source-path-mismatch");
    }
    if let Some(pins) = source_pins {
        let expected = QUALIFIED_SOURCE_PINS
            .iter()
            .map(|(name, _)| *name)
            .collect::<BTreeSet<_>>();
        if pins.keys().map(String::as_str).collect::<BTreeSet<_>>() != expected {
            return Err("operator-checkout-qualified-source-inventory-invalid");
        }
        for (name, relative) in QUALIFIED_SOURCE_PINS {
            sources.insert(name, checkout.join(relative));
        }
    }
    Ok(sources)
}

/// Verify the named checkout and bind registered source bytes to both its
/// working tree and committed Git objects. All Git commands are fixed built-ins;
/// configured hooks, fsmonitor, filters, submodule helpers, and external diffs
/// are not run.
#[cfg(not(unix))]
#[cfg(test)]
#[allow(dead_code)]
pub fn verify_checkout_sources(
    _checkout: &Path,
    _expected_revision: &str,
    _configured_paths: &BTreeMap<String, PathBuf>,
    _material_bytes: &BTreeMap<String, Vec<u8>>,
    _frozen_pool_mode: bool,
) -> Result<CheckoutReport, &'static str> {
    Err("operator-checkout-verification-unavailable")
}

#[cfg(not(unix))]
pub fn verify_checkout_sources_with_pins(
    _checkout: &Path,
    _expected_revision: &str,
    _configured_paths: &BTreeMap<String, PathBuf>,
    _material_bytes: &BTreeMap<String, Vec<u8>>,
    _frozen_pool_mode: bool,
    _source_pins: Option<&BTreeMap<String, String>>,
) -> Result<CheckoutReport, &'static str> {
    Err("operator-checkout-verification-unavailable")
}

#[cfg(unix)]
#[cfg(test)]
#[allow(dead_code)]
pub fn verify_checkout_sources(
    checkout: &Path,
    expected_revision: &str,
    configured_paths: &BTreeMap<String, PathBuf>,
    material_bytes: &BTreeMap<String, Vec<u8>>,
    frozen_pool_mode: bool,
) -> Result<CheckoutReport, &'static str> {
    verify_checkout_sources_with_pins(
        checkout,
        expected_revision,
        configured_paths,
        material_bytes,
        frozen_pool_mode,
        None,
    )
}

#[cfg(unix)]
pub fn verify_checkout_sources_with_pins(
    checkout: &Path,
    expected_revision: &str,
    configured_paths: &BTreeMap<String, PathBuf>,
    material_bytes: &BTreeMap<String, Vec<u8>>,
    frozen_pool_mode: bool,
    source_pins: Option<&BTreeMap<String, String>>,
) -> Result<CheckoutReport, &'static str> {
    if !valid_revision(expected_revision) {
        return Err("operator-checkout-revision-invalid");
    }
    if !checkout.is_absolute() {
        return Err("operator-checkout-path-invalid");
    }
    let supplied_info =
        fs::symlink_metadata(checkout).map_err(|_| "operator-checkout-path-unavailable")?;
    if supplied_info.file_type().is_symlink() || !supplied_info.is_dir() {
        return Err("operator-checkout-path-invalid");
    }
    let checkout = checkout
        .canonicalize()
        .map_err(|_| "operator-checkout-path-unavailable")?;
    if !fs::symlink_metadata(&checkout)
        .is_ok_and(|metadata| metadata.is_dir() && !metadata.file_type().is_symlink())
    {
        return Err("operator-checkout-path-invalid");
    }

    reject_config_includes(&checkout)?;

    let prefix = git_text(&checkout, &["rev-parse", "--show-prefix"], 4096)?;
    if prefix != "\n" {
        return Err("operator-checkout-path-not-root");
    }
    let top_level = git_text(&checkout, &["rev-parse", "--show-toplevel"], 4096)?;
    let top_level = Path::new(top_level.trim())
        .canonicalize()
        .map_err(|_| "operator-checkout-path-invalid")?;
    if top_level != checkout {
        return Err("operator-checkout-path-not-root");
    }
    reject_lazy_clone_config(&checkout)?;
    reject_external_filters(&checkout)?;
    reject_gitlinks(&checkout)?;
    reject_unsafe_index_flags(&checkout)?;
    let revision = git_text(&checkout, &["rev-parse", "--verify", "HEAD^{commit}"], 128)?
        .trim()
        .to_owned();
    if revision != expected_revision {
        return Err("operator-checkout-revision-mismatch");
    }
    let status = run_git(
        &checkout,
        &[
            "status",
            "--porcelain=v1",
            "--untracked-files=all",
            "--ignore-submodules=all",
        ],
        MAX_GIT_STDOUT,
    )?;
    if !status.is_empty() {
        return Err("operator-checkout-not-clean");
    }

    let paths = source_paths(&checkout, configured_paths, frozen_pool_mode, source_pins)?;
    if paths.keys().any(|key| {
        !configured_paths.contains_key(*key)
            && !source_pins.is_some_and(|pins| pins.contains_key(*key))
    }) || paths.keys().any(|key| {
        !material_bytes.contains_key(*key)
            && !source_pins.is_some_and(|pins| pins.contains_key(*key))
    }) {
        return Err("operator-checkout-source-inventory-invalid");
    }
    let mut source_sha256 = BTreeMap::new();
    for (name, expected_path) in paths {
        let expected = expected_path
            .canonicalize()
            .map_err(|_| "operator-checkout-source-path-unavailable")?;
        if let Some(configured_path) = configured_paths.get(name) {
            if !configured_path.is_absolute() {
                return Err("operator-checkout-source-path-invalid");
            }
            let configured = configured_path
                .canonicalize()
                .map_err(|_| "operator-checkout-source-path-unavailable")?;
            let configured_info = fs::symlink_metadata(configured_path)
                .map_err(|_| "operator-checkout-source-path-unavailable")?;
            if configured_info.file_type().is_symlink() || !configured_info.is_file() {
                return Err("operator-checkout-source-file-invalid");
            }
            if configured != expected {
                return Err("operator-checkout-source-path-mismatch");
            }
        }
        let relative = expected
            .strip_prefix(&checkout)
            .map_err(|_| "operator-checkout-source-path-mismatch")?;
        let relative = relative
            .to_str()
            .ok_or("operator-checkout-source-path-invalid")?
            .replace(std::path::MAIN_SEPARATOR, "/");
        let registered_bytes = material_bytes.get(name);
        let source_pin = source_pins.and_then(|pins| pins.get(name));
        if registered_bytes.is_none() && source_pin.is_none() {
            return Err("operator-checkout-source-inventory-invalid");
        }
        if registered_bytes.is_some_and(|working| working.len() > MAX_SOURCE_BYTES) {
            return Err("operator-checkout-source-file-over-cap");
        }
        let (working_current, working_len) = read_working_source(&expected, MAX_SOURCE_BYTES)?;
        if registered_bytes.is_some_and(|working| {
            working_current.as_slice() != working.as_slice() || working_len != working.len() as u64
        }) {
            return Err("operator-checkout-source-material-mismatch");
        }
        let working_sha256 = sha256(&working_current);
        if source_pin.is_some_and(|pin| pin != &working_sha256) {
            return Err("operator-checkout-qualified-source-pin-mismatch");
        }
        let object = format!("{expected_revision}:{relative}");
        let size = git_text(&checkout, &["cat-file", "-s", &object], 128)?;
        let committed_size = size
            .trim()
            .parse::<usize>()
            .map_err(|_| "operator-checkout-source-object-invalid")?;
        if committed_size > MAX_SOURCE_BYTES {
            return Err("operator-checkout-source-file-over-cap");
        }
        let committed = run_git(&checkout, &["cat-file", "blob", &object], MAX_SOURCE_BYTES)?;
        if committed.len() != committed_size
            || committed.as_slice() != working_current.as_slice()
            || registered_bytes.is_some_and(|working| committed.as_slice() != working.as_slice())
            || source_pin.is_some_and(|pin| pin != &sha256(&committed))
        {
            return Err("operator-checkout-committed-source-mismatch");
        }
        source_sha256.insert(name.to_string(), working_sha256);
    }
    reject_external_filters(&checkout)?;
    let final_revision = git_text(&checkout, &["rev-parse", "--verify", "HEAD^{commit}"], 128)?
        .trim()
        .to_owned();
    let final_status = run_git(
        &checkout,
        &[
            "status",
            "--porcelain=v1",
            "--untracked-files=all",
            "--ignore-submodules=all",
        ],
        MAX_GIT_STDOUT,
    )?;
    if final_revision != expected_revision || !final_status.is_empty() {
        return Err("operator-checkout-changed-during-audit");
    }
    Ok(CheckoutReport {
        source_revision: revision,
        source_sha256,
    })
}

/// Inspect the configured private roots without creating, changing, or reading
/// their contents. Missing roots are reported as missing, matching the
/// read-only branch of the legacy inspector.
pub fn inspect_private_directories(
    directories: &BTreeMap<String, PathBuf>,
) -> Result<PrivateRootsReport, &'static str> {
    let expected = PRIVATE_ROOTS.iter().copied().collect::<BTreeSet<_>>();
    if directories
        .keys()
        .map(String::as_str)
        .collect::<BTreeSet<_>>()
        != expected
    {
        return Err("operator-private-root-inventory-invalid");
    }
    let mut roots = BTreeMap::new();
    for name in PRIVATE_ROOTS {
        let path = directories
            .get(*name)
            .ok_or("operator-private-root-inventory-invalid")?;
        if !path.is_absolute() || path.parent().is_none_or(|parent| parent == path) {
            return Err("operator-private-root-path-invalid");
        }
        let parent = path.parent().ok_or("operator-private-root-path-invalid")?;
        let parent_info =
            fs::symlink_metadata(parent).map_err(|_| "operator-private-root-parent-unavailable")?;
        if !parent_info.is_dir() || parent_info.file_type().is_symlink() {
            return Err("operator-private-root-parent-unsafe");
        }
        match fs::symlink_metadata(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                roots.insert((*name).to_string(), PrivateRootState::Missing);
            }
            Err(_) => return Err("operator-private-root-unavailable"),
            Ok(info) => {
                #[cfg(not(unix))]
                {
                    let _ = info;
                    return Err("operator-private-root-ownership-unavailable");
                }
                #[cfg(unix)]
                {
                    if !private_metadata_is_safe(
                        info.is_dir(),
                        info.file_type().is_symlink(),
                        info.permissions().mode(),
                        info.uid(),
                        nix::unistd::geteuid().as_raw(),
                    ) {
                        return Err("operator-private-root-unsafe");
                    }
                    roots.insert((*name).to_string(), PrivateRootState::Verified);
                }
            }
        }
    }
    Ok(PrivateRootsReport { roots })
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    #[test]
    fn private_metadata_requires_owner_directory_and_exact_mode() {
        assert!(super::private_metadata_is_safe(
            true, false, 0o40700, 42, 42
        ));
        assert!(!super::private_metadata_is_safe(
            true, false, 0o40700, 41, 42
        ));
        assert!(!super::private_metadata_is_safe(
            true, false, 0o40750, 42, 42
        ));
        assert!(!super::private_metadata_is_safe(
            true, false, 0o41700, 42, 42
        ));
        assert!(!super::private_metadata_is_safe(
            false, false, 0o100700, 42, 42
        ));
        assert!(!super::private_metadata_is_safe(
            true, true, 0o120700, 42, 42
        ));
    }
}
