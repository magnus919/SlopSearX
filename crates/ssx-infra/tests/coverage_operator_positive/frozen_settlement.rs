//! Synthetic authority and independent wire observer for the measured operator.
use super::{
    acquisition_evidence::{clock_ms, native_headers},
    native_evaluation::{key, pin, signed},
    *,
};
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};

const EVIDENCE_BINARY: &str = env!("CARGO_BIN_EXE_ssx-coverage-evidence");

const FAILURE_RECEIPT: &str = "unsealed-failure.json";
const FAILURE_RECEIPT_LIMIT: u64 = 4096;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct UnsealedFailure {
    reason: String,
    reaped: bool,
}

fn read_unsealed_failure(bundle: &Path) -> Option<UnsealedFailure> {
    use std::io::Read as _;

    // This is a private fixture diagnostic, not a source of recovery authority.
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(bundle.join(FAILURE_RECEIPT))
        .ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.permissions().mode() & 0o7777 != 0o600 {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(FAILURE_RECEIPT_LIMIT + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > FAILURE_RECEIPT_LIMIT {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

pub(super) fn failure_message(bundle: &Path, context: &str) -> String {
    let (category, reaped) = match read_unsealed_failure(bundle) {
        Some(failure) => {
            let category = match failure.reason.as_str() {
                "native stage timed out" => "stage-timeout",
                "frozen-stage reservation outside its dispatch window"
                | "frozen collection dispatch window closed"
                | "frozen collection finalization window closed"
                | "frozen collection stage clock expired or inconsistent" => "stage-window",
                "frozen collection clock origin mismatch"
                | "frozen collection clock origin unavailable"
                | "frozen collection monotonic clock unavailable" => "stage-clock",
                "unsealed native operator terminal" => "unsealed-terminal",
                "cannot poll native operator" | "native stage child wait failed" => "child-wait",
                "native stage stdout unavailable"
                | "native stage terminal stdout unreadable"
                | "native stage terminal exceeds byte limit" => "terminal-output",
                "invalid or substituted native authority request"
                | "cannot inspect independent phase approval"
                | "independent approval does not authorize this exact ordered phase and artifact set"
                | "reference approval differs from the sealed grader handoff"
                | "cannot inspect frozen reference grader claim" => "phase-approval",
                "operator PID unavailable"
                | "operator process is not the launched child"
                | "operator executable inode or mount differs from the pinned image"
                | "running operator image measurement failed"
                | "running operator image digest differs from the pinned image" => "running-image",
                _ => "unknown",
            };
            (category, if failure.reaped { "true" } else { "false" })
        }
        None => ("unknown", "unknown"),
    };
    format!("{context}: frozen controller failure category={category} reaped={reaped}")
}

pub(super) fn check_failure_diagnostics() {
    let scratch = Scratch::new();
    fs::set_permissions(&scratch.0, fs::Permissions::from_mode(0o700)).unwrap();
    let receipt = scratch.0.join(FAILURE_RECEIPT);
    let waiting = "no reference-closure request";
    let terminal = "synthetic answer execution failed";
    let unavailable =
        "no reference-closure request: frozen controller failure category=unknown reaped=unknown";
    assert_eq!(failure_message(&scratch.0, waiting), unavailable);

    for (bytes, expected) in [
        (
            br#"{"reason":"native stage timed out","reaped":true}"#.as_slice(),
            "synthetic answer execution failed: frozen controller failure category=stage-timeout reaped=true",
        ),
        (
            br#"{"reason":"unsealed native operator terminal","reaped":false}"#.as_slice(),
            "synthetic answer execution failed: frozen controller failure category=unsealed-terminal reaped=false",
        ),
        (
            br#"{"reason":"native stage timed out: /private/detail\ncredential=do-not-print","reaped":true}"#
                .as_slice(),
            "synthetic answer execution failed: frozen controller failure category=unknown reaped=true",
        ),
    ] {
        write_private(&receipt, bytes);
        assert_eq!(failure_message(&scratch.0, terminal), expected);
        assert_eq!(fs::read(&receipt).unwrap(), bytes);
        fs::remove_file(&receipt).unwrap();
    }

    for bytes in [
        br#"{"reason":"native stage timed out","reaped":"true"}"#.to_vec(),
        [
            br#"{"reason":"native stage timed out","reaped":true}"#.as_slice(),
            &vec![b' '; FAILURE_RECEIPT_LIMIT as usize],
        ]
        .concat(),
    ] {
        write_private(&receipt, &bytes);
        assert_eq!(failure_message(&scratch.0, waiting), unavailable);
        fs::remove_file(&receipt).unwrap();
    }
    let other = scratch.0.join("other.json");
    write_private(
        &other,
        br#"{"reason":"native stage timed out","reaped":true}"#,
    );
    std::os::unix::fs::symlink(&other, &receipt).unwrap();
    assert_eq!(failure_message(&scratch.0, waiting), unavailable);
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Case {
    Complete,
    Grader,
    HealthFailure,
    HealthNoAck,
}

impl Case {
    pub(super) fn complete(self) -> bool {
        matches!(self, Self::Complete | Self::Grader)
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Complete => "complete",
            Self::Grader => "grader",
            Self::HealthFailure => "health-failure",
            Self::HealthNoAck => "health-no-ack",
        }
    }
}

pub(super) struct Controller {
    pub(super) case: Case,
    issuer: Ed25519KeyPair,
    observer: Ed25519KeyPair,
    issuer_pin: Value,
    observer_pin: Value,
    reservation: Value,
    previous: Option<String>,
    pub(super) bundle: PathBuf,
}

fn add_pin(command: &mut Command, flag: &str, data: &Value) {
    command
        .arg(format!("--{flag}"))
        .arg(data["path"].as_str().unwrap())
        .arg(format!("--{flag}-sha256"))
        .arg(data["sha256"].as_str().unwrap());
}

impl Controller {
    pub(super) fn issue(
        case: Case,
        scratch: &Path,
        config: &Value,
        config_path: &Path,
        checkout: &Path,
        exchange: &Path,
        wire: &Path,
    ) -> Self {
        let directory = scratch.join("stage-issuer");
        private_tree(&directory);
        let issuer = key();
        let observer = key();
        let issuer_path = directory.join("issuer.bin");
        let observer_path = directory.join("observer.bin");
        write_private(&issuer_path, issuer.public_key().as_ref());
        write_private(&observer_path, observer.public_key().as_ref());
        let issuer_pin = pin(&issuer_path);
        let observer_pin = pin(&observer_path);
        let stage_uuid = &config["stage_uuid"];
        let clock_path = exchange.join("clock.json");
        let clock = fs::read(&clock_path).unwrap();
        let build = PathBuf::from(std::env::var_os("SSX_O08_LOCKED_BUILD").unwrap());
        let reservation = signed(
            &directory,
            "reservation.json",
            &issuer,
            &json!({
                "schema":"slopsearx-o08-frozen-stage-reservation/1","operation":"run-registered-stage",
                "provider_class":"synthetic-loopback","issuer":"independent-synthetic-stage-issuer",
                "reservation_id":format!("frozen-{}",stage_uuid.as_str().unwrap()),
                "plan_id":"O08-FROZEN-STAGE","run_id":stage_uuid,"stage_uuid":stage_uuid,
                "source_revision":config["source_revision"],"checkout":checkout,"executable":BINARY,
                "configuration":pin(config_path),"locked_build":pin(&build),"stage_clock":pin(&clock_path),
                "fixture_ca":pin(&wire.join("ca.pem")),"issuer_exchange":exchange,"observer_key_sha256":observer_pin["sha256"],
                "issued_unix_ms":clock_ms(&clock,"stage_started_utc"),"deadline_unix_ms":clock_ms(&clock,"stage_deadline_utc"),
                "network_namespace":fs::read_link("/proc/self/ns/net").unwrap(),
                "request_caps":[53,641,39,18],"max_cost_microusd":0,
            }),
        );
        Self {
            case,
            issuer,
            observer,
            issuer_pin,
            observer_pin,
            reservation,
            previous: None,
            bundle: scratch.join("accounted-stage"),
        }
    }

    fn base_command(&self, verb: &str, bundle: &Path) -> Command {
        let mut command = Command::new(EVIDENCE_BINARY);
        command
            .env_clear()
            .env("PATH", "/no-python-no-user-tools")
            .arg(verb)
            .arg("--bundle")
            .arg(bundle);
        add_pin(&mut command, "reservation", &self.reservation);
        add_pin(&mut command, "issuer-key", &self.issuer_pin);
        command
    }

    pub(super) fn command(&self) -> Command {
        self.base_command("run-frozen-stage", &self.bundle)
    }

    pub(super) fn authorize_grader(&self, dir: &Path, pathname: &str, mut payload: Value) -> Value {
        payload["reservation_sha256"] = self.reservation["sha256"].clone();
        signed(dir, pathname, &self.issuer, &payload)
    }

    pub(super) fn grader_command(
        &self,
        output: &Path,
        grant: &Value,
        receipt: Option<&str>,
    ) -> Command {
        let verb = if receipt.is_some() {
            "verify-frozen-grader"
        } else {
            "run-frozen-grader"
        };
        let mut command = self.base_command(verb, output);
        add_pin(&mut command, "grant", grant);
        if let Some(pin) = receipt {
            command.args(["--results-sha256", pin]);
        }
        command
    }

    pub(super) fn resume_grader_command(&self, output: &Path, grant: &Value) -> Command {
        let mut command = self.base_command("resume-frozen-grader", output);
        add_pin(&mut command, "grant", grant);
        command
    }

    pub(super) fn recover_grader_command(
        &self,
        output: &Path,
        grant: &Value,
        completed: &str,
        terminal: &str,
    ) -> Command {
        let mut command = self.base_command("recover-frozen-grader", output);
        add_pin(&mut command, "grant", grant);
        command.args([
            "--completed-sha256",
            completed,
            "--terminal-sha256",
            terminal,
        ]);
        command
    }

    pub(super) fn approve(
        &mut self,
        directory: &Path,
        phase: &str,
        stage: &str,
        request: &[u8],
        mut artifacts: BTreeMap<&str, String>,
    ) {
        let extras: &[&str] = match phase {
            "acquisition" => &[
                "acquisition-manifest.json",
                "acquisition-plan.json",
                "clock.json",
                "permit.json",
            ],
            "source-capture" => &["clock.json", "permit.json"],
            _ => &[],
        };
        for &name in extras {
            let raw = fs::read(directory.join(name)).unwrap();
            assert!(artifacts.insert(name, sha256(&raw)).is_none());
        }
        let approval = signed(
            directory,
            "approval.pending",
            &self.issuer,
            &json!({
                "schema":"slopsearx-o08-frozen-phase-approval/1","decision":"allow",
                "reservation_sha256":self.reservation["sha256"],"stage_uuid":stage,
                "phase":phase,"request_sha256":sha256(request),
                "previous_approval_sha256":self.previous,"artifacts":artifacts,
            }),
        );
        self.previous = Some(approval["sha256"].as_str().unwrap().into());
        fs::rename(
            directory.join("approval.pending"),
            directory.join("approval.json"),
        )
        .unwrap();
    }

    fn verify(&self, settlement: &Value, observation_sha256: &str) -> Command {
        let mut command = self.base_command("verify-frozen-stage", &self.bundle);
        command.args(["--observation-sha256", observation_sha256]);
        add_pin(&mut command, "observer-key", &self.observer_pin);
        add_pin(&mut command, "settlement", settlement);
        command
    }

    fn settle(
        &self,
        directory: &Path,
        name: &str,
        issuer: &custodian::FixtureCustodian,
        wire: &[Value],
        observation: &str,
    ) -> Value {
        let wire_path = directory.join(format!("{name}-wire.json"));
        write_private(&wire_path, &canonical(&json!(wire)));
        signed(
            directory,
            &format!("{name}-settlement.json"),
            &self.observer,
            &json!({
                "schema":"slopsearx-o08-frozen-stage-settlement/1",
                "reservation_sha256":self.reservation["sha256"],"observation_sha256":observation,
                "stage_uuid":issuer.stage(),"source_revision":issuer.config["source_revision"],
                "wire":pin(&wire_path),"synthetic_nonbillable":true,
                "settled_unix_ms":u64::try_from(time::OffsetDateTime::now_utc().unix_timestamp_nanos()/1_000_000).unwrap(),
            }),
        )
    }

    pub(super) fn check(
        &self,
        issuer: &custodian::FixtureCustodian,
        observation_path: &Path,
        scenarios: &[Value],
    ) {
        let root = PathBuf::from(std::env::var_os("SSX_O07_EVIDENCE").unwrap())
            .join("O08-frozen-settlement");
        if !root.exists() {
            private_tree(&root);
        }
        let retained = if self.case == Case::Complete {
            root
        } else {
            let directory = root.join(self.case.name());
            private_tree(&directory);
            directory
        };
        for (name, pin) in [
            ("issuer.bin", &self.issuer_pin),
            ("observer.bin", &self.observer_pin),
            ("reservation.json", &self.reservation),
        ] {
            write_private(
                &retained.join(name),
                &fs::read(pin["path"].as_str().unwrap()).unwrap(),
            );
        }
        for phase in issuer
            .scopes()
            .iter()
            .take(if self.case.complete() { 6 } else { 3 })
        {
            let location = issuer.root.join(phase).join("approval.json");
            write_private(
                &retained.join(format!("{phase}-approval.json")),
                &fs::read(location).unwrap(),
            );
        }
        write_private(
            &retained.join("reservation-claim.json"),
            &fs::read(self.bundle.join("reservation-claim.json")).unwrap(),
        );
        let observation = fs::read(observation_path).unwrap();
        assert_eq!(
            observation,
            fs::read(self.bundle.join("observation.json")).unwrap()
        );
        let observation_pin = write_private(&retained.join("observation.json"), &observation);
        let observed_wire = fs::read_to_string(issuer.wire.join("wire.jsonl")).unwrap();
        let wire = observed_wire
            .lines()
            .map(|line| {
                let row: Value = serde_json::from_str(line).unwrap();
                let (id, request) = if row["phase"] == "acquisition" {
                    acquisition_commitment(&row, scenarios)
                } else {
                    (
                        row["id"].as_str().unwrap().to_owned(),
                        row["request_sha256"].as_str().unwrap().to_owned(),
                    )
                };
                json!({"phase":row["phase"],"id":id,"request_sha256":request,
                "response_status":row["response_status"],"response_sha256":row["response_sha256"]})
            })
            .collect::<Vec<_>>();
        let settlement = self.settle(&retained, "complete", issuer, &wire, &observation_pin);
        let report = accepted_process(
            &mut self.verify(&settlement, &observation_pin),
            "settle actual frozen stage",
        );
        write_private(&retained.join("verified.json"), &canonical(&report));
        assert_eq!(report["requests"]["reserved"], 751);
        assert_eq!(report["requests"]["dispatched"], wire.len());
        assert_eq!(report["requests"]["released"], 751 - wire.len());
        assert_eq!(report["production_authority"], false);
        if !self.case.complete() {
            assert_eq!(wire.last().unwrap()["phase"], "capture");
            assert_eq!(wire.last().unwrap()["id"], "health");
            let known_failure = self.case == Case::HealthFailure;
            let unresolved = usize::from(!known_failure);
            let outcome = if known_failure {
                "failure"
            } else {
                "outcome_unknown"
            };
            assert_eq!(report["outcome"], outcome);
            assert_eq!(report["qualification"]["outcome"], outcome);
            assert_eq!(report["requests"]["settled"], wire.len() - unresolved);
            assert_eq!(report["requests"]["unresolved"], unresolved);
            assert_eq!(
                report["failures"].as_array().unwrap().len(),
                usize::from(known_failure)
            );
            if known_failure {
                assert_eq!(report["failures"][0]["http_status"], 503);
                assert_eq!(report["actual_cost"]["status"], "known");
            } else {
                assert_eq!(report["actual_cost"]["status"], "unknown");
            }
            assert_eq!(
                fs::read(issuer.wire.join("wire.jsonl")).unwrap(),
                observed_wire.as_bytes()
            );
            return;
        }
        assert_eq!(report["outcome"], "accepted");
        assert_eq!(report["runtime_outcome"], "accepted");
        assert_eq!(report["requests"]["settled"], wire.len());
        assert_eq!(report["requests"]["unresolved"], 0);
        assert_eq!(
            report["actual_cost"],
            json!({"status":"known","microusd":0})
        );
        assert_eq!(report["production_authority"], false);
        let replay_dir = self.bundle.with_file_name("replayed-bundle");
        let replay = self
            .base_command("run-frozen-stage", &replay_dir)
            .output()
            .unwrap();
        assert!(!replay.status.success());
        assert!(String::from_utf8_lossy(&replay.stderr).contains("reservation already consumed"));
        assert!(!replay_dir.exists());

        let mut changed = wire.clone();
        changed[0]["request_sha256"] = json!("f".repeat(64));
        self.refuse(
            &retained,
            "changed-request",
            issuer,
            &changed,
            &observation_pin,
            "peer request differs",
        );
        changed = wire.clone();
        changed.last_mut().unwrap()["id"] = json!("unrecognized-answer");
        self.refuse(
            &retained,
            "unknown-wire",
            issuer,
            &changed,
            &observation_pin,
            "missing from independent",
        );
        changed = wire.clone();
        let end = changed.len();
        changed.swap(end - 1, end - 2);
        self.refuse(
            &retained,
            "reordered-wire",
            issuer,
            &changed,
            &observation_pin,
            "missing from independent",
        );
        let terminal = self.bundle.join("operator-terminal.json");
        let interrupted = self.bundle.join("operator-terminal.interrupted");
        fs::rename(&terminal, &interrupted).unwrap();
        let missing = self.verify(&settlement, &observation_pin).output().unwrap();
        fs::rename(&interrupted, &terminal).unwrap();
        assert!(!missing.status.success());
        let wire_after = fs::read(issuer.wire.join("wire.jsonl")).unwrap();
        assert_eq!(wire_after, observed_wire.as_bytes());
        write_private(
            &retained.join("proof.json"),
            &canonical(&json!({
                "schema":"slopsearx-o08-frozen-settlement-proof/1","status":"passed",
                "source_revision":issuer.config["source_revision"],"binary_sha256":issuer.executable_pin,
                "one_shot_replay_refused":true,"substituted_request_refused":true,
                "unknown_wire_refused":true,"reordered_wire_refused":true,"missing_terminal_refused":true,
                "wire_before_sha256":sha256(observed_wire.as_bytes()),"wire_after_sha256":sha256(&wire_after),
                "verified_sha256":sha256(&canonical(&report)),"request_count":wire.len(),
                "authority_created":false,"production_authority":false,
            })),
        );
    }

    fn refuse(
        &self,
        root: &Path,
        label: &str,
        issuer: &custodian::FixtureCustodian,
        wire: &[Value],
        observation: &str,
        error: &str,
    ) {
        let settlement = self.settle(root, label, issuer, wire, observation);
        let failure = self.verify(&settlement, observation).output().unwrap();
        assert!(!failure.status.success());
        let stderr = String::from_utf8_lossy(&failure.stderr);
        assert!(stderr.contains(error), "{stderr}");
    }
}

fn acquisition_commitment(row: &Value, scenarios: &[Value]) -> (String, String) {
    let id = row["id"].as_str().unwrap();
    let scenario = scenarios
        .iter()
        .find(|scenario| scenario["scenario_id"] == id)
        .unwrap();
    let observed = row["request_url"].as_str().unwrap();
    let actual_url = url::Url::parse(observed).unwrap();
    let expected_url = url::Url::parse(scenario["request"]["url"].as_str().unwrap()).unwrap();
    assert_eq!(actual_url.origin(), expected_url.origin());
    assert_eq!(actual_url.path(), expected_url.path());
    let query_terms = |url: &url::Url| {
        let mut terms = url.query_pairs().into_owned().collect::<Vec<_>>();
        terms.sort_unstable();
        terms
    };
    assert_eq!(query_terms(&actual_url), query_terms(&expected_url));
    assert_eq!(row["request_sha256"], sha256(observed.as_bytes()));
    assert_eq!(row["request_method"], "GET");
    assert_eq!(row["request_body_sha256"], sha256(b""));
    let observed_headers = row["request_headers"].as_array().unwrap();
    let mut headers = reqwest::header::HeaderMap::new();
    let engine = scenario["engine"].as_str().unwrap();
    for (name, value) in native_headers(engine) {
        assert_eq!(
            observed_headers
                .iter()
                .filter(|row| row[0] == name && row[1] == value)
                .count(),
            1
        );
        headers.append(
            reqwest::header::HeaderName::from_static(name),
            reqwest::header::HeaderValue::from_static(value),
        );
    }
    let mut material = b"GET\0".to_vec();
    material.extend_from_slice(observed.as_bytes());
    material.push(0);
    for (index, (name, value)) in headers.iter().enumerate() {
        if index > 0 {
            material.push(b'\n');
        }
        material.extend_from_slice(name.as_str().as_bytes());
        material.push(b':');
        material.extend_from_slice(value.as_bytes());
    }
    material.push(0);
    let request = sha256(&material);
    let operation = id
        .strip_suffix("-wikipedia-search")
        .or_else(|| id.strip_suffix("-wikipedia-details"))
        .or_else(|| id.strip_suffix(&format!("-{engine}")))
        .expect("peer scenario names an independently scheduled operation");
    (format!("{operation}/{engine}/{request}"), request)
}
