//! Run exactly the native read-only selector derivation from a sealed image.
use super::{Plan, Result, custody, source::Build};
use nix::{
    fcntl::{FcntlArg, SealFlag, fcntl},
    sys::{
        memfd::{MFdFlags, memfd_create},
        stat::{Mode, fchmod},
    },
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Seek, Write},
    os::fd::AsRawFd,
    path::Path,
    process::Stdio,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{io::AsyncReadExt, process::Command};

pub(super) const CAPTURE_LIMIT: usize = 2 * 1024 * 1024;
const MAX_IMAGE: u64 = 256 * 1024 * 1024;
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
    pub(super) output_sha256: String,
    pub(super) started_unix_ms: u64,
    pub(super) finished_unix_ms: u64,
    pub(super) monotonic_elapsed_ms: u64,
    pub(super) exit_code: i32,
}

pub(super) struct Image(File);

impl Image {
    pub(super) fn seal(path: &Path, build: &Build) -> Result<Self> {
        let (mut input, metadata) = custody::open_image(path, MAX_IMAGE)
            .map_err(|error| format!("operator image custody failed: {error}"))?;
        if metadata.len() != build.binary_bytes {
            return Err("locked build image length mismatch".into());
        }
        let mut image = File::from(
            memfd_create(c"ssx-o08-verified-image", MFdFlags::MFD_ALLOW_SEALING)
                .map_err(|error| format!("operator memfd creation failed: {error}"))?,
        );
        let mut magic = [0; 4];
        input
            .read_exact(&mut magic)
            .map_err(|error| custody::io_at("operator ELF header read failed", error))?;
        if &magic != b"\x7fELF" {
            return Err("locked build image is not an ELF executable".into());
        }
        image
            .write_all(&magic)
            .map_err(|error| custody::io_at("operator memfd write failed", error))?;
        let mut hash = Sha256::new();
        hash.update(magic);
        let mut slice = input.take(metadata.len() - 4);
        let mut buffer = [0; 64 * 1024];
        while slice.limit() > 0 {
            let size = slice
                .read(&mut buffer)
                .map_err(|error| custody::io_at("operator image read failed", error))?;
            if size == 0 {
                return Err("locked image was truncated".into());
            }
            hash.update(&buffer[..size]);
            image
                .write_all(&buffer[..size])
                .map_err(|error| custody::io_at("operator memfd write failed", error))?;
        }
        if custody::digest_hex(hash.finalize().as_slice()) != build.binary_sha256 {
            return Err("locked build image digest mismatch".into());
        }
        image
            .rewind()
            .map_err(|error| custody::io_at("operator memfd rewind failed", error))?;
        fchmod(&image, Mode::S_IRUSR | Mode::S_IXUSR)
            .map_err(|error| format!("operator memfd executable mode failed: {error}"))?;
        fcntl(
            &image,
            FcntlArg::F_ADD_SEALS(
                SealFlag::F_SEAL_WRITE
                    | SealFlag::F_SEAL_SHRINK
                    | SealFlag::F_SEAL_GROW
                    | SealFlag::F_SEAL_SEAL,
            ),
        )
        .map_err(|error| format!("operator memfd sealing failed: {error}"))?;
        Ok(Self(image))
    }

    pub(super) async fn run(
        &self,
        spec: &Plan,
        budget: Option<u64>,
    ) -> Result<(Vec<u8>, Observation)> {
        // PATH is needed only by the native checkout verifier's Git subprocesses.
        let mut command = Command::new(format!("/proc/self/fd/{}", self.0.as_raw_fd()));
        command
            .arg(super::OPERATION)
            .arg("--checkout")
            .arg(&spec.checkout)
            .arg("--config")
            .arg(&spec.config.path)
            .arg("--config-sha256")
            .arg(&spec.config.sha256)
            .arg("--retained-input")
            .arg(&spec.retained_input.path)
            .arg("--retained-input-sha256")
            .arg(&spec.retained_input.sha256)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("LANG", "C.UTF-8")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ALLOW_PROTOCOL", "")
            .current_dir(&spec.checkout)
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
        let mut child = command
            .spawn()
            .map_err(|error| custody::io_at("sealed operator spawn failed", error))?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or("selector output unavailable")?
            .take(CAPTURE_LIMIT as u64 + 1);
        let mut output = Vec::new();
        let completed = tokio::time::timeout(window, async {
            stdout
                .read_to_end(&mut output)
                .await
                .map_err(|error| custody::io_at("sealed operator stdout read failed", error))?;
            if output.len() > CAPTURE_LIMIT {
                return Err("selector result exceeds byte limit".to_owned());
            }
            child
                .wait()
                .await
                .map_err(|error| custody::io_at("sealed operator wait failed", error))
        })
        .await;
        let status = match completed {
            Ok(Ok(status)) => status,
            other => {
                let _ = child.kill().await;
                return Err(match other {
                    Ok(Err(error)) => error,
                    _ => "selector execution timed out".into(),
                });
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
            executable_sha256: String::new(),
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
