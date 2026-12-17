//! Run one operator-qualified source capture through the owned HTTPS client.
use super::{
    capture_artifacts::CaptureArchive,
    capture_authority::{
        CaptureAdmission, CaptureAdmissionInputs, PinnedCaptureInput, PreparedCaptureAdmission,
    },
    capture_execution::{health_status, project_response},
    capture_http::{
        CaptureTransport, CapturedExchange, MAX_REQUEST_BYTES, OwnedCaptureHttp, REQUEST_TIMEOUT,
    },
    capture_schedule::{MAX_MANIFEST_BYTES, MAX_PROTOCOL_BYTES, MAX_RESPONSE_BYTES, prepare},
    read_bounded,
    transport::digest,
};
use nix::{
    fcntl::{OFlag, open},
    sys::stat::Mode,
    unistd::geteuid,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{Read, Write},
    os::unix::fs::MetadataExt,
    path::Path,
};

const MAX_ADMISSION_BYTES: usize = 4_096;
const MAX_QUALIFICATION_BYTES: usize = 65_536;
const MAX_PERMIT_BYTES: usize = 16_384;
const MAX_TOKEN_BYTES: usize = 32_768;

pub(super) struct Inputs<'a> {
    pub(super) manifest: &'a Path,
    pub(super) manifest_pin: &'a str,
    pub(super) protocol: &'a Path,
    pub(super) protocol_pin: &'a str,
    pub(super) identity: &'a Path,
    pub(super) descriptor: &'a Path,
    pub(super) descriptor_pin: &'a str,
    pub(super) candidate_base_url: &'a str,
    pub(super) lease_root: &'a Path,
    pub(super) receipt_root: &'a Path,
    pub(super) token_file: Option<&'a Path>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Descriptor {
    schema: String,
    manifest_sha256: String,
    protocol_sha256: String,
    permit_sha256: String,
    qualification_sha256: String,
    clock_sha256: String,
}

pub(super) fn source_sha256() -> Result<String, String> {
    let source = json!({
        "capture_artifacts.rs": digest(include_bytes!("capture_artifacts.rs")),
        "capture_authority.rs": digest(include_bytes!("capture_authority.rs")),
        "capture_body.rs": digest(include_bytes!("capture_body.rs")),
        "capture_execution.rs": digest(include_bytes!("capture_execution.rs")),
        "capture_http.rs": digest(include_bytes!("capture_http.rs")),
        "capture_live.rs": digest(include_bytes!("capture_live.rs")),
        "capture_schedule.rs": digest(include_bytes!("capture_schedule.rs")),
        "coverage_collection.rs": digest(include_bytes!("../../coverage_collection.rs")),
        "coverage_collection/frozen_clock.rs": digest(include_bytes!("../../coverage_collection/frozen_clock.rs")),
        "owned_wire.rs": digest(include_bytes!("owned_wire.rs")),
    });
    let encoded =
        ssx_json::canonical_json_text(&source.to_string(), ssx_json::JsonProfile::Utf8Compact)
            .map_err(|_| "cannot encode capture source fingerprint")?;
    Ok(digest(&encoded))
}

fn read_token(path: &Path) -> Result<String, String> {
    let fd = open(
        path,
        OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC | OFlag::O_NONBLOCK,
        Mode::empty(),
    )
    .map_err(|_| "cannot open capture operator token file")?;
    let file = File::from(fd);
    let metadata = file
        .metadata()
        .map_err(|_| "cannot inspect capture operator token file")?;
    if !metadata.is_file()
        || metadata.mode() & 0o7777 != 0o600
        || metadata.uid() != geteuid().as_raw()
    {
        return Err("capture operator token must be an operator-owned private file".into());
    }
    let mut text = String::new();
    file.take((MAX_TOKEN_BYTES + 1) as u64)
        .read_to_string(&mut text)
        .map_err(|_| "invalid capture operator token file")?;
    if text.len() > MAX_TOKEN_BYTES {
        return Err("capture operator token file too large".into());
    }
    if text.ends_with('\n') {
        text.pop();
    }
    Ok(text)
}

fn validate_descriptor(raw: &[u8], inputs: &Inputs<'_>) -> Result<Descriptor, String> {
    if digest(raw) != inputs.descriptor_pin {
        return Err("capture admission descriptor digest mismatch".into());
    }
    let descriptor: Descriptor =
        serde_json::from_slice(raw).map_err(|_| "invalid capture admission descriptor")?;
    if descriptor.schema != "slopsearx-source-capture-admission/1"
        || descriptor.manifest_sha256 != inputs.manifest_pin
        || descriptor.protocol_sha256 != inputs.protocol_pin
    {
        return Err("capture admission descriptor does not bind this schedule".into());
    }
    Ok(descriptor)
}

struct CaptureRequest<'a> {
    id: &'a str,
    body: &'a [u8],
    sha256: &'a str,
}

fn capture_requests(operations: &[Value]) -> Result<Vec<Option<CaptureRequest<'_>>>, String> {
    operations
        .iter()
        .enumerate()
        .map(|(index, operation)| {
            let request = &operation["request"];
            if request.is_null() {
                return Ok(None);
            }
            let id = operation["operation_id"]
                .as_str()
                .ok_or("capture operation ID missing")?;
            let body = request["body_json"]
                .as_str()
                .ok_or("capture request body missing")?
                .as_bytes();
            let sha256 = request["body_sha256"]
                .as_str()
                .ok_or("capture request digest missing")?;
            if id != format!("source-{:04}", index + 1)
                || request["method"] != "POST"
                || request["path"] != "/v2/scrape"
                || body.is_empty()
                || body.len() > MAX_REQUEST_BYTES
                || digest(body) != sha256
            {
                return Err(
                    "capture request does not match its registered shape and bounds".into(),
                );
            }
            Ok(Some(CaptureRequest { id, body, sha256 }))
        })
        .collect()
}

#[derive(Clone, Copy)]
enum Stop {
    Deadline,
    Failure,
}

impl Stop {
    fn skipped_status(self) -> &'static str {
        match self {
            Self::Deadline => "not_attempted_stage_deadline",
            Self::Failure => "not_attempted_terminal_failure",
        }
    }
}

struct LiveStage<H> {
    admission: CaptureAdmission,
    archive: CaptureArchive,
    http: H,
    state: Value,
    rows: Vec<Value>,
}

impl<H: CaptureTransport> LiveStage<H> {
    async fn run(
        &mut self,
        requests: &[Option<CaptureRequest<'_>>],
    ) -> Result<(bool, String), String> {
        let mut stop = self.health().await?;
        for (index, request) in requests.iter().enumerate() {
            let Some(request) = request else { continue };
            if let Some(reason) = stop {
                self.rows[index]["status"] = json!(reason.skipped_status());
            } else {
                stop = self.scrape(index, request).await?;
            }
        }
        let complete = stop.is_none();
        self.state["status"] = json!(if !complete {
            "terminal-incomplete"
        } else if self
            .rows
            .iter()
            .any(|row| row["status"] == "source_response_failure")
        {
            "complete-with-source-failures"
        } else {
            "complete"
        });
        Ok((complete, self.store()?))
    }

    fn store(&self) -> Result<String, String> {
        self.admission.finalization_remaining()?;
        self.archive.write_inventory(&self.state, &self.rows)
    }

    async fn health(&mut self) -> Result<Option<Stop>, String> {
        self.state["health_status"] = json!("in_flight");
        self.store()?;
        let Ok(window) = self.admission.dispatch_remaining() else {
            self.state["health_status"] = json!(Stop::Deadline.skipped_status());
            return Ok(Some(Stop::Deadline));
        };
        let exchange = self.http.health(&self.admission.endpoints, window).await;
        self.state["health_calls"] = json!(1);
        self.state["owned_http_calls"] = json!(1);
        self.state["health_observed_response_body_bytes"] = json!(exchange.observed_bytes);
        self.state["health_response_content_encoding"] = json!(exchange.encoding);
        self.state["execution_control_attestation"]["max_concurrent_requests_observed"] = json!(1);
        self.state["execution_control_attestation"]["operations"][0] =
            operation_control("health", &exchange);
        let response = exchange.archive();
        let body_size = response.body.len();
        let status = match self
            .archive
            .write_response("health", &digest(b""), response)
        {
            Ok(receipt) => {
                self.state["health_receipt_sha256"] = json!(receipt);
                self.state["health_response_body_bytes"] = json!(body_size);
                health_status(exchange.response(), &self.admission.identity)
            }
            Err(_) => {
                self.state["health_failure_code"] = json!("capture-receipt-write-failed");
                "terminal_transport_failure"
            }
        };
        self.state["health_status"] = json!(status);
        self.store()?;
        Ok((status != "healthy_runtime_match").then_some(Stop::Failure))
    }

    async fn scrape(
        &mut self,
        index: usize,
        request: &CaptureRequest<'_>,
    ) -> Result<Option<Stop>, String> {
        self.rows[index]["status"] = json!("in_flight");
        self.store()?;
        let Ok(window) = self.admission.dispatch_remaining() else {
            self.rows[index]["status"] = json!(Stop::Deadline.skipped_status());
            return Ok(Some(Stop::Deadline));
        };
        let exchange = match self
            .http
            .scrape(&self.admission.endpoints, request.body, window)
            .await
        {
            Ok(exchange) => exchange,
            Err(cause) => {
                terminal_row(&mut self.rows[index], cause);
                return Ok(Some(Stop::Failure));
            }
        };
        let count = self.state["scrape_calls"].as_u64().unwrap_or(0) + 1;
        self.state["scrape_calls"] = json!(count);
        self.state["owned_http_calls"] = json!(count + 1);
        self.state["execution_control_attestation"]["operations"][index + 1] =
            operation_control(request.id, &exchange);
        let mut row = json!({
            "attempted": true,
            "observed_response_body_bytes": exchange.observed_bytes,
            "response_content_encoding": exchange.encoding,
            "timeout_seconds_applied": exchange.timeout.as_secs_f64(),
            "transport_dispatch_count": 1,
            "response_bytes_limit_applied": MAX_RESPONSE_BYTES,
        });
        let stop = self.record_source(index, request, &exchange, &mut row);
        self.rows[index] = row;
        self.store()?;
        Ok(stop)
    }

    fn record_source(
        &mut self,
        index: usize,
        request: &CaptureRequest<'_>,
        exchange: &CapturedExchange,
        row: &mut Value,
    ) -> Option<Stop> {
        let response = exchange.archive();
        let response_digest = digest(response.body);
        let body_size = response.body.len();
        let Ok(receipt) = self
            .archive
            .write_response(request.id, request.sha256, response)
        else {
            terminal_row(row, "capture-receipt-write-failed");
            return Some(Stop::Failure);
        };
        row["receipt_sha256"] = json!(receipt);
        let projected = project_response(exchange.response(), row);
        // The saved corpus binds the encoded archive rather than the projection's
        // decoded JSON representation.
        row["response_sha256"] = json!(response_digest);
        row["response_body_bytes"] = json!(body_size);
        match projected {
            Ok(Some(context)) => match self.archive.write_context(index, &context) {
                Ok((file, checksum)) => {
                    row["context_artifact"] = json!(file);
                    row["context_artifact_sha256"] = json!(checksum);
                    None
                }
                Err(_) => {
                    row["context_sha256"] = Value::Null;
                    row["context_characters"] = Value::Null;
                    row["context_truncated"] = Value::Null;
                    terminal_row(row, "capture-context-write-failed");
                    Some(Stop::Failure)
                }
            },
            Ok(None) => None,
            Err(failure) => {
                terminal_row(row, failure);
                Some(Stop::Failure)
            }
        }
    }
}

fn operation_control(id: &str, exchange: &CapturedExchange) -> Value {
    json!({
        "operation_id": id,
        "timeout_seconds_applied": exchange.timeout.as_secs_f64(),
        "transport_dispatch_count": 1,
        "response_bytes_limit_applied": MAX_RESPONSE_BYTES,
    })
}

fn terminal_row(row: &mut Value, failure: &'static str) {
    row["status"] = json!("terminal_capture_failure");
    row["failure_code"] = json!(failure);
}

pub(super) struct CaptureOutcome {
    pub(super) report: Value,
    pub(super) complete: bool,
}

pub(super) async fn execute(
    inputs: Inputs<'_>,
    registered_clock_sha256: Option<&str>,
    ca_bundle: Option<&[u8]>,
) -> Result<CaptureOutcome, String> {
    let manifest = read_bounded(inputs.manifest, MAX_MANIFEST_BYTES)?;
    let protocol = read_bounded(inputs.protocol, MAX_PROTOCOL_BYTES)?;
    let identity = read_bounded(inputs.identity, MAX_PERMIT_BYTES)?;
    let schedule = prepare(
        &manifest,
        inputs.manifest_pin,
        &protocol,
        inputs.protocol_pin,
    )?;
    let descriptor = read_bounded(inputs.descriptor, MAX_ADMISSION_BYTES)?;
    let descriptor = validate_descriptor(&descriptor, &inputs)?;
    if registered_clock_sha256.is_some_and(|pin| pin != descriptor.clock_sha256) {
        return Err("capture admission does not bind the operator stage clock".into());
    }
    let directory = inputs
        .descriptor
        .parent()
        .ok_or("capture descriptor parent unavailable")?;
    let permit = read_bounded(&directory.join("permit.json"), MAX_PERMIT_BYTES)?;
    let qualification_raw = read_bounded(
        &directory.join("qualification.json"),
        MAX_QUALIFICATION_BYTES,
    )?;
    let clock = read_bounded(&directory.join("clock.json"), MAX_ADMISSION_BYTES)?;
    let source_pin = source_sha256()?;
    let ca_bundle_pin = ca_bundle.map(digest);
    let prepared = PreparedCaptureAdmission::verify(CaptureAdmissionInputs {
        schedule: &schedule,
        identity: &identity,
        candidate_base_url: inputs.candidate_base_url,
        permit: PinnedCaptureInput {
            bytes: &permit,
            sha256: &descriptor.permit_sha256,
        },
        qualification: PinnedCaptureInput {
            bytes: &qualification_raw,
            sha256: &descriptor.qualification_sha256,
        },
        clock: PinnedCaptureInput {
            bytes: &clock,
            sha256: &descriptor.clock_sha256,
        },
        capture_source_sha256: &source_pin,
        ca_bundle_sha256: ca_bundle_pin.as_deref(),
    })?;
    CaptureArchive::require_private_root(inputs.receipt_root)?;
    let token = inputs.token_file.map(read_token).transpose()?;
    let http = OwnedCaptureHttp::new(token.as_deref(), ca_bundle)?;
    let operations = schedule["operations"]
        .as_array()
        .ok_or("capture schedule inventory missing")?;
    let requests = capture_requests(operations)?;
    let admission = prepared.claim(inputs.lease_root)?;
    let archive = CaptureArchive::create_live(
        inputs.receipt_root,
        &schedule,
        &manifest,
        &qualification_raw,
    )?;
    let evidence = &admission.qualification["evidence"];
    let controls: Vec<_> = std::iter::once(json!("health"))
        .chain(operations.iter().map(|row| row["operation_id"].clone()))
        .map(|id| json!({"operation_id":id, "timeout_seconds_applied":null, "transport_dispatch_count":0, "response_bytes_limit_applied":null}))
        .collect();
    let mut state = json!({
        "stage_uuid": schedule["stage_uuid"],
        "source_revision": schedule["source_revision"],
        "source_manifest_sha256": schedule["source_manifest_sha256"],
        "protocol_sha256": schedule["protocol_sha256"],
        "cohorts_sha256": schedule["cohorts_sha256"],
        "candidate_identity_sha256": schedule["candidate_identity_sha256"],
        "lease_receipt_sha256": admission.lease_sha256,
        "health_status": "pending",
        "status": "pending",
        "owned_http_calls": 0,
        "health_calls": 0,
        "scrape_calls": 0,
        "internal_scraper_fanout": "unknown unless independently exposed; not counted as zero",
        "quality_credit": false,
        "protected_capture_qualification": {
            "status": "verified-qualified",
            "scope": "protected-source-capture",
            "receipt_file": "protected-capture-qualification.json",
            "receipt_sha256": descriptor.qualification_sha256,
            "bindings": admission.qualification["bindings"],
            "grok_image_digest": evidence["grok_image_digest"],
            "grok_config_sha256": evidence["grok_config_sha256"],
            "protected_profile_sha256": evidence["protected_profile_sha256"],
            "full_boundary_evidence_sha256": evidence["full_boundary_evidence_sha256"],
        },
        "execution_control_attestation": {
            "schema": "coverage-capture-execution-controls/1",
            "stage_uuid": schedule["stage_uuid"],
            "source_revision": schedule["source_revision"],
            "protocol_sha256": schedule["protocol_sha256"],
            "cohorts_sha256": schedule["cohorts_sha256"],
            "operation_plan_sha256": schedule["source_manifest_sha256"],
            "producer_module_sha256": source_pin,
            "execution_controls_module_sha256": digest(include_bytes!("capture_http.rs")),
            "timeout_limit_seconds_configured": REQUEST_TIMEOUT.as_secs(),
            "response_bytes_limit_applied": MAX_RESPONSE_BYTES,
            "application_retry_policy": "one-dispatch-per-operation",
            "transport_retry_policy": "reqwest-owned-retries-zero",
            "transport_configuration": {
                "trust_env": false, "retries": 0, "max_connections": 1,
                "max_keepalive_connections": 0,
                "tls_verification": if ca_bundle.is_some() {"pinned-public-ca"} else {"system-default"},
            },
            "max_concurrent_requests_observed": 0,
            "operations": controls,
        },
    });
    if let Some(pin) = ca_bundle_pin {
        state["execution_control_attestation"]["transport_configuration"]["ca_bundle_sha256"] =
            json!(pin);
    }
    let rows = operations
        .iter()
        .map(|row| json!({"status":row["status"],"attempted":false}))
        .collect();
    let mut stage = LiveStage {
        admission,
        archive,
        http,
        state,
        rows,
    };
    let (complete, inventory_pin) = stage.run(&requests).await?;
    Ok(CaptureOutcome {
        report: json!({
            "stage_uuid": schedule["stage_uuid"],
            "status": stage.state["status"],
            "inventory_sha256": inventory_pin,
            "owned_http_calls": stage.state["owned_http_calls"],
        }),
        complete,
    })
}

pub(super) async fn cli(inputs: Inputs<'_>) -> Result<(), String> {
    let outcome = execute(inputs, None, None).await?;
    let mut stdout = std::io::stdout().lock();
    serde_json::to_writer(&mut stdout, &outcome.report).map_err(|error| error.to_string())?;
    stdout.write_all(b"\n").map_err(|error| error.to_string())?;
    outcome
        .complete
        .then_some(())
        .ok_or_else(|| "capture stage terminated before completing its inventory".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture_authority::CandidateEndpoints;
    use std::{
        cell::Cell,
        fs::{self, DirBuilder},
        os::unix::fs::DirBuilderExt,
        path::PathBuf,
        time::{Duration, SystemTime, UNIX_EPOCH},
    };
    use time::{OffsetDateTime, format_description::well_known::Rfc3339};

    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    struct FixtureTransport {
        calls: Cell<usize>,
        health: String,
    }

    impl CaptureTransport for FixtureTransport {
        async fn health(
            &self,
            endpoints: &CandidateEndpoints,
            timeout: Duration,
        ) -> CapturedExchange {
            assert_eq!(endpoints.health.path(), "/fixture/health");
            assert_eq!(self.calls.replace(1), 0);
            CapturedExchange::fixture(Ok((200, &self.health)), timeout)
        }

        async fn scrape(
            &self,
            endpoints: &CandidateEndpoints,
            body: &[u8],
            timeout: Duration,
        ) -> Result<CapturedExchange, &'static str> {
            assert_eq!(endpoints.scrape.path(), "/fixture/v2/scrape");
            let request: Value = serde_json::from_slice(body).unwrap();
            let count = self.calls.get();
            self.calls.set(count + 1);
            let response = match (count, request["url"].as_str()) {
                (1, Some("https://example.org/first")) => {
                    Ok((200, r#"{"success":true,"data":{"markdown":"Café"}}"#))
                }
                (2, Some("https://example.org/second")) => Err("transport-failure"),
                _ => panic!("unexpected fixture dispatch"),
            };
            Ok(CapturedExchange::fixture(response, timeout))
        }
    }

    fn canonical(value: &Value) -> Vec<u8> {
        ssx_json::canonical_json_text(&value.to_string(), ssx_json::JsonProfile::Utf8Compact)
            .unwrap()
    }

    fn active_clock() -> Vec<u8> {
        use nix::time::{ClockId, clock_gettime};
        let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap();
        let elapsed = clock_gettime(ClockId::CLOCK_MONOTONIC).unwrap();
        let started = elapsed.tv_sec() as f64 + elapsed.tv_nsec() as f64 / 1e9 - 1.0;
        let utc = OffsetDateTime::now_utc() - time::Duration::seconds(1);
        let deadline = utc + time::Duration::hours(8);
        canonical(&json!({
            "schema": "coverage-frozen-collection-stage-clock/1",
            "clock_origin_sha256": digest(boot.trim().as_bytes()),
            "stage_started_monotonic": started,
            "stage_deadline_monotonic": started + 28_800.0,
            "stage_started_utc": utc.format(&Rfc3339).unwrap(),
            "stage_deadline_utc": deadline.format(&Rfc3339).unwrap(),
        }))
    }

    #[tokio::test]
    async fn native_capture_admits_one_stage_and_preserves_terminal_inventory() {
        let parent = std::env::var_os("SLOPSEARX_TEST_TEMP_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = Scratch(parent.join(format!(
            "ssx-native-capture-{}-{unique}",
            std::process::id()
        )));
        DirBuilder::new().mode(0o700).create(&root.0).unwrap();
        let archive_root = root.0.join("archives");
        let lease_root = root.0.join("leases");
        DirBuilder::new().mode(0o700).create(&archive_root).unwrap();
        DirBuilder::new().mode(0o700).create(&lease_root).unwrap();

        let stage_uuid = "12345678-1234-1234-1234-123456789abc";
        let endpoint = "https://scraper.example/fixture";
        let runtime = json!({"model":"free","revision":"1".repeat(40)});
        let mut identity = canonical(&json!({"runtime":runtime}));
        identity.push(b'\n');
        let protocol = include_bytes!(
            "../../../../../docs/experiments/evidence/coverage-first-study/protocol.json"
        );
        let protocol_document: Value = serde_json::from_slice(protocol).unwrap();
        let source_rows: Vec<_> = ["first", "second", "third"]
            .into_iter()
            .enumerate()
            .map(|(index, name)| json!({
                "engine": "wikipedia", "result_index": index + 1, "source_id": name,
                "task_id": "D01", "title": "Fixture", "url": format!("https://example.org/{name}"),
            }))
            .collect();
        let mut manifest = canonical(&json!({
            "schema": "coverage-source-capture-manifest/1",
            "stage_uuid": stage_uuid,
            "stage": "development",
            "source_revision": "2".repeat(40),
            "protocol_sha256": digest(protocol),
            "cohorts_sha256": protocol_document["cohorts_sha256"],
            "candidate_identity_sha256": digest(&identity),
            "candidate_endpoint_sha256": digest(endpoint.as_bytes()),
            "sources": source_rows,
        }));
        manifest.push(b'\n');
        let schedule = prepare(&manifest, &digest(&manifest), protocol, &digest(protocol)).unwrap();
        let permit = canonical(&json!({
            "schema":"coverage-operator-authority-receipt/1",
            "decision":"allow",
            "scope":"source-capture",
            "bindings":{
                "stage_uuid":stage_uuid, "source_revision":schedule["source_revision"],
                "protocol_sha256":schedule["protocol_sha256"], "cohorts_sha256":schedule["cohorts_sha256"],
                "manifest_sha256":schedule["source_manifest_sha256"],
                "candidate_identity_sha256":schedule["candidate_identity_sha256"],
                "candidate_endpoint_sha256":schedule["candidate_endpoint_sha256"],
                "source_count":3, "max_owned_calls":641, "max_health_calls":1, "max_scrape_calls":640,
                "timeout_seconds":30, "response_bytes":2_000_000, "source_context_characters":8_000,
                "ca_bundle_sha256":null,
            },
        }));
        let source_pin = source_sha256().unwrap();
        let qualification = canonical(&json!({
            "schema":"coverage-operator-authority-receipt/1",
            "decision":"allow",
            "scope":"protected-source-capture",
            "bindings":{
                "stage_uuid":stage_uuid, "source_revision":schedule["source_revision"],
                "protocol_sha256":schedule["protocol_sha256"], "candidate_endpoint_scheme":"https",
                "candidate_identity_sha256":schedule["candidate_identity_sha256"],
                "candidate_endpoint_sha256":schedule["candidate_endpoint_sha256"],
                "candidate_runtime_revision":runtime["revision"],
                "capture_module_sha256":source_pin, "ca_bundle_sha256":null,
            },
            "evidence":{
                "grok_image_digest":format!("sha256:{}","3".repeat(64)), "grok_config_sha256":"4".repeat(64),
                "protected_profile_sha256":"5".repeat(64), "full_boundary_evidence_sha256":"6".repeat(64),
            },
        }));
        let clock = active_clock();
        let permit_pin = digest(&permit);
        let qualification_pin = digest(&qualification);
        let clock_pin = digest(&clock);
        let prepare_admission = || {
            PreparedCaptureAdmission::verify(CaptureAdmissionInputs {
                schedule: &schedule,
                identity: &identity,
                candidate_base_url: endpoint,
                permit: PinnedCaptureInput {
                    bytes: &permit,
                    sha256: &permit_pin,
                },
                qualification: PinnedCaptureInput {
                    bytes: &qualification,
                    sha256: &qualification_pin,
                },
                clock: PinnedCaptureInput {
                    bytes: &clock,
                    sha256: &clock_pin,
                },
                capture_source_sha256: &source_pin,
                ca_bundle_sha256: None,
            })
            .unwrap()
        };
        let mut altered = schedule["operations"].as_array().unwrap().clone();
        altered[0]["request"]["body_json"] = json!("changed after registration");
        assert!(capture_requests(&altered).is_err());
        assert_eq!(fs::read_dir(&lease_root).unwrap().count(), 0);

        let admission = prepare_admission().claim(&lease_root).unwrap();
        let archive =
            CaptureArchive::create_live(&archive_root, &schedule, &manifest, &qualification)
                .unwrap();
        let operations = schedule["operations"].as_array().unwrap();
        let mut stage = LiveStage {
            admission,
            archive,
            http: FixtureTransport {
                calls: Cell::new(0),
                health: json!({"status":"ok","runtime":runtime}).to_string(),
            },
            state: json!({
                "stage_uuid":stage_uuid, "status":"pending", "scrape_calls":0,
                "execution_control_attestation":{"operations":[{},{},{},{}]},
            }),
            rows: operations
                .iter()
                .map(|_| json!({"status":"pending","attempted":false}))
                .collect(),
        };
        let (complete, inventory_pin) = stage
            .run(&capture_requests(operations).unwrap())
            .await
            .unwrap();
        assert!(!complete);
        assert_eq!(stage.http.calls.get(), 3);
        assert_eq!(stage.state["owned_http_calls"], 3);
        let path = archive_root.join(stage_uuid);
        let raw_inventory = fs::read(path.join("inventory.json")).unwrap();
        assert_eq!(digest(&raw_inventory), inventory_pin);
        let inventory: Value = serde_json::from_slice(&raw_inventory).unwrap();
        assert_eq!(inventory["status"], "terminal-incomplete");
        assert_eq!(inventory["sources"][0]["status"], "captured");
        assert_eq!(inventory["sources"][1]["failure_code"], "transport-failure");
        assert_eq!(
            inventory["sources"][2]["status"],
            "not_attempted_terminal_failure"
        );
        assert!(path.join("health/receipt.json").is_file());
        assert!(path.join("context-0001.json").is_file());
        assert!(path.join("source-0002/receipt.json").is_file());
        assert!(!path.join("source-0003").exists());
        assert!(prepare_admission().claim(&lease_root).is_err());
    }
}
