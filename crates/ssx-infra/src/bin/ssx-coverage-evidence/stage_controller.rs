//! Run the frozen registered operator behind an independent, ordered approval exchange.
#[path = "stage_settlement.rs"]
mod settlement;

use super::acquisition::{canonical_line, label, loopback_namespace, pinned_stage_clock, signed};
use super::{
    Build, Image, METADATA_LIMIT, Mode, Pin, Result, custody, json_line, operation, read_json,
    sha256_hex as digest, source, valid_git_commit, valid_plan_id, valid_sha256,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};
use tokio::{
    io::AsyncReadExt,
    process::Command,
    time::{timeout, timeout_at},
};

const OPERATION: &str = "run-registered-stage";
const GRANT_SCHEMA: &str = "slopsearx-o08-frozen-stage-reservation/1";
const APPROVAL_SCHEMA: &str = "slopsearx-o08-frozen-phase-approval/1";
const OBSERVATION_SCHEMA: &str = "slopsearx-o08-frozen-stage-observation/1";
const DOCUMENT_LIMIT: usize = 4_000_000;
const PROCESS_LIMIT: Duration = Duration::from_secs(300);
// Bound the exact O07 dispatch guards, including the capture health request,
// selector readiness probes and both answer readiness requests.
const CAPS: [u64; 4] = [53, 641, 39, 18];
const REQUEST_CAP: u64 = 751;
const PHASES: [&str; 7] = [
    "acquisition",
    "late-registration",
    "source-capture",
    "reference-closure",
    "selector",
    "paired-answer-material",
    "answer-execution",
];
const AUTHORITY_FILES: [&[&str]; 7] = [
    &[
        "descriptor.json",
        "acquisition-manifest.json",
        "acquisition-plan.json",
        "clock.json",
        "permit.json",
    ],
    &["registration-1.receipt"],
    &[
        "descriptor.json",
        "qualification.json",
        "clock.json",
        "permit.json",
    ],
    &["grade-closure-receipt.json"],
    &["input-map.json", "map-admission.json", "permits.json"],
    &[],
    &["request.json", "permit.receipt"],
];
const RESPONSE_FILES: [&[&str]; 7] = [
    &["descriptor.json"],
    &["registration-1.receipt"],
    &["descriptor.json", "qualification.json"],
    &["grade-closure-receipt.json"],
    &["input-map.json", "map-admission.json", "permits.json"],
    &[],
    &["request.json", "permit.receipt"],
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reservation {
    schema: String,
    operation: String,
    provider_class: String,
    issuer: String,
    reservation_id: String,
    plan_id: String,
    run_id: String,
    stage_uuid: String,
    source_revision: String,
    checkout: PathBuf,
    executable: PathBuf,
    configuration: Pin,
    locked_build: Pin,
    stage_clock: Pin,
    fixture_ca: Pin,
    issuer_exchange: PathBuf,
    observer_key_sha256: String,
    issued_unix_ms: u64,
    deadline_unix_ms: u64,
    network_namespace: String,
    request_caps: [u64; 4],
    max_cost_microusd: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Approval {
    schema: String,
    decision: String,
    reservation_sha256: String,
    stage_uuid: String,
    phase: String,
    request_sha256: String,
    previous_approval_sha256: Option<String>,
    artifacts: BTreeMap<String, String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Observation {
    schema: String,
    operation: String,
    reservation_sha256: String,
    claim_sha256: String,
    executable_sha256: String,
    image_custody: String,
    terminal_sha256: Option<String>,
    approvals: Vec<String>,
    started_unix_ms: u64,
    finished_unix_ms: u64,
    monotonic_elapsed_ms: u64,
    exit_code: Option<i32>,
    reaped: bool,
    complete: bool,
}

struct Context {
    reservation: Reservation,
    reservation_sha256: String,
    key: Vec<u8>,
    key_sha256: String,
    config: Value,
    build: Build,
    image: Image,
    stage_root: PathBuf,
    source: Value,
    toolchain: Value,
}

fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value[key]
        .as_str()
        .ok_or_else(|| format!("frozen stage field missing: {key}"))
}

fn stage_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            14 => byte == b'4',
            19 => matches!(byte, b'8' | b'9' | b'a' | b'b'),
            _ => byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte),
        })
}

fn native_json(raw: &[u8]) -> Result<Value> {
    let text = std::str::from_utf8(raw).map_err(|_| "invalid native UTF-8 JSON")?;
    let body = text.strip_suffix('\n').unwrap_or(text);
    let canonical = ssx_json::canonical_json_text(body, ssx_json::JsonProfile::Utf8Compact)
        .map_err(|_| "invalid native canonical document")?;
    if canonical != body.as_bytes() {
        return Err("noncanonical native stage JSON".into());
    }
    ssx_json::from_slice(raw).map_err(|_| "invalid native stage JSON".into())
}

fn overlap(path: &Path, other: &Path) -> bool {
    path.starts_with(other) || other.starts_with(path)
}

impl Context {
    async fn load(pin: Pin, key: Pin) -> Result<Self> {
        let key_bytes = key.read(32)?;
        if key_bytes.len() != 32 {
            return Err("O08 issuer key must contain exactly 32 bytes".into());
        }
        let reservation: Reservation = signed(&pin, &key_bytes)?;
        if reservation.schema != GRANT_SCHEMA
            || reservation.operation != OPERATION
            || reservation.provider_class != "synthetic-loopback"
            || !valid_plan_id(&reservation.plan_id)
            || ![
                &reservation.reservation_id,
                &reservation.run_id,
                &reservation.issuer,
                &reservation.stage_uuid,
            ]
            .into_iter()
            .all(|s| label(s))
            || !stage_uuid(&reservation.stage_uuid)
            || !valid_git_commit(&reservation.source_revision)
            || reservation.source_revision.len() != 40
            || reservation.executable.file_name() != Some(OsStr::new("ssx-coverage-replay"))
            || reservation.request_caps != CAPS
            || reservation.max_cost_microusd != 0
            || !valid_sha256(&reservation.observer_key_sha256)
            || reservation.observer_key_sha256 == key.sha256
            || reservation.issued_unix_ms == 0
            || reservation.issued_unix_ms >= reservation.deadline_unix_ms
        {
            return Err(
                "invalid signed frozen-stage reservation, identity or dispatch bound".into(),
            );
        }
        let config = native_json(&reservation.configuration.read(DOCUMENT_LIMIT)?)?;
        let build: Build = read_json(&reservation.locked_build.read(METADATA_LIMIT)?)?;
        if config["stage_uuid"] != reservation.stage_uuid
            || config["source_revision"] != reservation.source_revision
            || config["stage_kind"] != "development"
            || config.get("saved_origin").is_some()
            || config["native_frozen_collection"]["executable"] != json!(reservation.executable)
            || config["native_frozen_collection"]["executable_sha256"] != build.binary_sha256
        {
            return Err(
                "signed reservation differs from the native frozen development config".into(),
            );
        }
        custody::private_directory(&reservation.issuer_exchange)?;
        for path in config["directories"]
            .as_object()
            .ok_or("missing registered directories")?
            .values()
        {
            let path = Path::new(path.as_str().ok_or("malformed registered directory")?);
            custody::private_directory(path)?;
            if overlap(path, &reservation.checkout) || overlap(path, &reservation.issuer_exchange) {
                return Err("registered directories overlap source or issuer exchange".into());
            }
        }
        if overlap(&reservation.issuer_exchange, &reservation.checkout) {
            return Err("issuer exchange overlaps source".into());
        }
        let stage_root = PathBuf::from(text(&config["directories"], "stage_inventory")?)
            .join(&reservation.stage_uuid);
        let toolchain = build.toolchain(&reservation.checkout, &reservation.source_revision)?;
        let mut image = Image::open(&reservation.executable, &build)?;
        image.verify_pinned()?;
        let source = source::measure(&reservation.checkout, &reservation.source_revision).await?;
        Ok(Self {
            reservation,
            reservation_sha256: pin.sha256,
            key: key_bytes,
            key_sha256: key.sha256,
            config,
            build,
            image,
            stage_root,
            source,
            toolchain,
        })
    }

    fn root(&self, name: &str) -> Result<&Path> {
        Ok(Path::new(text(&self.config["directories"], name)?))
    }

    fn claim(&self) -> Result<Vec<u8>> {
        json_line(&json!({
            "schema":"slopsearx-o08-consumed-frozen-stage-reservation/1",
            "reservation_sha256":self.reservation_sha256,"issuer_key_sha256":self.key_sha256,
            "stage_uuid":self.reservation.stage_uuid,"source_revision":self.reservation.source_revision,
            "configuration_sha256":self.reservation.configuration.sha256,"request_cap":REQUEST_CAP,
        }))
    }

    fn claim_names(&self) -> Result<[String; 2]> {
        let reservation_identity =
            canonical_line(&json!([self.key_sha256, self.reservation.reservation_id]))?;
        Ok([
            format!(
                "o08-frozen-reservation-{}.json",
                digest(&reservation_identity)
            ),
            format!(
                "o08-frozen-stage-{}.json",
                digest(self.reservation.stage_uuid.as_bytes())
            ),
        ])
    }

    fn check_live_window(&self) -> Result<()> {
        if !(self.reservation.issued_unix_ms..self.reservation.deadline_unix_ms)
            .contains(&operation::now_ms()?)
        {
            return Err("frozen-stage reservation outside its dispatch window".into());
        }
        Ok(())
    }

    fn phase_approval(&self, index: usize, previous: Option<&str>) -> Result<(Approval, String)> {
        let phase = PHASES[index];
        let request = custody::read(
            &self
                .stage_root
                .join("authority-requests")
                .join(format!("{phase}.request.json")),
            Mode::Private,
            METADATA_LIMIT,
        )?;
        let value = native_json(&request)?;
        if !value["bindings"].is_object()
            || !request.ends_with(b"\n")
            || value
                != json!({
                    "schema":"coverage-native-operator-request/1","scope":phase,
                    "stage_uuid":self.reservation.stage_uuid,"source_revision":self.reservation.source_revision,
                    "config_sha256":self.reservation.configuration.sha256,"executable_sha256":self.build.binary_sha256,
                    "clock_sha256":self.reservation.stage_clock.sha256,"bindings":value["bindings"],
                })
        {
            return Err("invalid or substituted native authority request".into());
        }
        let directory = self.reservation.issuer_exchange.join(phase);
        let path = directory.join("approval.json");
        let raw = custody::read(&path, Mode::Private, METADATA_LIMIT)?;
        let response_pin = digest(&raw);
        let approval: Approval = signed(
            &Pin {
                path,
                sha256: response_pin.clone(),
            },
            &self.key,
        )?;
        if approval.schema != APPROVAL_SCHEMA
            || approval.decision != "allow"
            || approval.phase != phase
            || approval.stage_uuid != self.reservation.stage_uuid
            || approval.reservation_sha256 != self.reservation_sha256
            || approval.request_sha256 != digest(&request)
            || approval.previous_approval_sha256.as_deref() != previous
            || approval.artifacts.len() != AUTHORITY_FILES[index].len()
            || AUTHORITY_FILES[index].iter().any(|name| {
                !approval
                    .artifacts
                    .get(*name)
                    .is_some_and(|pin| valid_sha256(pin))
            })
        {
            return Err(
                "independent approval does not authorize this exact ordered phase and artifact set"
                    .into(),
            );
        }
        Ok((approval, response_pin))
    }

    fn response(&self, index: usize, approval: &Approval) -> Result<Vec<u8>> {
        if PHASES[index] == "reference-closure" {
            let root = self.root("lease_root")?;
            let name = format!(
                "o08-frozen-grader-{}-references.json",
                self.reservation.stage_uuid
            );
            match fs::symlink_metadata(root.join(&name)) {
                Ok(_) => {
                    let claim = native_json(&custody::read(
                        &root.join(&name),
                        Mode::Private,
                        METADATA_LIMIT,
                    )?)?;
                    let receipt = native_json(&custody::read(
                        &root.join(format!("{name}.sealed")),
                        Mode::Private,
                        METADATA_LIMIT,
                    )?)?;
                    if claim["subject_sha256"] != approval.request_sha256
                        || receipt["subject_sha256"] != approval.request_sha256
                        || receipt["grade_closure_sha256"]
                            != approval.artifacts["grade-closure-receipt.json"]
                    {
                        return Err(
                            "reference approval differs from the sealed grader handoff".into()
                        );
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return Err("cannot inspect frozen reference grader claim".into()),
            }
        }
        let pins = RESPONSE_FILES[index]
            .iter()
            .map(|name| (*name, &approval.artifacts[*name]))
            .collect::<BTreeMap<_, _>>();
        canonical_line(&json!({
            "schema":"coverage-native-operator-response/1","scope":PHASES[index],
            "stage_uuid":self.reservation.stage_uuid,"request_sha256":approval.request_sha256,"artifacts":pins,
        }))
    }

    async fn grader_batch(
        &self,
        grant_pin: Pin,
        output: &Path,
        mode: crate::evaluation::frozen_grader::BatchMode<'_>,
    ) -> Result<Vec<u8>> {
        use crate::evaluation::frozen_grader::{self, Authority, BatchMode, Grant};
        let grant: Grant = signed(&grant_pin, &self.key)?;
        let lease_root = self.root("lease_root")?;
        let claim = self.claim()?;
        for name in self.claim_names()? {
            custody::pinned(
                &lease_root.join(name),
                &digest(&claim),
                Mode::Private,
                METADATA_LIMIT,
            )?;
        }
        let subject_path = match grant.phase.as_str() {
            "references" => self
                .stage_root
                .join("authority-requests/reference-closure.request.json"),
            "answers" => self.root("answer_results")?.join(format!(
                "{}.answer-terminal-inventory.json",
                self.reservation.stage_uuid
            )),
            _ => return Err("unknown frozen grading phase".into()),
        };
        let subject = custody::read(&subject_path, Mode::Private, DOCUMENT_LIMIT)?;
        let document = native_json(&subject)?;
        let packet_stage = text(&self.config, "packet_stage_uuid")?;
        if document["stage_uuid"] != self.reservation.stage_uuid
            || document["source_revision"] != self.reservation.source_revision
            || (grant.phase == "references"
                && (document["scope"] != "reference-closure"
                    || document["config_sha256"] != self.reservation.configuration.sha256
                    || document["clock_sha256"] != self.reservation.stage_clock.sha256
                    || document["executable_sha256"] != self.build.binary_sha256
                    || document["bindings"]["packet_stage_uuid"] != packet_stage))
        {
            return Err("frozen grading subject differs from stage authority".into());
        }
        let (answer_material, approved_reference) = if grant.phase == "answers" {
            let selector_path = self
                .reservation
                .issuer_exchange
                .join("selector/approval.json");
            let selector = custody::read(&selector_path, Mode::Private, METADATA_LIMIT)?;
            let (approval, _) = self.phase_approval(6, Some(&digest(&selector)))?;
            let permit_pin = &approval.artifacts["permit.receipt"];
            let permit_raw = custody::pinned(
                &self
                    .reservation
                    .issuer_exchange
                    .join("answer-execution/permit.receipt"),
                permit_pin,
                Mode::Private,
                METADATA_LIMIT,
            )?;
            let permit = native_json(&permit_raw)?;
            let stage_claim = custody::pinned(
                &lease_root.join(format!(
                    "{}.answer-stage.claim.json",
                    self.reservation.stage_uuid
                )),
                text(&document, "stage_claim_sha256")?,
                Mode::Private,
                METADATA_LIMIT,
            )?;
            let stage_claim = native_json(&stage_claim)?;
            if document["permit_sha256"] != *permit_pin
                || document["answer_manifest_sha256"]
                    != permit["bindings"]["operation_manifest_sha256"]
                || stage_claim["permit_sha256"] != *permit_pin
                || stage_claim["operation_manifest_sha256"] != document["answer_manifest_sha256"]
            {
                return Err("frozen answer terminal does not match approved execution".into());
            }

            let request = self
                .stage_root
                .join("authority-requests/answer-execution.request.json");
            let request = native_json(&custody::pinned(
                &request,
                &approval.request_sha256,
                Mode::Private,
                METADATA_LIMIT,
            )?)?;
            let material = self
                .root("operator_handoff")?
                .join(&self.reservation.stage_uuid)
                .join("answer-execution/artifacts/permit/answer-task-material.bin");
            let raw = custody::pinned(
                &material,
                text(&request["bindings"], "answer_task_material_sha256")?,
                Mode::Private,
                30_000_000,
            )?;
            let capture = custody::read(
                &self
                    .reservation
                    .issuer_exchange
                    .join("source-capture/approval.json"),
                Mode::Private,
                METADATA_LIMIT,
            )?;
            let (reference, _) = self.phase_approval(3, Some(&digest(&capture)))?;
            (
                Some(native_json(&raw)?),
                Some(reference.artifacts["grade-closure-receipt.json"].clone()),
            )
        } else {
            (None, None)
        };
        if matches!(mode, BatchMode::Run) {
            self.check_live_window()?;
        }
        if !matches!(mode, BatchMode::Verify(_))
            && (overlap(output, &self.reservation.checkout) || overlap(output, lease_root))
        {
            return Err("grader outputs overlap source or durable authority".into());
        }
        frozen_grader::execute(
            grant,
            Authority {
                reservation: &self.reservation_sha256,
                subject: &digest(&subject),
                subject_document: &document,
                answer_material: answer_material.as_ref(),
                approved_reference: approved_reference.as_deref(),
                answer_root: if answer_material.is_some() {
                    Some(self.root("answer_results")?)
                } else {
                    None
                },
                source_stage: &self.reservation.stage_uuid,
                packet_stage,
                lease_root,
                namespace: &self.reservation.network_namespace,
                deadline_ms: self.reservation.deadline_unix_ms,
            },
            &grant_pin.sha256,
            output,
            mode,
        )
        .await
    }

    async fn run(&self, bundle: &Path) -> Result<Vec<u8>> {
        if overlap(bundle, &self.reservation.checkout)
            || overlap(bundle, &self.reservation.issuer_exchange)
            || self.config["directories"]
                .as_object()
                .unwrap()
                .values()
                .any(|directory| overlap(bundle, Path::new(directory.as_str().unwrap())))
        {
            return Err(
                "stage bundle overlaps registered source, runtime or authority custody".into(),
            );
        }
        loopback_namespace(&self.reservation.network_namespace)?;
        self.check_live_window()?;
        let clock = self.reservation.stage_clock.read(METADATA_LIMIT)?;
        let clock_guard = pinned_stage_clock(
            &clock,
            &self.reservation.stage_clock.sha256,
            self.reservation.deadline_unix_ms,
        )?;
        let ca = self.reservation.fixture_ca.read(METADATA_LIMIT)?;
        clock_guard.dispatch_remaining()?;
        self.image.verify_named_path()?;
        let claim = self.claim()?;
        for name in self.claim_names()? {
            custody::write_new(self.root("lease_root")?, &name, &claim).map_err(|error| {
                format!("frozen-stage reservation already consumed or not durable: {error}")
            })?;
        }
        custody::fresh_output(bundle)?;
        custody::write_new(bundle, "reservation-claim.json", &claim)?;
        let authority = bundle.join("authority");
        custody::fresh_output(&authority)?;
        custody::write_new(&authority, "clock.json", &clock)?;
        custody::write_new(&authority, "fixture-ca.pem", &ca)?;
        let control = canonical_line(&json!({
            "schema":"coverage-native-operator-control/1","stage_uuid":self.reservation.stage_uuid,
            "source_revision":self.reservation.source_revision,"config_sha256":self.reservation.configuration.sha256,
            "executable_sha256":self.build.binary_sha256,"clock_sha256":self.reservation.stage_clock.sha256,
        }))?;
        custody::write_new(&authority, "operator.json", &control)?;
        loopback_namespace(&self.reservation.network_namespace)?;
        self.image.verify_named_path()?;
        self.check_live_window()?;
        let started_unix_ms = operation::now_ms()?;
        let started = Instant::now();
        let remaining = self
            .reservation
            .deadline_unix_ms
            .checked_sub(started_unix_ms)
            .filter(|value| *value > 0)
            .ok_or("stage deadline reached before launch")?;
        let window = Duration::from_millis(remaining).min(PROCESS_LIMIT);
        let mut child = Command::new(&self.reservation.executable)
            .arg(OPERATION)
            .arg("--checkout")
            .arg(&self.reservation.checkout)
            .arg("--config")
            .arg(&self.reservation.configuration.path)
            .args(["--config-sha256", &self.reservation.configuration.sha256])
            .arg("--authority-directory")
            .arg(&authority)
            .args(["--authority-sha256", &digest(&control)])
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
            .map_err(|error| custody::io_at("frozen operator spawn failed", error))?;
        let mut approvals = Vec::<String>::new();
        let mut binary = String::new();
        let execution = timeout_at(tokio::time::Instant::from_std(started) + window, async {
            binary = self
                .image
                .verify_running(child.id().ok_or("operator PID unavailable")?)
                .await?;
            'phases: for index in [0, 1, 2, 3, 4, 6] {
                let phase = PHASES[index];
                let approval_path = self
                    .reservation
                    .issuer_exchange
                    .join(phase)
                    .join("approval.json");
                loop {
                    if child
                        .try_wait()
                        .map_err(|_| "cannot poll native operator")?
                        .is_some()
                    {
                        break 'phases;
                    }
                    match fs::symlink_metadata(&approval_path) {
                        Ok(_) => break,
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                            tokio::time::sleep(Duration::from_millis(25)).await
                        }
                        Err(_) => return Err("cannot inspect independent phase approval".into()),
                    }
                }
                let (approval, pin) =
                    self.phase_approval(index, approvals.last().map(String::as_str))?;
                self.check_live_window()?;
                clock_guard.dispatch_remaining()?;
                let directory = authority.join(phase);
                custody::fresh_output(&directory)?;
                for (name, expected) in &approval.artifacts {
                    let bytes = custody::pinned(
                        &self.reservation.issuer_exchange.join(phase).join(name),
                        expected,
                        Mode::Private,
                        DOCUMENT_LIMIT,
                    )?;
                    custody::write_new(&directory, name, &bytes)?;
                }
                let response = self.response(index, &approval)?;
                custody::write_new(&directory, "response.json", &response)?;
                // Charge the phase if publication fails after this durable intent.
                custody::write_new(
                    bundle,
                    &format!("{phase}.approval.sha256"),
                    format!("{pin}\n").as_bytes(),
                )?;
                approvals.push(pin);
                self.check_live_window()?;
                clock_guard.dispatch_remaining()?;
                custody::write_new(
                    &directory,
                    "response.sha256",
                    format!("{}\n", digest(&response)).as_bytes(),
                )?;
            }
            let mut raw = Vec::new();
            child
                .stdout
                .take()
                .ok_or("native stage stdout unavailable")?
                .take(DOCUMENT_LIMIT as u64 + 1)
                .read_to_end(&mut raw)
                .await
                .map_err(|_| "native stage terminal stdout unreadable")?;
            if raw.len() > DOCUMENT_LIMIT {
                return Err("native stage terminal exceeds byte limit".into());
            }
            let status = child
                .wait()
                .await
                .map_err(|_| "native stage child wait failed")?;
            Ok::<_, String>((raw, status.code()))
        })
        .await;
        let (terminal_sha256, exit_code, reaped, complete) = match execution {
            Ok(Ok((raw, exit))) if !raw.is_empty() && exit.is_some() => {
                custody::write_new(bundle, "operator-terminal.json", &raw)?;
                (Some(digest(&raw)), exit, true, true)
            }
            result => {
                let reason = match result {
                    Ok(Err(reason)) => reason,
                    Ok(Ok(_)) => "unsealed native operator terminal".into(),
                    Err(_) => "native stage timed out".into(),
                };
                let _ = child.start_kill();
                let reaped = matches!(
                    timeout(operation::REAP_TIMEOUT, child.wait()).await,
                    Ok(Ok(_))
                );
                custody::write_new(
                    bundle,
                    "unsealed-failure.json",
                    &json_line(&json!({"reason":reason,"reaped":reaped}))?,
                )?;
                (None, None, reaped, false)
            }
        };
        let observation = Observation {
            schema: OBSERVATION_SCHEMA.into(),
            operation: OPERATION.into(),
            reservation_sha256: self.reservation_sha256.clone(),
            claim_sha256: digest(&claim),
            executable_sha256: binary,
            image_custody: operation::IMAGE_CUSTODY.into(),
            terminal_sha256,
            approvals,
            started_unix_ms,
            finished_unix_ms: operation::now_ms()?,
            monotonic_elapsed_ms: started
                .elapsed()
                .as_millis()
                .try_into()
                .map_err(|_| "stage duration out of range")?,
            exit_code,
            reaped,
            complete,
        };
        let raw = json_line(&observation)?;
        custody::write_new(bundle, "observation.json", &raw)?;
        if !complete {
            return Err(
                "frozen operator consumed its reservation without sealed terminal evidence".into(),
            );
        }
        Ok(raw)
    }
}

pub(super) async fn dispatch(verb: &str, flags: &BTreeMap<&OsStr, &OsStr>) -> Result<Vec<u8>> {
    let get = |flag: &str| {
        flags
            .get(OsStr::new(flag))
            .copied()
            .ok_or("missing frozen-stage command flag")
    };
    let pin = |path: &str, digest: &str| -> Result<Pin> {
        let sha256 = get(digest)?
            .to_str()
            .filter(|pin| valid_sha256(pin))
            .ok_or("invalid evidence digest")?;
        Ok(Pin {
            path: PathBuf::from(get(path)?),
            sha256: sha256.into(),
        })
    };
    match (verb, flags.len()) {
        ("run-frozen-stage", 5)
        | ("verify-frozen-stage", 10)
        | ("run-frozen-grader", 7)
        | ("verify-frozen-grader", 8)
        | ("resume-frozen-grader", 7)
        | ("recover-frozen-grader", 9) => {}
        _ => return Err("unexpected frozen-stage arguments".into()),
    }
    let bundle = Path::new(get("--bundle")?);
    let context = Context::load(
        pin("--reservation", "--reservation-sha256")?,
        pin("--issuer-key", "--issuer-key-sha256")?,
    )
    .await?;
    if matches!(
        verb,
        "run-frozen-grader"
            | "verify-frozen-grader"
            | "recover-frozen-grader"
            | "resume-frozen-grader"
    ) {
        use crate::evaluation::frozen_grader::BatchMode;
        let digest = |flag| -> Result<&str> {
            get(flag)?
                .to_str()
                .filter(|pin| valid_sha256(pin))
                .ok_or_else(|| "invalid grader evidence pin".into())
        };
        let mode = match verb {
            "verify-frozen-grader" => BatchMode::Verify(digest("--results-sha256")?),
            "resume-frozen-grader" => BatchMode::Resume,
            "recover-frozen-grader" => BatchMode::Recover {
                completed: digest("--completed-sha256")?,
                terminal: digest("--terminal-sha256")?,
            },
            _ => BatchMode::Run,
        };
        context
            .grader_batch(pin("--grant", "--grant-sha256")?, bundle, mode)
            .await
    } else if verb == "verify-frozen-stage" {
        settlement::verify(
            &context,
            bundle,
            get("--observation-sha256")?
                .to_str()
                .ok_or("invalid observation pin")?,
            pin("--observer-key", "--observer-key-sha256")?,
            pin("--settlement", "--settlement-sha256")?,
        )
    } else {
        context.run(bundle).await
    }
}
