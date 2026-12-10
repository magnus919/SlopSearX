//! Drive a registered capture schedule with independently pinned response fixtures.

use super::{
    capture_schedule::{
        MAX_CONTEXT_CHARS, MAX_MANIFEST_BYTES, MAX_PROTOCOL_BYTES, MAX_RESPONSE_BYTES, prepare,
        verify_candidate_identity,
    },
    read_bounded,
    transport::{digest, is_digest},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{io::Write, path::Path};

const MAX_FIXTURE_BYTES: usize = 32 * 1024 * 1024;
const FIXTURE_SCHEMA: &str = "slopsearx-coverage-source-capture-fixture/1";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fixture {
    schema: String,
    stage_uuid: String,
    manifest_sha256: String,
    health: Exchange,
    scrapes: Vec<Exchange>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Exchange {
    operation_id: String,
    request_body_sha256: String,
    result: ExchangeResult,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
enum ExchangeResult {
    Response { status: u16, body: String },
    TransportFailure,
}

impl Exchange {
    fn response(&self) -> Result<(u16, &str), &'static str> {
        match &self.result {
            ExchangeResult::Response { status, body }
                if (100..=599).contains(status) && body.len() <= MAX_RESPONSE_BYTES =>
            {
                Ok((*status, body))
            }
            ExchangeResult::Response { status, .. } if !(100..=599).contains(status) => {
                Err("invalid-http-status")
            }
            ExchangeResult::Response { .. } => Err("response-bytes-limit"),
            ExchangeResult::TransportFailure => Err("transport-failure"),
        }
    }
}

fn read_fixture(raw: &[u8], pin: &str, schedule: &Value) -> Result<Fixture, String> {
    if raw.len() > MAX_FIXTURE_BYTES || !is_digest(pin) || digest(raw) != pin {
        return Err("capture fixture digest or byte limit mismatch".into());
    }
    let fixture: Fixture = serde_json::from_slice(raw).map_err(|_| "invalid capture fixture")?;
    if fixture.schema != FIXTURE_SCHEMA
        || schedule["stage_uuid"] != fixture.stage_uuid
        || schedule["source_manifest_sha256"] != fixture.manifest_sha256
        || fixture.health.operation_id != "health"
        || fixture.health.request_body_sha256 != digest(b"")
    {
        return Err("capture fixture stage or health binding mismatch".into());
    }
    let operations = schedule["operations"]
        .as_array()
        .ok_or("capture schedule is missing its source inventory")?;
    let eligible = operations.iter().filter(|row| !row["request"].is_null());
    let eligible: Vec<&Value> = eligible.collect();
    if eligible.len() != fixture.scrapes.len()
        || eligible
            .iter()
            .zip(&fixture.scrapes)
            .any(|(row, exchange)| {
                row["operation_id"] != exchange.operation_id
                    || row["request"]["body_sha256"] != exchange.request_body_sha256
            })
    {
        return Err("capture fixture request digest or operation order mismatch".into());
    }
    Ok(fixture)
}

fn successful(status: u16) -> bool {
    (200..300).contains(&status)
}

fn health_status(exchange: &Exchange, identity: &Value) -> &'static str {
    let Ok((status, body)) = exchange.response() else {
        return "terminal_transport_failure";
    };
    if !successful(status) {
        return "health_http_failure";
    }
    let Ok(payload) = super::capture_schedule::strict_payload(body) else {
        return "terminal_transport_failure";
    };
    if payload["status"] != "ok" {
        return "health_payload_failure";
    }
    if payload["runtime"] != identity["runtime"] {
        return "health_runtime_mismatch";
    }
    "healthy_runtime_match"
}

fn project_response(exchange: &Exchange, output: &mut Value) -> Result<bool, &'static str> {
    let (status, body) = exchange.response()?;
    output["response_status"] = json!(status);
    output["response_body_bytes"] = json!(body.len());
    output["response_sha256"] = json!(digest(body.as_bytes()));
    if successful(status) {
        let payload = super::capture_schedule::strict_payload(body)?;
        let data = payload.get("data").unwrap_or(&payload);
        if payload["success"] == true
            && let Some(markdown) = data["markdown"].as_str().filter(|text| !text.is_empty())
        {
            let mut chars = markdown.chars();
            let context: String = chars.by_ref().take(MAX_CONTEXT_CHARS).collect();
            output["status"] = json!("captured");
            output["context_sha256"] = json!(digest(context.as_bytes()));
            output["context_characters"] = json!(context.chars().count());
            output["context_truncated"] = json!(chars.next().is_some());
            return Ok(true);
        }
    }
    output["status"] = json!("source_response_failure");
    output["failure_code"] = json!("http-or-payload-rejected");
    Ok(false)
}

fn replay(
    schedule: &Value,
    identity: &Value,
    fixture: &Fixture,
    fixture_pin: &str,
) -> Result<(Value, bool), String> {
    let operations = schedule["operations"]
        .as_array()
        .ok_or("capture schedule is missing its source inventory")?;
    let health = health_status(&fixture.health, identity);
    let mut terminal = health != "healthy_runtime_match";
    let mut scrapes = fixture.scrapes.iter();
    let mut rows = Vec::with_capacity(operations.len());
    let mut failed = 0;
    let mut captured = 0;
    let mut scrape_calls = 0;

    for row in operations {
        let mut output = json!({
            "operation_id": row["operation_id"],
            "task_id": row["task_id"],
            "source_id": row["source_id"],
            "status": row["status"],
            "attempted": false,
        });
        if !row["request"].is_null() {
            if terminal {
                output["status"] = json!("not_attempted_terminal_failure");
            } else {
                let exchange = scrapes.next().ok_or("missing prepared capture response")?;
                output["attempted"] = json!(true);
                scrape_calls += 1;
                match project_response(exchange, &mut output) {
                    Ok(true) => captured += 1,
                    Ok(false) => failed += 1,
                    Err(failure) => {
                        terminal = true;
                        failed += 1;
                        output["status"] = json!("terminal_capture_failure");
                        output["failure_code"] = json!(failure);
                    }
                }
            }
        }
        rows.push(output);
    }
    let stage_status = match (terminal, failed) {
        (true, _) => "terminal-incomplete",
        (false, 0) => "complete",
        (false, _) => "complete-with-source-failures",
    };
    Ok((
        json!({
            "schema": "slopsearx-coverage-source-capture-replay/1",
            "stage_uuid": schedule["stage_uuid"],
            "source_revision": schedule["source_revision"],
            "source_manifest_sha256": schedule["source_manifest_sha256"],
            "fixture_sha256": fixture_pin,
            "status": stage_status,
            "health_status": health,
            "health_calls": 1,
            "scrape_calls": scrape_calls,
            "owned_http_calls": 1 + scrape_calls,
            "captured_count": captured,
            "failed_count": failed,
            "unattempted_count": operations.len() - scrape_calls,
            "provider_requests": 0,
            "quality_credit": false,
            "sources": rows,
        }),
        !terminal,
    ))
}

pub(super) struct Inputs<'a> {
    pub(super) manifest: &'a Path,
    pub(super) manifest_pin: &'a str,
    pub(super) protocol: &'a Path,
    pub(super) protocol_pin: &'a str,
    pub(super) identity: &'a Path,
    pub(super) fixture: &'a Path,
    pub(super) fixture_pin: &'a str,
}

pub(super) fn cli(inputs: Inputs<'_>) -> Result<(), String> {
    let manifest = read_bounded(inputs.manifest, MAX_MANIFEST_BYTES)?;
    let protocol = read_bounded(inputs.protocol, MAX_PROTOCOL_BYTES)?;
    let identity = read_bounded(inputs.identity, 16_384)?;
    let schedule = prepare(
        &manifest,
        inputs.manifest_pin,
        &protocol,
        inputs.protocol_pin,
    )?;
    let identity = verify_candidate_identity(&schedule, &identity)?;
    let fixture_raw = read_bounded(inputs.fixture, MAX_FIXTURE_BYTES)?;
    let fixture = read_fixture(&fixture_raw, inputs.fixture_pin, &schedule)?;
    let (report, complete) = replay(&schedule, &identity, &fixture, inputs.fixture_pin)?;
    let mut stdout = std::io::stdout().lock();
    serde_json::to_writer(&mut stdout, &report).map_err(|error| error.to_string())?;
    stdout.write_all(b"\n").map_err(|error| error.to_string())?;
    if complete {
        Ok(())
    } else {
        Err("capture replay terminated before completing its inventory".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schedule() -> Value {
        json!({
            "stage_uuid": "f611a79a-9eef-46f4-b211-3d4d394e9e21",
            "source_revision": "b".repeat(40),
            "source_manifest_sha256": "a".repeat(64),
            "operations": [
                {"operation_id": "source-0001", "task_id": "D01", "source_id": "first",
                 "status": "pending", "request": {"body_sha256": "1".repeat(64)}},
                {"operation_id": "source-0002", "task_id": "D01", "source_id": "duplicate",
                 "status": "duplicate_url_not_attempted", "request": null},
                {"operation_id": "source-0003", "task_id": "D01", "source_id": "last",
                 "status": "pending", "request": {"body_sha256": "3".repeat(64)}}
            ],
        })
    }

    fn identity() -> Value {
        json!({"runtime": {"model": "free", "revision": "d".repeat(40)}})
    }

    fn fixture(first_response: &str, first_status: u16) -> Value {
        json!({
            "schema": FIXTURE_SCHEMA,
            "stage_uuid": schedule()["stage_uuid"],
            "manifest_sha256": schedule()["source_manifest_sha256"],
            "health": {
                "operation_id": "health", "request_body_sha256": digest(b""),
                "result": {
                    "kind": "response", "status": 200,
                    "body": json!({"status": "ok", "runtime": identity()["runtime"]}).to_string(),
                },
            },
            "scrapes": [
                {
                    "operation_id": "source-0001", "request_body_sha256": "1".repeat(64),
                    "result": {"kind": "response", "status": first_status, "body": first_response},
                },
                {
                    "operation_id": "source-0003", "request_body_sha256": "3".repeat(64),
                    "result": {"kind": "response", "status": 200, "body": r#"{"success":true,"markdown":"last"}"#},
                },
            ],
        })
    }

    fn replay_document(document: &Value, candidate: &Value) -> (Value, bool) {
        let raw = serde_json::to_vec(document).unwrap();
        let pin = digest(&raw);
        let verified = read_fixture(&raw, &pin, &schedule()).unwrap();
        replay(&schedule(), candidate, &verified, &pin).unwrap()
    }

    #[test]
    fn capture_replay_preserves_classified_failures_and_unicode_context_bound() {
        let context = "🦀".repeat(MAX_CONTEXT_CHARS);
        let oversized_context = format!("{context}tail");
        let first = json!({"success": true, "data": {"markdown": oversized_context}}).to_string();
        let (receipt, complete) = replay_document(&fixture(&first, 200), &identity());
        assert!(complete);
        assert_eq!(receipt["status"], "complete");
        assert_eq!(receipt["owned_http_calls"], 3);
        assert_eq!(receipt["captured_count"], 2);
        assert_eq!(receipt["unattempted_count"], 1);
        assert_eq!(receipt["provider_requests"], 0);
        assert_eq!(
            receipt["sources"][0]["context_sha256"],
            digest(context.as_bytes())
        );
        assert_eq!(
            receipt["sources"][0]["context_characters"],
            MAX_CONTEXT_CHARS
        );
        assert_eq!(receipt["sources"][0]["context_truncated"], true);
        assert_eq!(
            receipt["sources"][1]["status"],
            "duplicate_url_not_attempted"
        );

        let (receipt, complete) =
            replay_document(&fixture("unparsed failure body", 429), &identity());
        assert!(complete);
        assert_eq!(receipt["status"], "complete-with-source-failures");
        assert_eq!(receipt["sources"][0]["status"], "source_response_failure");
        assert_eq!(receipt["sources"][2]["status"], "captured");
    }

    #[test]
    fn capture_replay_stops_after_health_or_terminal_failure() {
        let (receipt, complete) = replay_document(
            &fixture("", 200),
            &json!({"runtime": {"model": "free", "revision": "e".repeat(40)}}),
        );
        assert!(!complete);
        assert_eq!(receipt["health_status"], "health_runtime_mismatch");
        assert_eq!(receipt["scrape_calls"], 0);

        let duplicate_json = r#"{"success":true,"data":{"markdown":"first","markdown":"second"}}"#;
        let (receipt, complete) = replay_document(&fixture(duplicate_json, 200), &identity());
        assert!(!complete);
        assert_eq!(receipt["scrape_calls"], 1);
        assert_eq!(
            receipt["sources"][0]["failure_code"],
            "response-json-invalid"
        );
        assert_eq!(
            receipt["sources"][2]["status"],
            "not_attempted_terminal_failure"
        );
        assert_eq!(receipt["sources"][2]["attempted"], false);
    }

    #[test]
    fn capture_replay_rejects_reordered_or_mutated_fixture_bindings() {
        let mut candidate = fixture("", 500);
        let raw = serde_json::to_vec(&candidate).unwrap();
        assert!(read_fixture(&raw, &"0".repeat(64), &schedule()).is_err());
        candidate["scrapes"].as_array_mut().unwrap().swap(0, 1);
        let raw = serde_json::to_vec(&candidate).unwrap();
        assert!(read_fixture(&raw, &digest(&raw), &schedule()).is_err());
        candidate["scrapes"].as_array_mut().unwrap().swap(0, 1);
        candidate["scrapes"][0]["request_body_sha256"] = json!("2".repeat(64));
        let raw = serde_json::to_vec(&candidate).unwrap();
        assert!(read_fixture(&raw, &digest(&raw), &schedule()).is_err());
    }
}
