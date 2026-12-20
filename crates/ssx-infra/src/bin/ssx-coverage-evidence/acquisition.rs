//! Accounted native O07 acquisition under a separately authenticated reservation.
#[path = "acquisition_accounting.rs"]
mod accounting;
// O07 also uses this module to enforce its collector's finalization window.
#[allow(
    dead_code,
    reason = "O08 evaluates the pinned clock and uses the shared dispatch window"
)]
#[path = "../../coverage_collection/frozen_clock.rs"]
mod frozen_clock;

use super::{
    Build, Image, METADATA_LIMIT, Mode, Pin, Result, custody, json_line, operation, read_json,
    sha256_hex, source, valid_git_commit, valid_plan_id, valid_sha256,
};
use super::{sha256_hex as digest, valid_sha256 as valid_digest};
use aws_lc_rs::signature::{ED25519, UnparsedPublicKey};
use base64::{Engine, prelude::BASE64_STANDARD};
use frozen_clock::FrozenStageClock;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fs::{self, File},
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::{
    io::AsyncReadExt,
    process::Command,
    time::{timeout, timeout_at},
};

const OPERATION: &str = "run-registered-live-acquisition";
const PROFILE: &str = "coverage-acquisition-profile/1";
// This must match the O07 registered acquisition guard. An authorization
// with a lower or higher cap would not describe the executed guard.
const REQUEST_LIMIT: u64 = 53;
const PROCESS_LIMIT: Duration = Duration::from_secs(240);
const DOCUMENT_LIMIT: usize = 2 * 1024 * 1024;
const GRANT_SCHEMA: &str = "slopsearx-o08-acquisition-reservation/1";
const OBSERVATION_SCHEMA: &str = "slopsearx-o08-acquisition-observation/1";
const SIGNED_SCHEMA: &str = "slopsearx-o08-signed-document/1";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SignedDocument {
    schema: String,
    payload: String,
    signature: String,
}

pub(crate) fn signed<T: DeserializeOwned>(pin: &Pin, issuer_key: &[u8]) -> Result<T> {
    let envelope: SignedDocument = read_json(&pin.read(METADATA_LIMIT)?)?;
    if envelope.schema != SIGNED_SCHEMA {
        return Err("O08 signed document schema invalid".into());
    }
    let payload = BASE64_STANDARD
        .decode(envelope.payload)
        .map_err(|_| "O08 signed payload encoding invalid")?;
    let signature = BASE64_STANDARD
        .decode(envelope.signature)
        .map_err(|_| "O08 signature encoding invalid")?;
    UnparsedPublicKey::new(&ED25519, issuer_key)
        .verify(&payload, &signature)
        .map_err(|_| "O08 document signature invalid for independently pinned issuer")?;
    read_json(&payload)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reservation {
    schema: String,
    operation: String,
    execution_profile: String,
    provider_class: String,
    issuer: String,
    reservation_id: String,
    plan_id: String,
    run_id: String,
    source_revision: String,
    checkout: PathBuf,
    executable: PathBuf,
    config: Pin,
    locked_build: Pin,
    stage_clock: Pin,
    fixture_ca: Pin,
    acquisition_request: Pin,
    permit: Pin,
    wire_plan: Pin,
    max_requests: u64,
    max_cost_microusd: u64,
    issued_unix_ms: u64,
    deadline_unix_ms: u64,
    network_namespace: String,
}

#[derive(Deserialize)]
struct OperatorConfig {
    stage_uuid: String,
    source_revision: String,
    directories: OperatorDirectories,
}

#[derive(Deserialize)]
struct OperatorDirectories {
    stage_inventory: PathBuf,
    lease_root: PathBuf,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Observation {
    schema: String,
    reservation_sha256: String,
    issuer_key_sha256: String,
    claim_sha256: String,
    executable_sha256: String,
    image_custody: String,
    authority_response_sha256: String,
    output_sha256: String,
    started_unix_ms: u64,
    finished_unix_ms: u64,
    monotonic_elapsed_ms: u64,
    exit_code: i32,
}

struct Context {
    reservation: Reservation,
    reservation_sha256: String,
    issuer_key: Vec<u8>,
    issuer_key_sha256: String,
    config: OperatorConfig,
    stage_root: PathBuf,
    clock: Vec<u8>,
    stage_clock: FrozenStageClock,
    ca: Vec<u8>,
    permit: Vec<u8>,
    response: Vec<u8>,
    wire_plan: accounting::WirePlan,
    image: Image,
    build: Build,
    source: Value,
    toolchain: Value,
    effective_keys: Vec<String>,
}

pub(super) fn label(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_./:".contains(&byte))
}

pub(super) fn canonical_line(value: &Value) -> Result<Vec<u8>> {
    let mut bytes =
        ssx_json::canonical_json_text(&value.to_string(), ssx_json::JsonProfile::Utf8Compact)
            .map_err(|_| "O08 authority document cannot be canonicalized")?;
    bytes.push(b'\n');
    Ok(bytes)
}

pub(super) fn pinned_stage_clock(
    raw: &[u8],
    pin: &str,
    deadline_unix_ms: u64,
) -> Result<FrozenStageClock> {
    let clock = FrozenStageClock::from_pinned_bytes(raw, pin)?;
    let value: ssx_json::Value =
        ssx_json::from_slice(raw).map_err(|_| "invalid O07 stage clock document")?;
    let deadline = value["stage_deadline_utc"]
        .as_str()
        .ok_or("signed stage deadline missing")?;
    let deadline = OffsetDateTime::parse(deadline, &Rfc3339)
        .map(|time| time.unix_timestamp_nanos() / 1_000_000)
        .map_err(|_| "signed stage deadline invalid")?;
    if deadline != i128::from(deadline_unix_ms) {
        return Err("signed O08 deadline must match the O07 stage clock".into());
    }
    Ok(clock)
}

pub(super) fn loopback_namespace(expected: &str) -> Result<()> {
    operation::proc_directory(Path::new("/proc"))?;
    let namespace = fs::read_link("/proc/self/ns/net")
        .map_err(|_| "O08 Linux network namespace unavailable")?;
    if namespace.to_str() != Some(expected) || nix::unistd::geteuid().as_raw() == 0 {
        return Err(
            "O08 requires the independently reserved unprivileged network namespace".into(),
        );
    }
    let interfaces = File::open("/proc/net/dev").map_err(|_| "O08 cannot inspect interfaces")?;
    let interfaces = operation::read_proc(interfaces, "O08 interface read failed")?;
    if interfaces
        .lines()
        .skip(2)
        .map(|line| line.split_once(':').map(|(name, _)| name.trim()))
        .collect::<Vec<_>>()
        != [Some("lo")]
    {
        return Err("O08 acquisition requires a loopback-only network namespace".into());
    }
    let process = File::open("/proc/self/status").map_err(|_| "O08 cannot inspect capabilities")?;
    let process = operation::read_proc(process, "O08 process status read failed")?;
    for key in ["CapEff:", "CapPrm:", "CapAmb:", "CapBnd:"] {
        if !process
            .lines()
            .find_map(|line| line.strip_prefix(key))
            .is_some_and(|value| u64::from_str_radix(value.trim(), 16) == Ok(0))
        {
            return Err("O08 acquisition fixture must not retain process capabilities".into());
        }
    }
    Ok(())
}

impl Context {
    async fn read(grant: Pin, key: Pin, running: bool) -> Result<Self> {
        let issuer_key = key.read(32)?;
        if issuer_key.len() != 32 {
            return Err("O08 issuer public key must be 32 bytes".into());
        }
        let reservation: Reservation = signed(&grant, &issuer_key)?;
        if reservation.schema != GRANT_SCHEMA
            || reservation.operation != OPERATION
            || reservation.execution_profile != PROFILE
            || reservation.provider_class != "synthetic-loopback"
            || !valid_plan_id(&reservation.plan_id)
            || ![
                &reservation.issuer,
                &reservation.run_id,
                &reservation.reservation_id,
            ]
            .into_iter()
            .all(|label_value| label(label_value))
            || !valid_git_commit(&reservation.source_revision)
            || reservation.source_revision.len() != 40
            || reservation.max_requests != REQUEST_LIMIT
            || reservation.max_cost_microusd != 0
            || reservation.issued_unix_ms == 0
            || reservation.issued_unix_ms >= reservation.deadline_unix_ms
            || reservation.executable.file_name() != Some(OsStr::new("ssx-coverage-replay"))
        {
            return Err(
                "invalid signed acquisition reservation or unsupported request/cost cap".into(),
            );
        }
        if running {
            let now = operation::now_ms()?;
            if !(reservation.issued_unix_ms..reservation.deadline_unix_ms).contains(&now) {
                return Err("signed acquisition reservation not currently valid".into());
            }
            loopback_namespace(&reservation.network_namespace)?;
        }
        let config_bytes = reservation.config.read(ssx_json::MAX_JSON_BYTES)?;
        let config: OperatorConfig = read_json(&config_bytes)?;
        let config_value: Value = read_json(&config_bytes)?;
        let stage = config.stage_uuid.as_bytes();
        if stage.len() != 36
            || stage[14] != b'4'
            || !matches!(stage[19], b'8' | b'9' | b'a' | b'b')
            || !stage.iter().enumerate().all(|(index, byte)| {
                if matches!(index, 8 | 13 | 18 | 23) {
                    *byte == b'-'
                } else {
                    byte.is_ascii_digit() || (b'a'..=b'f').contains(byte)
                }
            })
            || config.source_revision != reservation.source_revision
            || config_value["stage_kind"] != "development"
        {
            return Err("signed acquisition cannot be used with this O07 stage".into());
        }
        let stage_root = config.directories.stage_inventory.join(&config.stage_uuid);
        for directory in [
            &config.directories.lease_root,
            &config.directories.stage_inventory,
        ] {
            custody::private_directory(directory)?;
            if directory.starts_with(&reservation.checkout) {
                return Err("accounted acquisition data must be outside the source tree".into());
            }
        }
        let clock = reservation.stage_clock.read(METADATA_LIMIT)?;
        let stage_clock = pinned_stage_clock(
            &clock,
            &reservation.stage_clock.sha256,
            reservation.deadline_unix_ms,
        )?;
        let wire_plan = read_json(&reservation.wire_plan.read(METADATA_LIMIT)?)?;
        accounting::check_wire_plan(&wire_plan)?;
        let ca = reservation.fixture_ca.read(METADATA_LIMIT)?;
        let permit = reservation.permit.read(METADATA_LIMIT)?;
        let permit_value: Value = read_json(&permit)?;
        let request_raw = reservation.acquisition_request.read(METADATA_LIMIT)?;
        let request: Value = read_json(&request_raw)?;
        let permit_bindings = &request["bindings"]["permit_bindings"];
        let expected_request = json!({
            "schema":"coverage-native-operator-request/1","scope":"acquisition",
            "stage_uuid":config.stage_uuid,"source_revision":reservation.source_revision,
            "config_sha256":reservation.config.sha256,"executable_sha256":request["executable_sha256"],
            "clock_sha256":reservation.stage_clock.sha256,
            "bindings":{"pool_input_mode":"live-acquisition/1","permit_bindings":permit_bindings},
        });
        if request != expected_request
            || canonical_line(&request)? != request_raw
            || permit_bindings["stage_uuid"] != config.stage_uuid
            || permit_bindings["source_revision"] != reservation.source_revision
            || permit_bindings.get("execution_profile").is_some()
            || permit_value
                != json!({
                    "schema":"coverage-operator-authority-receipt/1",
                    "scope":"source-acquisition","decision":"allow","bindings":permit_bindings,
                })
        {
            return Err(
                "signed acquisition approval does not match the exact profile 1 permit".into(),
            );
        }
        let build: Build = read_json(&reservation.locked_build.read(METADATA_LIMIT)?)?;
        if request["executable_sha256"] != build.binary_sha256 {
            return Err("signed acquisition approval does not bind the locked executable".into());
        }
        let toolchain = build.toolchain(&reservation.checkout, &reservation.source_revision)?;
        let mut image = Image::open(&reservation.executable, &build)?;
        image.verify_pinned()?;
        let source = source::measure(&reservation.checkout, &reservation.source_revision).await?;
        let mut effective_keys = config_value
            .as_object()
            .ok_or("signed O07 config is not an object")?
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        effective_keys.sort();
        let response = canonical_line(&json!({
            "schema":"coverage-native-operator-response/1","scope":"acquisition",
            "stage_uuid":config.stage_uuid,"request_sha256":reservation.acquisition_request.sha256,
            "artifacts":{"permit.json":reservation.permit.sha256},
        }))?;
        Ok(Self {
            reservation,
            reservation_sha256: grant.sha256,
            issuer_key,
            issuer_key_sha256: key.sha256,
            config,
            stage_root,
            clock,
            stage_clock,
            ca,
            permit,
            response,
            wire_plan,
            image,
            build,
            source,
            toolchain,
            effective_keys,
        })
    }

    fn claim_name(&self) -> String {
        let id = json!([&self.issuer_key_sha256, &self.reservation.reservation_id]);
        format!(
            "o08-reservation-{}.json",
            sha256_hex(id.to_string().as_bytes())
        )
    }

    fn stage_claim_name(&self) -> String {
        format!(
            "o08-acquisition-stage-{}.json",
            sha256_hex(self.config.stage_uuid.as_bytes())
        )
    }

    fn claim(&self) -> Result<Vec<u8>> {
        canonical_line(&json!({
            "schema":"slopsearx-o08-consumed-acquisition-reservation/1",
            "reservation_sha256":self.reservation_sha256,"stage_uuid":self.config.stage_uuid,
            "run_id":self.reservation.run_id,"request_cap":self.reservation.max_requests,
            "permit_sha256":self.reservation.permit.sha256,
            "issuer_key_sha256":self.issuer_key_sha256,
        }))
    }

    async fn deliver_permit(&self, authority: &Path) -> Result<()> {
        let request = self
            .stage_root
            .join("authority-requests/acquisition.request.json");
        loop {
            match fs::symlink_metadata(&request) {
                Ok(_) => break,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                Err(_) => return Err("cannot locate O07 acquisition authority request".into()),
            }
        }
        custody::pinned(
            &request,
            &self.reservation.acquisition_request.sha256,
            Mode::Private,
            METADATA_LIMIT,
        )?;
        if operation::now_ms()? >= self.reservation.deadline_unix_ms {
            return Err("reservation expired before releasing the acquisition permit".into());
        }
        self.stage_clock.dispatch_remaining()?;
        let directory = authority.join("acquisition");
        custody::fresh_output(&directory)?;
        custody::write_new(&directory, "permit.json", &self.permit)?;
        custody::write_new(&directory, "response.json", &self.response)?;
        if operation::now_ms()? >= self.reservation.deadline_unix_ms {
            return Err("reservation expired before publishing the acquisition permit".into());
        }
        custody::write_new(
            &directory,
            "response.sha256",
            format!("{}\n", sha256_hex(&self.response)).as_bytes(),
        )
    }

    async fn run(&self, bundle: &Path) -> Result<Vec<u8>> {
        if bundle.starts_with(&self.reservation.checkout)
            || bundle.starts_with(&self.config.directories.stage_inventory)
            || bundle.starts_with(&self.config.directories.lease_root)
        {
            return Err("O08 bundle overlaps registered source or stage custody".into());
        }
        self.image.verify_named_path()?;
        loopback_namespace(&self.reservation.network_namespace)?;
        let now = operation::now_ms()?;
        if !(self.reservation.issued_unix_ms..self.reservation.deadline_unix_ms).contains(&now) {
            return Err("signed acquisition reservation expired before consumption".into());
        }
        let claim = self.claim()?;
        custody::write_new(
            &self.config.directories.lease_root,
            &self.claim_name(),
            &claim,
        )
        .map_err(|error| {
            format!("signed acquisition reservation already used or not durable: {error}")
        })?;
        custody::write_new(
            &self.config.directories.lease_root,
            &self.stage_claim_name(),
            &claim,
        )
        .map_err(|error| {
            format!("registered acquisition stage already consumed or not durable: {error}")
        })?;
        custody::fresh_output(bundle)?;
        custody::write_new(bundle, "reservation-claim.json", &claim)?;
        let authority = bundle.join("authority");
        custody::fresh_output(&authority)?;
        custody::write_new(&authority, "clock.json", &self.clock)?;
        custody::write_new(&authority, "fixture-ca.pem", &self.ca)?;
        let control = canonical_line(&json!({
            "schema":"coverage-native-operator-control/1","stage_uuid":self.config.stage_uuid,
            "source_revision":self.reservation.source_revision,"config_sha256":self.reservation.config.sha256,
            "executable_sha256":self.build.binary_sha256,"clock_sha256":self.reservation.stage_clock.sha256,
        }))?;
        custody::write_new(&authority, "operator.json", &control)?;
        self.image.verify_named_path()?;
        let started_unix_ms = operation::now_ms()?;
        let started = Instant::now();
        let signed_window = self
            .reservation
            .deadline_unix_ms
            .checked_sub(started_unix_ms)
            .filter(|remaining| *remaining > 0)
            .ok_or("signed acquisition reservation expired before spawn")?;
        let mut child = Command::new(&self.reservation.executable)
            .arg(OPERATION)
            .arg("--checkout")
            .arg(&self.reservation.checkout)
            .arg("--config")
            .arg(&self.reservation.config.path)
            .args(["--config-sha256", &self.reservation.config.sha256])
            .arg("--authority-directory")
            .arg(&authority)
            .args(["--authority-sha256", &sha256_hex(&control)])
            .arg("--output-directory")
            .arg(bundle.join("operator-output"))
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("LANG", "C.UTF-8")
            .env("SSL_CERT_FILE", authority.join("fixture-ca.pem"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ALLOW_PROTOCOL", "")
            .current_dir(&self.reservation.checkout)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| custody::io_at("accounted acquisition spawn failed", error))?;
        let result = timeout_at(
            tokio::time::Instant::from_std(started)
                + Duration::from_millis(signed_window).min(PROCESS_LIMIT),
            async {
                let pid = child.id().ok_or("accounted acquisition child PID missing")?;
                let executable_sha256 = self.image.verify_running(pid).await?;
                // There is deliberately no permit available until the
                // launched child and its exact running image are verified.
                tokio::select! {
                    result = self.deliver_permit(&authority) => result?,
                    status = child.wait() => {
                        let status = status.map_err(|error| custody::io_at("accounted acquisition preflight wait failed", error))?;
                        return Err(format!("accounted acquisition exited before receiving a permit ({status})"));
                    }
                }
                let mut stdout = child
                    .stdout
                    .take()
                    .ok_or("accounted acquisition stdout unavailable")?
                    .take(DOCUMENT_LIMIT as u64 + 1);
                let mut output = Vec::new();
                stdout
                    .read_to_end(&mut output)
                    .await
                    .map_err(|error| custody::io_at("accounted acquisition stdout read failed", error))?;
                if output.len() > DOCUMENT_LIMIT {
                    return Err("accounted acquisition stdout exceeds the byte limit".into());
                }
                let status = child.wait().await.map_err(|error| {
                    custody::io_at("accounted acquisition terminal wait failed", error)
                })?;
                Ok((output, executable_sha256, status.code()))
            },
        )
        .await;
        let (output, executable_sha256, exit_code) = match result {
            Ok(Ok(result)) => result,
            other => {
                let _ = child.start_kill();
                let reaped = matches!(
                    timeout(operation::REAP_TIMEOUT, child.wait()).await,
                    Ok(Ok(_))
                );
                let error = match other {
                    Ok(Err(error)) => error,
                    _ => "accounted acquisition timed out".into(),
                };
                custody::write_new(
                    bundle,
                    "unsealed-failure.json",
                    &json_line(
                        &json!({"error":error,"child_reaped":reaped,"reservation_consumed":true}),
                    )?,
                )?;
                return Err(error);
            }
        };
        let observation = Observation {
            schema: OBSERVATION_SCHEMA.into(),
            reservation_sha256: self.reservation_sha256.clone(),
            issuer_key_sha256: self.issuer_key_sha256.clone(),
            claim_sha256: sha256_hex(&claim),
            executable_sha256,
            image_custody: operation::IMAGE_CUSTODY.into(),
            authority_response_sha256: sha256_hex(&self.response),
            output_sha256: sha256_hex(&output),
            started_unix_ms,
            finished_unix_ms: operation::now_ms()?,
            monotonic_elapsed_ms: started
                .elapsed()
                .as_millis()
                .try_into()
                .map_err(|_| "accounted acquisition time out of range")?,
            exit_code: exit_code.ok_or("accounted acquisition terminated by signal")?,
        };
        custody::write_new(bundle, "operator-terminal.json", &output)?;
        let raw = json_line(&observation)?;
        custody::write_new(bundle, "observation.json", &raw)?;
        Ok(raw)
    }
}

pub(super) async fn dispatch(verb: &str, flags: &BTreeMap<&OsStr, &OsStr>) -> Result<Vec<u8>> {
    let get = |name: &str| {
        flags
            .get(OsStr::new(name))
            .copied()
            .ok_or("O08 acquisition flag missing")
    };
    let pin = |path: &str, digest: &str| -> Result<Pin> {
        let expected = get(digest)?
            .to_str()
            .ok_or("invalid O08 acquisition digest")?;
        if !valid_sha256(expected) {
            return Err("invalid O08 acquisition digest".into());
        }
        Ok(Pin {
            path: get(path)?.into(),
            sha256: expected.to_owned(),
        })
    };
    let running = verb == "run-acquisition";
    if flags.len() != if running { 5 } else { 8 } {
        return Err("unexpected O08 acquisition option set".into());
    }
    let grant = pin("--reservation", "--reservation-sha256")?;
    let key = pin("--issuer-key", "--issuer-key-sha256")?;
    let bundle = Path::new(get("--bundle")?);
    let context = Context::read(grant, key, running).await?;
    if running {
        context.run(bundle).await
    } else {
        let settlement = pin("--settlement", "--settlement-sha256")?;
        let observation = get("--observation-sha256")?
            .to_str()
            .filter(|expected| valid_sha256(expected))
            .ok_or("invalid withheld acquisition observation pin")?;
        accounting::verify(&context, bundle, settlement, observation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_o07_clock_accepts_fractional_monotonic_time_without_relaxing_o03() {
        let raw = br#"{"clock_origin_sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","schema":"coverage-frozen-collection-stage-clock/1","stage_deadline_monotonic":39874.937681829004,"stage_deadline_utc":"2026-12-19T08:00:00Z","stage_started_monotonic":11074.937681829,"stage_started_utc":"2026-12-19T00:00:00Z"}"#;
        let deadline = OffsetDateTime::parse("2026-12-19T08:00:00Z", &Rfc3339)
            .unwrap()
            .unix_timestamp() as u64
            * 1000;
        let pin = sha256_hex(raw);
        assert!(pinned_stage_clock(raw, &pin, deadline).is_ok());
        assert!(pinned_stage_clock(raw, &pin, deadline + 1).is_err());
        assert!(pinned_stage_clock(raw, &"0".repeat(64), deadline).is_err());
        assert!(read_json::<Value>(raw).is_err());
    }
}
