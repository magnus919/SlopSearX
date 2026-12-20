//! Independent, synthetic issuer and peer-settlement checks for real O07 acquisition.
use super::*;
use aws_lc_rs::{
    rand::SystemRandom,
    signature::{Ed25519KeyPair, KeyPair},
};
use std::process::Output;

const EVIDENCE_BINARY: &str = env!("CARGO_BIN_EXE_ssx-coverage-evidence");
const REQUEST_LIMIT: u64 = 53;

pub(super) fn native_headers(engine: &str) -> Vec<(&'static str, &'static str)> {
    let mut headers = match engine {
        "github" => vec![
            ("user-agent", "SlopSearX/0.1.0"),
            ("accept", "application/vnd.github.v3+json"),
        ],
        "wikipedia" => vec![(
            "user-agent",
            "SlopSearX/0.1.0 (https://github.com/magnus919/SlopSearX; meta search engine; agent-native)",
        )],
        "arxiv" => vec![
            (
                "user-agent",
                "SlopSearX/0.1.0 (meta search engine; agent-native)",
            ),
            ("accept", "application/atom+xml"),
        ],
        "openalex" => vec![("user-agent", ssx_infra::http::DEFAULT_USER_AGENT)],
        _ => panic!("unregistered synthetic engine"),
    };
    headers.push(("accept-encoding", "gzip, deflate"));
    headers
}

pub(super) struct Inputs<'a> {
    pub(super) scratch: &'a Path,
    pub(super) config_path: &'a Path,
    pub(super) config: &'a Value,
    pub(super) checkout: &'a Path,
    pub(super) manifest: &'a Value,
    pub(super) manifest_pin: &'a str,
    pub(super) plan_pin: &'a str,
    pub(super) operations: &'a [Value],
    pub(super) scenarios: &'a [Value],
    pub(super) ca: PathBuf,
}

fn line(document: &Value) -> Vec<u8> {
    let mut raw = canonical(document);
    raw.push(b'\n');
    raw
}

fn sign(key: &Ed25519KeyPair, document: &Value) -> Vec<u8> {
    let raw = line(document);
    let signature = key.sign(&raw);
    line(&json!({
        "schema":"slopsearx-o08-signed-document/1",
        "payload":base64::Engine::encode(&STANDARD, raw),"signature":base64::Engine::encode(&STANDARD, signature.as_ref()),
    }))
}

pub(super) fn clock_ms(raw: &[u8], field: &str) -> u64 {
    use time::{OffsetDateTime, format_description::well_known::Rfc3339};
    let clock: Value = serde_json::from_slice(raw).unwrap();
    (OffsetDateTime::parse(clock[field].as_str().unwrap(), &Rfc3339)
        .unwrap()
        .unix_timestamp_nanos()
        / 1_000_000)
        .try_into()
        .unwrap()
}

fn refusal(output: Output, text: &str) {
    assert!(!output.status.success() && output.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(text),
        "{output:?}"
    );
}

pub(super) struct Fixture {
    directory: PathBuf,
    bundle: PathBuf,
    reservation: PathBuf,
    reservation_pin: String,
    grant: Value,
    public_key: PathBuf,
    public_key_pin: String,
    key: Ed25519KeyPair,
    permission_readback: Value,
}

impl Fixture {
    pub(super) fn issue(inputs: Inputs<'_>) -> Self {
        assert_private_network();
        let Inputs {
            scratch,
            config_path,
            config,
            checkout,
            manifest,
            manifest_pin,
            plan_pin,
            operations,
            scenarios,
            ca,
        } = inputs;
        let directory = scratch.join("o08-issuer");
        private_tree(&directory);
        let issuer_pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        let key = Ed25519KeyPair::from_pkcs8(issuer_pkcs8.as_ref()).unwrap();
        let public_key = directory.join("issuer-key.bin");
        let public_key_pin = write_private(&public_key, key.public_key().as_ref());
        let stage_uuid = config["stage_uuid"].as_str().unwrap();
        let raw_clock = stage_clock();
        let clock = directory.join("clock.json");
        let clock_pin = write_private(&clock, &raw_clock);
        let locked_build = PathBuf::from(std::env::var_os("SSX_O08_LOCKED_BUILD").unwrap());
        let build_pin = sha256(&fs::read(&locked_build).unwrap());
        let executable_pin = sha256(&fs::read(BINARY).unwrap());
        let config_pin = sha256(&fs::read(config_path).unwrap());
        let bindings = json!({
            "stage_uuid":stage_uuid,"source_revision":config["source_revision"],
            "source_closure_sha256":manifest["source_closure_sha256"],"protocol_sha256":manifest["protocol_sha256"],
            "cohorts_sha256":manifest["cohorts_sha256"],"input_manifest_sha256":manifest["input_manifest_sha256"],
            "acquisition_plan_sha256":plan_pin,"stage_manifest_sha256":manifest_pin,
        });
        let permit = directory.join("permit.json");
        let permit_pin = write_private(
            &permit,
            &canonical(&json!({
                "schema":"coverage-operator-authority-receipt/1","scope":"source-acquisition",
                "decision":"allow","bindings":bindings,
            })),
        );
        let request = directory.join("request.json");
        let request_pin = write_private(
            &request,
            &line(&json!({
                "schema":"coverage-native-operator-request/1","scope":"acquisition",
                "stage_uuid":stage_uuid,"source_revision":config["source_revision"],"config_sha256":config_pin,
                "executable_sha256":executable_pin,"clock_sha256":clock_pin,
                "bindings":{"pool_input_mode":"live-acquisition/1","permit_bindings":bindings},
            })),
        );
        let wire_plan = directory.join("wire-plan.json");
        let wire_plan_pin = write_private(
            &wire_plan,
            &line(&json!({
                "schema":"slopsearx-o08-acquisition-wire-plan/1",
                "operations":operations.iter().map(|operation| &operation["operation_id"]).collect::<Vec<_>>(),
                "requests":scenarios.iter().map(|scenario| {
                    let id = scenario["scenario_id"].as_str().unwrap();
                    let operation = operations.iter().find(|operation| {
                        id.strip_prefix(operation["operation_id"].as_str().unwrap()).is_some_and(|tail| tail.starts_with('-'))
                    }).unwrap();
                    json!({"id":id,"operation_id":operation["operation_id"],"engine":scenario["engine"],
                        "url":scenario["request"]["url"],"native_headers":native_headers(scenario["engine"].as_str().unwrap())})
                }).collect::<Vec<_>>(),
            })),
        );
        let grant = json!({
            "schema":"slopsearx-o08-acquisition-reservation/1","operation":"run-registered-live-acquisition",
            "execution_profile":"coverage-acquisition-profile/1","provider_class":"synthetic-loopback",
            "issuer":"independent-synthetic-o08-issuer","reservation_id":format!("{stage_uuid}-acquisition"),
            "plan_id":"O08-ACQUISITION-FIXTURE","run_id":stage_uuid,
            "source_revision":config["source_revision"],"checkout":checkout,"executable":BINARY,
            "config":{"path":config_path,"sha256":config_pin},
            "locked_build":{"path":locked_build,"sha256":build_pin},
            "stage_clock":{"path":clock,"sha256":clock_pin},
            "fixture_ca":{"path":ca,"sha256":sha256(&fs::read(&ca).unwrap())},
            "acquisition_request":{"path":request,"sha256":request_pin},
            "permit":{"path":permit,"sha256":permit_pin},
            "wire_plan":{"path":wire_plan,"sha256":wire_plan_pin},
            "max_requests":REQUEST_LIMIT,"max_cost_microusd":0,
            "issued_unix_ms":clock_ms(&raw_clock, "stage_started_utc"),
            "deadline_unix_ms":clock_ms(&raw_clock, "stage_deadline_utc"),
            "network_namespace":fs::read_link("/proc/self/ns/net").unwrap(),
        });
        let reservation = directory.join("reservation.json");
        let reservation_pin = write_private(&reservation, &sign(&key, &grant));
        let mut fixture = Self {
            directory,
            bundle: scratch.join("accounted-acquisition"),
            reservation,
            reservation_pin,
            grant: grant.clone(),
            public_key,
            public_key_pin,
            key,
            permission_readback: Value::Null,
        };
        let mut expired = grant.clone();
        expired["issued_unix_ms"] = json!(1);
        expired["deadline_unix_ms"] = json!(2);
        let mut small = grant.clone();
        small["max_requests"] = json!(REQUEST_LIMIT - 1);
        let mut denied = grant;
        denied["permit"]["sha256"] = json!("0".repeat(64));
        let mut unsigned: Value = serde_json::from_slice(&sign(&fixture.key, &denied)).unwrap();
        unsigned["signature"] = json!(base64::Engine::encode(&STANDARD, [0; 64]));
        for (name, raw, expected) in [
            (
                "expired",
                sign(&fixture.key, &expired),
                "not currently valid",
            ),
            (
                "smaller-than-native-limit",
                sign(&fixture.key, &small),
                "unsupported request/cost cap",
            ),
            (
                "changed-permit",
                sign(&fixture.key, &denied),
                "evidence digest mismatch",
            ),
            (
                "invalid-signature",
                line(&unsigned),
                "document signature invalid",
            ),
        ] {
            let path = fixture.directory.join(format!("{name}-reservation.json"));
            let pin = write_private(&path, &raw);
            let output = fixture
                .command_at("run-acquisition", &path, &pin, &fixture.bundle)
                .output()
                .unwrap();
            refusal(output, expected);
            assert!(!fixture.bundle.exists());
        }
        let forbidden = fixture.directory.join("forbidden-reservation.json");
        let reservation_raw = fs::read(&fixture.reservation).unwrap();
        let forbidden_pin = write_private(&forbidden, &reservation_raw);
        let file = fs::OpenOptions::new().write(true).open(&forbidden).unwrap();
        let requested = 0o4600;
        let configured = file
            .set_permissions(fs::Permissions::from_mode(requested))
            .is_ok();
        let path_mode = fs::symlink_metadata(&forbidden)
            .unwrap()
            .permissions()
            .mode()
            & 0o7777;
        let fd_mode = file.metadata().unwrap().permissions().mode() & 0o7777;
        let result = if configured && path_mode == requested && fd_mode == requested {
            refusal(
                fixture
                    .command_at(
                        "run-acquisition",
                        &forbidden,
                        &forbidden_pin,
                        &fixture.bundle,
                    )
                    .output()
                    .unwrap(),
                "file ownership, mode, kind, or size invalid",
            );
            "rejected"
        } else {
            "setup_inconclusive"
        };
        drop(file);
        fs::remove_file(forbidden).unwrap();
        fixture.permission_readback =
            json!({"requested":requested,"path_mode":path_mode,"fd_mode":fd_mode,"result":result});
        assert!(!fixture.bundle.exists());
        let leases = Path::new(config["directories"]["lease_root"].as_str().unwrap());
        assert_eq!(fs::read_dir(leases).unwrap().count(), 0);
        fixture
    }

    fn command_at(&self, verb: &str, reservation: &Path, pin: &str, bundle: &Path) -> Command {
        let mut child = Command::new(EVIDENCE_BINARY);
        child
            .env_clear()
            .arg(verb)
            .arg("--reservation")
            .arg(reservation)
            .args(["--reservation-sha256", pin])
            .arg("--issuer-key")
            .arg(&self.public_key)
            .args(["--issuer-key-sha256", &self.public_key_pin])
            .arg("--bundle")
            .arg(bundle);
        child
    }

    pub(super) fn command(&self) -> Command {
        self.command_at(
            "run-acquisition",
            &self.reservation,
            &self.reservation_pin,
            &self.bundle,
        )
    }

    pub(super) fn output(&self) -> PathBuf {
        self.bundle.join("operator-output")
    }

    pub(super) fn check(
        &self,
        evidence: &Path,
        stage_root: &Path,
        wire: &Path,
        lease: &Path,
        expected: &str,
    ) {
        let stored = evidence.join("O08-acquisition");
        private_tree(&stored);
        let replay_bundle = self.bundle.with_file_name("must-not-replay");
        refusal(
            self.command_at(
                "run-acquisition",
                &self.reservation,
                &self.reservation_pin,
                &replay_bundle,
            )
            .output()
            .unwrap(),
            "reservation already used",
        );
        assert!(!replay_bundle.exists());
        let mut renewed = self.grant.clone();
        renewed["reservation_id"] = json!("different-reservation-same-stage");
        let renewed_path = stored.join("same-stage-reservation.json");
        let renewed_pin = write_private(&renewed_path, &sign(&self.key, &renewed));
        refusal(
            self.command_at(
                "run-acquisition",
                &renewed_path,
                &renewed_pin,
                &replay_bundle,
            )
            .output()
            .unwrap(),
            "registered acquisition stage already consumed",
        );
        assert!(!replay_bundle.exists());

        let observation = self.bundle.join("observation.json");
        let observation_pin = sha256(&fs::read(&observation).unwrap());
        let ledger = stage_root.join("acquisition/request-ledger-index.json");
        let wire_pin = sha256(&fs::read(wire).unwrap());
        let terminal = json_at(&self.bundle.join("operator-terminal.json"));
        let settled_ms = u64::try_from(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis(),
        )
        .unwrap();
        let mut settlement = json!({
            "schema":"slopsearx-o08-acquisition-settlement/1","reservation_sha256":self.reservation_pin,
            "observation_sha256":observation_pin,"settled_unix_ms":settled_ms,"stage_uuid":terminal["stage_uuid"],
            "request_ledger_sha256":sha256(&fs::read(&ledger).unwrap()),
            "wire":{"path":wire,"sha256":wire_pin},"cost":"synthetic_non_billable",
        });
        let invoke = |path: &Path, pin: &str, observation_pin: &str| {
            self.command_at(
                "verify-acquisition",
                &self.reservation,
                &self.reservation_pin,
                &self.bundle,
            )
            .args(["--observation-sha256", observation_pin])
            .arg("--settlement")
            .arg(path)
            .args(["--settlement-sha256", pin])
            .output()
            .unwrap()
        };
        let settlement_path = stored.join("settlement.json");
        let pin = write_private(&settlement_path, &sign(&self.key, &settlement));
        let verified = invoke(&settlement_path, &pin, &observation_pin);
        assert!(
            verified.status.success(),
            "{}",
            String::from_utf8_lossy(&verified.stderr)
        );
        let receipt: Value = serde_json::from_slice(&verified.stdout).unwrap();
        assert_eq!(receipt["runtime"]["outcome"], expected);
        assert_eq!(receipt["qualification"]["outcome"], expected);
        assert!(
            receipt["qualification"]["decision_timestamp_unix_ms"]
                .as_u64()
                .unwrap()
                >= settled_ms
        );

        assert_eq!(receipt["issuer_authenticated"], true);
        assert_eq!(receipt["production_authority"], false);
        assert_eq!(receipt["wire_sha256"], wire_pin);
        assert_eq!(
            receipt["runtime"]["binary"]["sha256"],
            terminal["executable_sha256"]
        );
        assert_eq!(
            receipt["runtime"]["source"]["git_commit"],
            terminal["source_revision"]
        );
        let accounting = &receipt["runtime"]["accounting"];
        let dispatched = terminal["physical_search_requests"].as_u64().unwrap();
        assert_eq!(accounting["requests_reserved"], REQUEST_LIMIT);
        assert_eq!(accounting["requests_dispatched"], dispatched);
        assert_eq!(accounting["requests_released"], REQUEST_LIMIT - dispatched);
        assert_eq!(
            accounting["requests_unresolved"],
            u64::from(expected == "outcome_unknown")
        );
        assert_eq!(
            accounting["requests_settled"].as_u64().unwrap()
                + accounting["requests_unresolved"].as_u64().unwrap(),
            dispatched
        );
        if expected == "outcome_unknown" {
            assert_eq!(accounting["actual_cost"]["status"], "unknown");
            assert!(accounting["actual_cost"].get("microusd").is_none());
        } else {
            assert_eq!(
                accounting["actual_cost"],
                json!({"status":"known","microusd":0})
            );
        }
        assert_eq!(
            receipt["runtime"].get("failure").is_some(),
            expected == "failure"
        );
        write_private(&stored.join("verification.json"), &verified.stdout);
        refusal(
            invoke(&settlement_path, &pin, &"0".repeat(64)),
            "evidence digest mismatch",
        );
        if expected == "accepted" {
            settlement["cost"] = json!("unknown");
            let no_cost = stored.join("settlement-cost-unavailable.json");
            let no_cost_pin = write_private(&no_cost, &sign(&self.key, &settlement));
            let verified = invoke(&no_cost, &no_cost_pin, &observation_pin);
            assert!(
                verified.status.success(),
                "{}",
                String::from_utf8_lossy(&verified.stderr)
            );
            let receipt: Value = serde_json::from_slice(&verified.stdout).unwrap();
            assert_eq!(receipt["runtime"]["outcome"], "outcome_unknown");
            assert_eq!(receipt["runtime"]["accounting"]["requests_unresolved"], 0);
            assert_eq!(
                receipt["runtime"]["accounting"]["actual_cost"]["status"],
                "unknown"
            );
            write_private(
                &stored.join("verification-cost-unavailable.json"),
                &verified.stdout,
            );
        }
        if expected == "accepted" {
            let mut premature = settlement.clone();
            premature["settled_unix_ms"] = json!(1);
            let path = stored.join("settlement-too-early.json");
            let pin = write_private(&path, &sign(&self.key, &premature));
            refusal(
                invoke(&path, &pin, &observation_pin),
                "terminal binding mismatch",
            );
            premature["settled_unix_ms"] = json!(settled_ms + 86_400_000);
            let path = stored.join("settlement-in-future.json");
            let pin = write_private(&path, &sign(&self.key, &premature));
            refusal(
                invoke(&path, &pin, &observation_pin),
                "clock precedes independent acquisition settlement",
            );
        }
        if expected == "accepted" {
            let empty_wire = stored.join("wire-empty.jsonl");
            let empty_pin = write_private(&empty_wire, b"");
            let mut empty = settlement.clone();
            empty["wire"] = json!({"path":empty_wire,"sha256":empty_pin});
            let empty_path = stored.join("settlement-empty-wire.json");
            let pin = write_private(&empty_path, &sign(&self.key, &empty));
            refusal(
                invoke(&empty_path, &pin, &observation_pin),
                "lacks one exact independent peer observation",
            );
            empty["wire"]["path"] = json!(stored.join("wire-missing.jsonl"));
            let missing_path = stored.join("settlement-missing-wire.json");
            let pin = write_private(&missing_path, &sign(&self.key, &empty));
            refusal(
                invoke(&missing_path, &pin, &observation_pin),
                "evidence file unavailable",
            );

            let native_archive = stage_root.join("acquisition");
            let start = native_archive.join("http-0001-start.json");
            let finish = native_archive.join("http-0001-final.json");
            let stage_terminal = native_archive.join("acquisition-execution.json");
            let output = self.bundle.join("operator-terminal.json");
            let paths = [
                &start,
                &finish,
                &ledger,
                &stage_terminal,
                &output,
                &observation,
            ];
            let original = paths.map(|path| fs::read(path).unwrap());
            let mut changed_start: Value = serde_json::from_slice(&original[0]).unwrap();
            let mut changed_finish: Value = serde_json::from_slice(&original[1]).unwrap();
            changed_start["request_sha256"] = json!("2".repeat(64));
            changed_finish["request_sha256"] = changed_start["request_sha256"].clone();
            let changed_start = line(&changed_start);
            let changed_finish = line(&changed_finish);
            let mut changed_ledger: Value = serde_json::from_slice(&original[2]).unwrap();
            for (kind, raw) in [("start", &changed_start), ("final", &changed_finish)] {
                changed_ledger["entries"][0][format!("{kind}_sha256")] = json!(sha256(raw));
                changed_ledger["entries"][0][format!("{kind}_bytes")] = json!(raw.len());
            }
            let changed_ledger = line(&changed_ledger);
            let mut changed_terminal = terminal.clone();
            changed_terminal["request_ledger_sha256"] = json!(sha256(&changed_ledger));
            let changed_terminal_raw = line(&changed_terminal);
            let mut changed_observation: Value = serde_json::from_slice(&original[5]).unwrap();
            changed_observation["output_sha256"] = json!(sha256(&changed_terminal_raw));
            let changed_observation = line(&changed_observation);
            let changed_observation_pin = sha256(&changed_observation);
            let mut resigned = settlement.clone();
            resigned["observation_sha256"] = json!(changed_observation_pin);
            resigned["request_ledger_sha256"] = changed_terminal["request_ledger_sha256"].clone();
            let resigned_path = stored.join("settlement-rehashed-native-request.json");
            let resigned_pin = write_private(&resigned_path, &sign(&self.key, &resigned));
            let changed = [
                &changed_start,
                &changed_finish,
                &changed_ledger,
                &changed_terminal_raw,
                &changed_terminal_raw,
                &changed_observation,
            ];
            for (path, raw) in paths.into_iter().zip(changed) {
                fs::write(path, raw).unwrap();
            }
            let rejected = invoke(&resigned_path, &resigned_pin, &changed_observation_pin);
            for (path, raw) in paths.into_iter().zip(original) {
                fs::write(path, raw).unwrap();
            }
            refusal(
                rejected,
                "commitment differs from independently observed request bytes",
            );
        }
        let first_archive = stage_root.join("acquisition/http-0001-final.json");
        let withheld_archive = first_archive.with_extension("withheld");
        fs::rename(&first_archive, &withheld_archive).unwrap();
        let missing = invoke(&settlement_path, &pin, &observation_pin);
        fs::rename(&withheld_archive, &first_archive).unwrap();
        refusal(missing, "evidence file unavailable");

        let mut peer_rows: Vec<Value> = fs::read_to_string(wire)
            .unwrap()
            .lines()
            .map(|row| serde_json::from_str(row).unwrap())
            .collect();
        let original_url = peer_rows[0]["request_url"].as_str().unwrap().to_owned();
        let mut verify_changed_wire = |name: &str, url: &str, reason: &str| {
            peer_rows[0]["request_sha256"] = json!(sha256(url.as_bytes()));
            peer_rows[0]["request_url"] = json!(url);
            let changed_wire = stored.join(format!("wire-{name}.jsonl"));
            let changed_bytes = peer_rows.iter().flat_map(line).collect::<Vec<_>>();
            let changed_pin = write_private(&changed_wire, &changed_bytes);
            let mut altered = settlement.clone();
            altered["wire"] = json!({"path":changed_wire,"sha256":changed_pin});
            let signed_path = stored.join(format!("settlement-{name}-wire.json"));
            let signed_pin = write_private(&signed_path, &sign(&self.key, &altered));
            refusal(invoke(&signed_path, &signed_pin, &observation_pin), reason);
        };
        verify_changed_wire(
            "substituted",
            &format!("{original_url}&o08-unreserved=1"),
            "peer request or response contradicts",
        );
        if expected == "accepted" {
            let (scheme, authority_and_target) = original_url.split_once("://").unwrap();
            let (authority, target) = authority_and_target.split_once('/').unwrap();
            let raw_alternative = format!("{scheme}://{authority}/%2e/{target}");
            assert_ne!(raw_alternative, original_url);
            assert_eq!(
                reqwest::Url::parse(&raw_alternative).unwrap(),
                reqwest::Url::parse(&original_url).unwrap()
            );
            verify_changed_wire(
                "normalized-equivalent",
                &raw_alternative,
                "commitment differs from independently observed request bytes",
            );
        }
        write_private(
            &stored.join("controls.json"),
            &line(&json!({
                "invalid_signature_refused":true,"expired_reservation_refused":true,
                "unenforceable_cap_refused":true,"substituted_permit_refused":true,
                "single_use_refusal":true,"same_stage_new_reservation_refused":true,"missing_archive_refused":true,
                "resigned_substituted_peer_request_refused":true,
                "rehashed_native_request_refused":if expected=="accepted" {Some(true)} else {None::<bool>},
                "normalized_equivalent_raw_target_refused":if expected=="accepted" {Some(true)} else {None::<bool>},
                "empty_trace_with_dispatch_refused":if expected=="accepted" {Some(true)} else {None::<bool>},
                "missing_trace_refused":if expected=="accepted" {Some(true)} else {None::<bool>},
                "permission_readback":self.permission_readback,
            })),
        );
        settlement["request_ledger_sha256"] = json!("1".repeat(64));
        let invalid = stored.join("settlement-substituted-ledger.json");
        let invalid_pin = write_private(&invalid, &sign(&self.key, &settlement));
        refusal(
            invoke(&invalid, &invalid_pin, &observation_pin),
            "terminal binding mismatch",
        );
        for (name, path) in [
            ("issuer-key.bin", self.public_key.clone()),
            ("clock.json", self.directory.join("clock.json")),
            ("native-lease.json", lease.to_path_buf()),
            (
                "acquisition-manifest.json",
                stage_root.join("acquisition/acquisition-manifest.json"),
            ),
            (
                "acquisition-plan.json",
                stage_root.join("acquisition/acquisition-plan.json"),
            ),
            ("reservation.json", self.reservation.clone()),
            ("wire-plan.json", self.directory.join("wire-plan.json")),
            (
                "acquisition-authority-request.json",
                self.directory.join("request.json"),
            ),
            (
                "acquisition-authority-permit.json",
                self.directory.join("permit.json"),
            ),
            ("observation.json", observation),
            (
                "reservation-claim.json",
                self.bundle.join("reservation-claim.json"),
            ),
        ] {
            write_private(&stored.join(name), &fs::read(path).unwrap());
        }
        let archive = stored.join("request-archive");
        private_tree(&archive);
        for entry in fs::read_dir(stage_root.join("acquisition")).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_str().unwrap();
            if name.starts_with("http-") {
                write_private(&archive.join(name), &fs::read(path).unwrap());
            }
        }
    }
}
