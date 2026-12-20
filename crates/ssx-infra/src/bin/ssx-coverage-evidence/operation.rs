//! Run the fixed native selector derivation from an independently pinned read-only image.
use super::{Plan, Result, custody, source::Build};
use nix::{
    fcntl::{OFlag, openat},
    sys::{
        stat::Mode,
        statfs::{PROC_SUPER_MAGIC, fstatfs},
    },
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs::{File, Metadata},
    io::{Read, Seek},
    os::fd::AsRawFd,
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::AsyncReadExt,
    process::Command,
    time::{timeout, timeout_at},
};

pub(super) const CAPTURE_LIMIT: usize = 2 * 1024 * 1024;
const MAX_IMAGE: u64 = 256 * 1024 * 1024;
const PROC_LIMIT: u64 = 64 * 1024;
pub(super) const REAP_TIMEOUT: Duration = Duration::from_secs(3);
pub(super) const IMAGE_CUSTODY: &str = "verified-running-image-on-read-only-mount";
pub(super) const MAX_PROCESS_MS: u64 = 45_000;
const MAX_PROCESS_TIME: Duration = Duration::from_millis(MAX_PROCESS_MS);

pub(super) fn now_ms() -> Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "wall clock precedes Unix epoch")?
        .as_millis()
        .try_into()
        .map_err(|_| "wall clock out of range".into())
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Observation {
    pub(super) schema: String,
    pub(super) reservation_sha256: String,
    pub(super) executable_sha256: String,
    pub(super) image_custody: String,
    pub(super) output_sha256: String,
    pub(super) started_unix_ms: u64,
    pub(super) finished_unix_ms: u64,
    pub(super) monotonic_elapsed_ms: u64,
    pub(super) exit_code: i32,
}

pub(super) fn proc_directory(path: &Path) -> Result<File> {
    let dir = custody::directory(path)?;
    if fstatfs(&dir)
        .map_err(|error| format!("operator procfs verification failed: {error}"))?
        .filesystem_type()
        != PROC_SUPER_MAGIC
    {
        return Err("operator process identity requires genuine procfs".into());
    }
    Ok(dir)
}

pub(super) fn read_proc(file: File, phase: &str) -> Result<String> {
    let mut text = String::new();
    file.take(PROC_LIMIT + 1)
        .read_to_string(&mut text)
        .map_err(|error| custody::io_at(phase, error))?;
    if text.len() as u64 > PROC_LIMIT {
        return Err(format!("{phase}: procfs byte limit exceeded"));
    }
    Ok(text)
}

fn proc_number(text: &str, key: &str) -> Result<u64> {
    let mut matches = text.lines().filter_map(|line| line.strip_prefix(key));
    let number = matches
        .next()
        .and_then(|raw| raw.trim().parse().ok())
        .ok_or("operator process identity field missing or invalid")?;
    if matches.next().is_some() {
        return Err("operator process identity field duplicated".into());
    }
    Ok(number)
}

fn mount_id(file: &File) -> Result<u64> {
    let directory = proc_directory(Path::new(&format!("/proc/{}/fdinfo", std::process::id())))?;
    let name = file.as_raw_fd().to_string();
    let fdinfo = File::from(
        openat(
            &directory,
            name.as_str(),
            OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
            Mode::empty(),
        )
        .map_err(|error| format!("operator mount identity open failed: {error}"))?,
    );
    proc_number(
        &read_proc(fdinfo, "operator mount identity read failed")?,
        "mnt_id:",
    )
}

pub(super) struct Image {
    path: PathBuf,
    file: File,
    metadata: Metadata,
    mount_id: u64,
    expected: String,
}

impl Image {
    pub(super) fn open(path: &Path, build: &Build) -> Result<Self> {
        let (file, metadata) = custody::open_image(path, MAX_IMAGE)
            .map_err(|error| format!("operator image custody failed: {error}"))?;
        if metadata.len() != build.binary_bytes {
            return Err("locked build image length mismatch".into());
        }
        let mount_id = mount_id(&file)?;
        Ok(Self {
            path: path.to_owned(),
            file,
            metadata,
            mount_id,
            expected: build.binary_sha256.clone(),
        })
    }

    pub(super) fn verify_pinned(&mut self) -> Result<()> {
        let mut magic = [0; 4];
        self.file
            .read_exact(&mut magic)
            .map_err(|error| custody::io_at("operator ELF header read failed", error))?;
        if &magic != b"\x7fELF" {
            return Err("locked build image is not an ELF executable".into());
        }
        self.file
            .rewind()
            .map_err(|error| custody::io_at("operator image rewind failed", error))?;
        let (digest, _) = custody::hash_opened(&mut self.file, &self.metadata, MAX_IMAGE)?;
        if digest != self.expected {
            return Err("locked build image digest mismatch".into());
        }
        Ok(())
    }

    fn check_identity(&self, file: &File, metadata: &Metadata) -> Result<()> {
        custody::readonly_mount(file)?;
        if custody::identity(metadata) != custody::identity(&self.metadata)
            || mount_id(file)? != self.mount_id
        {
            return Err("operator executable inode or mount differs from the pinned image".into());
        }
        Ok(())
    }

    pub(super) fn verify_named_path(&self) -> Result<()> {
        let pinned = self
            .file
            .metadata()
            .map_err(|error| custody::io_at("pinned operator descriptor metadata failed", error))?;
        self.check_identity(&self.file, &pinned)?;
        let (named, metadata) = custody::open_image(&self.path, MAX_IMAGE)?;
        self.check_identity(&named, &metadata)
    }

    pub(super) async fn verify_running(&self, pid: u32) -> Result<String> {
        // The Child has not been waited on or reaped. Keep the proc directory
        // descriptor so status and exe cannot resolve against a later PID.
        let directory = proc_directory(Path::new(&format!("/proc/{pid}")))?;
        let status = File::from(
            openat(
                &directory,
                "status",
                OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
                Mode::empty(),
            )
            .map_err(|error| format!("operator child status open failed: {error}"))?,
        );
        let status = read_proc(status, "operator child status read failed")?;
        if proc_number(&status, "Pid:")? != u64::from(pid)
            || proc_number(&status, "PPid:")? != u64::from(std::process::id())
        {
            return Err("operator process is not the launched child".into());
        }
        // Follow the genuine procfs executable reference solely to measure
        // what the owned child has executed. Never execute this reference.
        let mut actual = File::from(
            openat(
                &directory,
                "exe",
                OFlag::O_RDONLY | OFlag::O_CLOEXEC,
                Mode::empty(),
            )
            .map_err(|error| format!("running operator image open failed: {error}"))?,
        );
        let metadata = actual
            .metadata()
            .map_err(|error| custody::io_at("running operator image metadata failed", error))?;
        self.check_identity(&actual, &metadata)?;
        let (digest, _) = tokio::task::spawn_blocking(move || {
            custody::hash_opened(&mut actual, &metadata, MAX_IMAGE)
        })
        .await
        .map_err(|_| "running operator image measurement failed")??;
        if digest != self.expected {
            return Err("running operator image digest differs from the pinned image".into());
        }
        Ok(digest)
    }

    pub(super) async fn run(
        &self,
        spec: &Plan,
        budget: Option<u64>,
    ) -> Result<(Vec<u8>, Observation)> {
        self.run_retained(&spec.checkout, &spec.config, &spec.retained_input, budget)
            .await
    }

    pub(super) async fn run_retained(
        &self,
        checkout: &std::path::Path,
        config: &crate::linux::Pin,
        retained_input: &crate::linux::Pin,
        budget: Option<u64>,
    ) -> Result<(Vec<u8>, Observation)> {
        self.verify_named_path()?;
        // PATH is needed only by the native checkout verifier's Git subprocesses.
        let mut command = Command::new(&self.path);
        command
            .arg(super::OPERATION)
            .arg("--checkout")
            .arg(checkout)
            .arg("--config")
            .arg(&config.path)
            .arg("--config-sha256")
            .arg(&config.sha256)
            .arg("--retained-input")
            .arg(&retained_input.path)
            .arg("--retained-input-sha256")
            .arg(&retained_input.sha256)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("LANG", "C.UTF-8")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ALLOW_PROTOCOL", "")
            .current_dir(checkout)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);

        let started_unix_ms = now_ms()?;
        let started = Instant::now();
        let window = budget.map_or(Ok(MAX_PROCESS_TIME), |deadline| {
            deadline
                .checked_sub(started_unix_ms)
                .filter(|&remaining| remaining > 0)
                .map(|remaining| Duration::from_millis(remaining).min(MAX_PROCESS_TIME))
                .ok_or("reservation deadline reached before execution")
        })?;
        let deadline = tokio::time::Instant::from_std(started) + window;
        let mut child = command
            .spawn()
            .map_err(|error| custody::io_at("read-only operator spawn failed", error))?;
        let completed = timeout_at(deadline, async {
            let pid = child.id().ok_or("operator child PID missing")?;
            let mut stdout = child
                .stdout
                .take()
                .ok_or("selector output unavailable")?
                .take(CAPTURE_LIMIT as u64 + 1);
            let capture = async {
                let mut output = Vec::new();
                stdout
                    .read_to_end(&mut output)
                    .await
                    .map_err(|error| custody::io_at("read-only operator stdout failed", error))?;
                if output.len() > CAPTURE_LIMIT {
                    return Err("selector result exceeds byte limit".into());
                }
                Ok::<_, String>(output)
            };
            let (executable_sha256, output) = tokio::try_join!(self.verify_running(pid), capture)?;
            let status = child
                .wait()
                .await
                .map_err(|error| custody::io_at("read-only operator wait failed", error))?;
            Ok((executable_sha256, output, status))
        })
        .await;
        let (executable_sha256, output, status) = match completed {
            Ok(Ok(result)) => result,
            other => {
                let error = match other {
                    Ok(Err(error)) => error,
                    _ => "selector execution timed out".into(),
                };
                let _ = child.start_kill();
                if !matches!(timeout(REAP_TIMEOUT, child.wait()).await, Ok(Ok(_))) {
                    return Err(format!(
                        "{error}; operator child did not reap within its cleanup window"
                    ));
                }
                return Err(error);
            }
        };
        let finished_unix_ms = now_ms()?;
        let monotonic_elapsed_ms = started
            .elapsed()
            .as_millis()
            .try_into()
            .map_err(|_| "operation duration out of range")?;
        let observed = Observation {
            schema: super::OBSERVATION_SCHEMA.into(),
            reservation_sha256: String::new(),
            executable_sha256,
            image_custody: IMAGE_CUSTODY.into(),
            output_sha256: super::sha256_hex(&output),
            started_unix_ms,
            finished_unix_ms,
            monotonic_elapsed_ms,
            exit_code: status.code().ok_or("selector terminated by a signal")?,
        };
        Ok((output, observed))
    }
}

#[derive(Deserialize)]
struct RetainedIdentity {
    schema: String,
    stage_uuid: String,
    source_revision: String,
    active_registration_sha256: String,
    origin: RetainedOrigin,
}

#[derive(Deserialize)]
struct RetainedOrigin {
    pool_input_mode: String,
}

#[derive(Deserialize)]
struct Projection {
    schema: String,
    status: String,
    stage_uuid: String,
    source_revision: String,
    config_sha256: String,
    retained_input_sha256: String,
    active_registration_sha256: String,
    pool_input_mode: String,
    operation_input_map: Value,
    selector_dispatches: u64,
    authority_created: bool,
    quality_credit: bool,
}

pub(super) fn check_projection(plan: &Plan, output: &[u8]) -> Result<()> {
    let retained = custody::pinned(
        &plan.retained_input.path,
        &plan.retained_input.sha256,
        custody::Mode::Private,
        16_384,
    )?;
    let retained: RetainedIdentity =
        ssx_json::from_slice(&retained).map_err(|_| "retained O07 identity invalid")?;
    let report: Projection =
        ssx_json::from_slice(output).map_err(|_| "native O07 output invalid")?;
    if retained.schema != "slopsearx-coverage-retained-selector-input/1"
        || retained.source_revision != plan.source_revision
        || report.schema != "slopsearx-coverage-registered-selector-derivation/1"
        || report.status != "derived-awaiting-independent-admission"
        || report.stage_uuid != retained.stage_uuid
        || report.source_revision != retained.source_revision
        || report.active_registration_sha256 != retained.active_registration_sha256
        || report.pool_input_mode != retained.origin.pool_input_mode
        || report.config_sha256 != plan.config.sha256
        || report.retained_input_sha256 != plan.retained_input.sha256
        || !report.operation_input_map.is_object()
        || report.selector_dispatches != 0
        || report.authority_created
        || report.quality_credit
    {
        return Err(
            "native output does not bind the authorized read-only selector operation".into(),
        );
    }
    Ok(())
}
