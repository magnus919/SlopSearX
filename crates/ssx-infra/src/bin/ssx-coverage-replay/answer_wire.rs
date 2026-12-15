//! Dispatch one independently admitted answer request using a durable operation lease.
use super::{
    acquisition::valid_uuid,
    answer_pairs::identifier,
    owned_wire,
    saved_package::{DIRECTORY_FLAGS, directory_stat, entry_stat, read_private},
    selector_wire::{claim_dispatch, request_headers, stream_response},
    transport::{digest, is_digest},
};
use nix::{dir::Dir, sys::stat::Mode, unistd::geteuid};
use reqwest::{RequestBuilder, header};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    io::Write,
    net::IpAddr,
    path::Path,
    time::{Duration, Instant},
};
use url::{Host, Url};

const SCOPE: &str = "answer-execution";
pub(super) const MAX_CALLS: usize = 18;
pub(super) const MAX_RECEIPT_BYTES: usize = 16_384;
pub(super) const MAX_REQUEST: usize = super::answer_pairs::MAX_ANSWER_BYTES;
pub(super) const MAX_RESPONSE: usize = 2_000_000;
pub(super) const MAX_MILLISECONDS: u64 = 30_000;
#[cfg(target_os = "linux")]
const MAX_INPUT: u64 = 3_000_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    permit_json: String,
    permit_sha256: String,
    manifest_json: String,
    operation_id: String,
    lease_sha256: String,
    request_json: String,
    endpoint: String,
    dial_url: String,
    host_header: Option<String>,
    key: String,
    accept_encoding: String,
    milliseconds: u64,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Permit {
    pub(super) schema: String,
    pub(super) scope: String,
    pub(super) decision: String,
    pub(super) bindings: Bindings,
    pub(super) evidence: Limits,
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Bindings {
    pub(super) stage_uuid: String,
    pub(super) source_revision: String,
    pub(super) protocol_sha256: String,
    pub(super) cohorts_sha256: String,
    pub(super) operation_manifest_sha256: String,
    pub(super) endpoint_sha256: String,
    pub(super) resolved_destination_sha256: String,
    pub(super) endpoint_security_mode: String,
    pub(super) operation_ids: Vec<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Limits {
    pub(super) max_calls: usize,
    pub(super) request_bytes_maximum: usize,
    pub(super) response_bytes_maximum: usize,
}

fn sha_json(value: &Value) -> Result<String, &'static str> {
    let bytes = super::intent_replay::canonical(value)
        .map_err(|_| "answer wire canonical binding invalid")?;
    Ok(digest(&bytes))
}

pub(super) fn private_address(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => matches!(
            ip.octets(),
            [127 | 10, ..] | [172, 16..=31, ..] | [192, 168, ..]
        ),
        IpAddr::V6(ip) => ip.is_loopback() || ip.octets()[0] & 0xfe == 0xfc,
    }
}

fn destination(input: &Input, bindings: &Bindings) -> Result<Url, &'static str> {
    let base = input.endpoint.trim_end_matches('/');
    let target = if base.ends_with("/chat/completions") {
        base.to_owned()
    } else if base.ends_with("/v1") {
        format!("{base}/chat/completions")
    } else {
        format!("{base}/v1/chat/completions")
    };
    let logical = Url::parse(&target).map_err(|_| "answer wire endpoint invalid")?;
    let dial = Url::parse(&input.dial_url).map_err(|_| "answer wire dial URL invalid")?;
    if logical.host().is_none()
        || !logical.username().is_empty()
        || logical.password().is_some()
        || logical.query().is_some()
        || logical.fragment().is_some()
        || logical.port() == Some(0)
    {
        return Err("answer wire endpoint invalid");
    }
    let resolved = match (bindings.endpoint_security_mode.as_str(), logical.scheme()) {
        ("https-required", "https") if dial == logical && input.host_header.is_none() => {
            sha_json(&json!({"mode": "https-required"}))?
        }
        ("trusted-private-http", "http") => {
            let address = match dial.host() {
                Some(Host::Ipv4(ip)) => IpAddr::V4(ip),
                Some(Host::Ipv6(ip)) => IpAddr::V6(ip),
                _ => return Err("answer wire private numeric destination required"),
            };
            if !private_address(address) {
                return Err("answer wire private destination outside allowed ranges");
            }
            let authority = base
                .split_once("://")
                .and_then(|(_, rest)| rest.split('/').next())
                .ok_or("answer wire authority invalid")?;
            let mut expected = logical.clone();
            expected
                .set_ip_host(address)
                .map_err(|_| "answer wire numeric host invalid")?;
            if expected != dial || input.host_header.as_deref() != Some(authority) {
                return Err("answer wire private destination binding");
            }
            sha_json(
                &json!({"address": address.to_string(), "port": dial.port_or_known_default()}),
            )?
        }
        _ => return Err("answer wire endpoint security mode mismatch"),
    };
    if bindings.resolved_destination_sha256 != resolved
        || bindings.endpoint_sha256
            != sha_json(&json!({
                "endpoint": input.endpoint,
                "resolved_destination_sha256": resolved,
                "security_mode": bindings.endpoint_security_mode,
            }))?
    {
        return Err("answer wire endpoint pin mismatch");
    }
    Ok(dial)
}

fn authorize(input: &Input) -> Result<(Bindings, Url, String), &'static str> {
    if input.permit_json.len() > MAX_RECEIPT_BYTES
        || digest(input.permit_json.as_bytes()) != input.permit_sha256
        || input.manifest_json.len() > 16_384
        || !(1..=MAX_REQUEST).contains(&input.request_json.len())
        || !(1..=16_384).contains(&input.key.len())
        || input.key.trim() != input.key
        || input.request_json.contains(&input.key)
        || input.operation_id.len() > 64
        || !identifier(&input.operation_id)
        || !is_digest(&input.lease_sha256)
        || input.endpoint.len() > 2_048
        || input.dial_url.len() > 2_560
        || !(1..=MAX_MILLISECONDS).contains(&input.milliseconds)
    {
        return Err("answer wire input bounds or permit pin");
    }
    let permit: Permit =
        serde_json::from_str(&input.permit_json).map_err(|_| "answer wire permit invalid")?;
    let bindings = permit.bindings;
    if permit.schema != "coverage-operator-authority-receipt/1"
        || permit.scope != SCOPE
        || permit.decision != "allow"
        || !valid_uuid(&bindings.stage_uuid)
        || !super::operator_checkout::valid_revision(&bindings.source_revision)
        || !is_digest(&bindings.protocol_sha256)
        || !is_digest(&bindings.cohorts_sha256)
        || bindings.operation_manifest_sha256 != digest(input.manifest_json.as_bytes())
        || bindings.operation_ids.len() != MAX_CALLS
        || bindings.operation_ids.iter().collect::<BTreeSet<_>>().len() != MAX_CALLS
        || permit.evidence.max_calls != MAX_CALLS
        || permit.evidence.request_bytes_maximum != MAX_REQUEST
        || permit.evidence.response_bytes_maximum != MAX_RESPONSE
    {
        return Err("answer wire permit binding mismatch");
    }
    let manifest: Value =
        serde_json::from_str(&input.manifest_json).map_err(|_| "answer wire manifest invalid")?;
    let operations = manifest["operations"]
        .as_array()
        .ok_or("answer wire manifest operations missing")?;
    if manifest["endpoint_security_mode"] != bindings.endpoint_security_mode
        || operations.len() != MAX_CALLS
        || operations
            .iter()
            .zip(&bindings.operation_ids)
            .enumerate()
            .any(|(index, (row, id))| {
                id.len() > 64
                    || !identifier(id)
                    || row["operation_id"] != *id
                    || row["slot"] != index + 1
            })
    {
        return Err("answer wire operation inventory mismatch");
    }
    let request_pin = digest(input.request_json.as_bytes());
    let operation = operations
        .iter()
        .find(|row| row["operation_id"] == input.operation_id)
        .ok_or("answer wire operation unavailable")?;
    if operation["request_body_sha256"] != request_pin
        || operation["request_bytes"] != input.request_json.len()
    {
        return Err("answer wire request pin mismatch");
    }
    let url = destination(input, &bindings)?;
    Ok((bindings, url, request_pin))
}

fn private_file(dir: &Dir, name: &str) -> Result<Vec<u8>, &'static str> {
    let info = entry_stat(dir, name).map_err(|_| "answer wire private lease unavailable")?;
    if info.st_uid != geteuid().as_raw() {
        return Err("answer wire private lease owner");
    }
    let mut raw = Vec::new();
    read_private(dir, name, &info, 4_096, |chunk| {
        raw.extend_from_slice(chunk)
    })
    .map_err(|_| "answer wire private lease unreadable")?;
    Ok(raw)
}

fn consume(
    input: &Input,
    bindings: &Bindings,
    request_pin: &str,
    root: &Path,
) -> Result<(), &'static str> {
    let dir =
        Dir::open(root, DIRECTORY_FLAGS, Mode::empty()).map_err(|_| "answer wire lease root")?;
    if directory_stat(&dir)
        .map_err(|_| "answer wire lease root mode")?
        .st_uid
        != geteuid().as_raw()
    {
        return Err("answer wire lease root owner");
    }
    let stage = &bindings.stage_uuid;
    let stage_claim = private_file(&dir, &format!("{stage}.answer-stage.claim.json"))?;
    let expected_stage = json!({
        "schema": "coverage-answer-one-shot-claim/1",
        "stage_uuid": stage,
        "permit_sha256": input.permit_sha256,
        "operation_manifest_sha256": bindings.operation_manifest_sha256,
    });
    if serde_json::from_slice::<Value>(&stage_claim).ok().as_ref() != Some(&expected_stage) {
        return Err("answer wire stage claim mismatch");
    }
    let name = sha_json(&json!([SCOPE, stage, input.operation_id]))?;
    let lease = private_file(&dir, &format!("{name}.lease.json"))?;
    let expected_lease = json!({
        "schema": "coverage-local-one-shot-lease/1",
        "scope": SCOPE,
        "status": "consumed",
        "stage_uuid": stage,
        "operation_id": input.operation_id,
        "request_sha256": request_pin,
        "permit_sha256": input.permit_sha256,
    });
    if digest(&lease) != input.lease_sha256
        || serde_json::from_slice::<Value>(&lease).ok().as_ref() != Some(&expected_lease)
    {
        return Err("answer wire operation lease mismatch");
    }
    claim_dispatch(
        &dir,
        &format!("{name}.native-dispatch"),
        &input.lease_sha256,
    )
}

fn request(input: &Input, url: Url, remaining: Duration) -> Result<RequestBuilder, &'static str> {
    let (authorization, encoding) = request_headers(&input.key, &input.accept_encoding)?;
    let https_only = url.scheme() == "https";
    let client = owned_wire::client_builder()
        .https_only(https_only)
        .build()
        .map_err(|_| "answer wire client unavailable")?;
    let mut request = client
        .post(url)
        .header(header::AUTHORIZATION, authorization)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT_ENCODING, encoding)
        .timeout(remaining);
    if let Some(host) = &input.host_header {
        request = request.header(
            header::HOST,
            header::HeaderValue::from_str(host).map_err(|_| "answer wire Host header invalid")?,
        );
    }
    Ok(request)
}

async fn dispatch(
    input: Input,
    root: &Path,
    started: Instant,
    out: &mut impl Write,
) -> Result<(), &'static str> {
    let (bindings, url, request_pin) = authorize(&input)?;
    let deadline = started + Duration::from_millis(input.milliseconds);
    let remaining = deadline
        .checked_duration_since(Instant::now())
        .ok_or("answer wire deadline before admission")?;
    let request = request(&input, url, remaining)?;
    consume(&input, &bindings, &request_pin, root)?;
    let remaining = deadline
        .checked_duration_since(Instant::now())
        .ok_or("answer wire deadline before send")?;
    let milliseconds =
        u64::try_from(remaining.as_millis()).map_err(|_| "answer wire deadline overflow")?;
    if milliseconds == 0 {
        return Err("answer wire deadline before send");
    }
    stream_response(
        request
            .timeout(Duration::from_millis(milliseconds))
            .body(input.request_json),
        Some(milliseconds),
        out,
    )
    .await
}

/// Internal transport entry point. The coordinator supplies only independently
/// verified handoff material and a durably consumed operation lease.
pub(super) struct DispatchSpec<'a> {
    pub permit: &'a str,
    pub permit_pin: &'a str,
    pub manifest: &'a str,
    pub operation: &'a str,
    pub lease_pin: &'a str,
    pub body: &'a str,
    pub endpoint: &'a str,
    pub dial: &'a str,
    pub host: Option<&'a str>,
    pub key: &'a str,
}

pub(super) struct DispatchResult {
    pub status: Option<u16>,
    pub body: Vec<u8>,
    pub outcome: &'static str,
    pub dispatched: bool,
    pub timeout_milliseconds: Option<u64>,
}

pub(super) async fn coordinated(
    spec: DispatchSpec<'_>,
    root: &Path,
    deadline: Instant,
) -> Result<DispatchResult, String> {
    let started = Instant::now();
    let remaining = deadline
        .saturating_duration_since(started)
        .min(Duration::from_millis(MAX_MILLISECONDS));
    let milliseconds = u64::try_from(remaining.as_millis())
        .unwrap_or(u64::MAX)
        .min(MAX_MILLISECONDS);
    let input = Input {
        permit_json: spec.permit.to_owned(),
        permit_sha256: spec.permit_pin.to_owned(),
        manifest_json: spec.manifest.to_owned(),
        operation_id: spec.operation.to_owned(),
        lease_sha256: spec.lease_pin.to_owned(),
        request_json: spec.body.to_owned(),
        endpoint: spec.endpoint.to_owned(),
        dial_url: spec.dial.to_owned(),
        host_header: spec.host.map(str::to_owned),
        key: spec.key.to_owned(),
        accept_encoding: "identity".into(),
        milliseconds,
    };
    let (bindings, url, request_pin) = authorize(&input).map_err(str::to_owned)?;
    let budget = Duration::from_millis(milliseconds);
    let request = request(&input, url, budget).map_err(str::to_owned)?;
    consume(&input, &bindings, &request_pin, root).map_err(str::to_owned)?;
    let Some(left) = budget
        .checked_sub(started.elapsed())
        .filter(|d| d.as_millis() >= 1)
    else {
        return Ok(DispatchResult {
            status: None,
            body: vec![],
            outcome: "transport-error",
            dispatched: false,
            timeout_milliseconds: None,
        });
    };
    let mut result = DispatchResult {
        status: None,
        body: Vec::new(),
        outcome: "transport-error",
        dispatched: true,
        timeout_milliseconds: Some(u64::try_from(left.as_millis()).unwrap_or(MAX_MILLISECONDS)),
    };
    let exchange = async {
        let mut response = request
            .timeout(left)
            .body(input.request_json)
            .send()
            .await
            .map_err(|_| "transport-error")?;
        result.status = Some(response.status().as_u16());
        if response
            .headers()
            .get_all(header::CONTENT_ENCODING)
            .iter()
            .any(|v| v.to_str().map_or(true, |s| s != "identity"))
        {
            return Err("unsupported-content-encoding");
        }
        while let Some(chunk) = response.chunk().await.map_err(|_| "partial-response")? {
            let space = MAX_RESPONSE.saturating_sub(result.body.len());
            result
                .body
                .extend_from_slice(&chunk[..space.min(chunk.len())]);
            if result
                .body
                .windows(input.key.len())
                .any(|part| part == input.key.as_bytes())
            {
                result.body.clear();
                return Err("credential-reflection-suppressed");
            }
            if chunk.len() > space {
                return Err("response-too-large");
            }
        }
        if !result.status.is_some_and(|s| (200..300).contains(&s)) {
            return Err("http-error");
        }
        Ok(())
    };
    result.outcome = match tokio::time::timeout(left, exchange).await {
        Ok(Ok(())) => "complete",
        Ok(Err(reason)) => reason,
        Err(_) => "transport-error",
    };
    // An interrupted stream may contain a credential spanning chunks.
    if result
        .body
        .windows(input.key.len())
        .any(|part| part == input.key.as_bytes())
    {
        result.body.clear();
        result.outcome = "credential-reflection-suppressed";
    }
    Ok(result)
}

#[cfg(target_os = "linux")]
pub(super) async fn cli(root: &Path) -> Result<(), String> {
    use std::io::Read;
    let started = Instant::now();
    let mut raw = Vec::new();
    std::io::stdin()
        .lock()
        .take(MAX_INPUT + 1)
        .read_to_end(&mut raw)
        .map_err(|_| "answer wire input unavailable")?;
    if raw.len() as u64 > MAX_INPUT {
        return Err("answer wire input bound".into());
    }
    let input = serde_json::from_slice(&raw).map_err(|_| "answer wire input invalid")?;
    dispatch(input, root, started, &mut std::io::stdout().lock())
        .await
        .map_err(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::{DirBuilderExt, OpenOptionsExt},
        path::PathBuf,
    };
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    const STAGE: &str = "11111111-2222-4333-8444-555555555555";
    const BODY: &str = r#"{"model":"fixture"}"#;

    struct PrivateRoot(PathBuf);

    impl PrivateRoot {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!("ssx-answer-wire-{}", std::process::id()));
            fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
            Self(root)
        }

        fn write(&self, name: &str, raw: &[u8]) {
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(self.0.join(name))
                .unwrap()
                .write_all(raw)
                .unwrap();
        }
    }

    impl Drop for PrivateRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn fixture(
        endpoint: &str,
        dial_url: &str,
        host_header: Option<&str>,
        resolved: &Value,
    ) -> Input {
        let mode = if host_header.is_some() {
            "trusted-private-http"
        } else {
            "https-required"
        };
        let resolved = sha_json(resolved).unwrap();
        let ids: Vec<_> = (1..=MAX_CALLS)
            .map(|slot| format!("readiness-{slot}"))
            .collect();
        let operations: Vec<_> = ids
            .iter()
            .enumerate()
            .map(|(index, id)| {
                json!({
                    "slot": index + 1,
                    "operation_id": id,
                    "request_body_sha256": digest(BODY.as_bytes()),
                    "request_bytes": BODY.len(),
                })
            })
            .collect();
        let manifest_json =
            json!({"endpoint_security_mode":mode,"operations":operations}).to_string();
        let permit_json = json!({
            "schema":"coverage-operator-authority-receipt/1",
            "scope": SCOPE,
            "decision":"allow",
            "bindings": {
                "stage_uuid": STAGE,
                "source_revision":"b".repeat(40),
                "protocol_sha256":"c".repeat(64),
                "cohorts_sha256":"d".repeat(64),
                "operation_manifest_sha256":digest(manifest_json.as_bytes()),
                "endpoint_sha256":sha_json(&json!({
                    "endpoint":endpoint,"security_mode":mode,"resolved_destination_sha256":resolved
                })).unwrap(),
                "resolved_destination_sha256":resolved,
                "endpoint_security_mode":mode,
                "operation_ids":ids,
            },
            "evidence":{"max_calls":MAX_CALLS,"request_bytes_maximum":MAX_REQUEST,"response_bytes_maximum":MAX_RESPONSE},
        }).to_string();
        Input {
            permit_sha256: digest(permit_json.as_bytes()),
            permit_json,
            manifest_json,
            operation_id: "readiness-1".into(),
            lease_sha256: "e".repeat(64),
            request_json: BODY.into(),
            endpoint: endpoint.into(),
            dial_url: dial_url.into(),
            host_header: host_header.map(str::to_owned),
            key: "fixture-bearer-key".into(),
            accept_encoding: "gzip, deflate".into(),
            milliseconds: 5_000,
        }
    }

    #[test]
    fn answer_wire_refuses_changed_endpoint_or_request() {
        let mut input = fixture(
            "https://answer.example/v1",
            "https://answer.example/v1/chat/completions",
            None,
            &json!({"mode":"https-required"}),
        );
        assert!(authorize(&input).is_ok());
        input.dial_url = "https://other.example/v1/chat/completions".into();
        assert!(authorize(&input).is_err());
        input.dial_url = "https://answer.example/v1/chat/completions".into();
        input.request_json.push(' ');
        assert!(authorize(&input).is_err());

        let input = fixture(
            "http://answer-svc/v1",
            "http://192.0.2.1/v1/chat/completions",
            Some("answer-svc"),
            &json!({"address":"192.0.2.1","port":80}),
        );
        assert!(authorize(&input).is_err());
    }

    #[tokio::test]
    async fn answer_wire_binds_private_destination_and_spends_one_lease() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let authority = format!("Answer-Svc:{}", addr.port());
        let endpoint = format!("http://{authority}/v1");
        let dial = format!("http://{addr}/v1/chat/completions");
        let resolved = json!({"address":"127.0.0.1","port":addr.port()});
        let mut input = fixture(&endpoint, &dial, Some(&authority), &resolved);
        let root = PrivateRoot::new();
        let (bindings, _, request_pin) = authorize(&input).unwrap();
        assert!(consume(&input, &bindings, &request_pin, &root.0).is_err());
        root.write(
            &format!("{STAGE}.answer-stage.claim.json"),
            json!({
                "schema":"coverage-answer-one-shot-claim/1",
                "stage_uuid":STAGE,
                "permit_sha256":input.permit_sha256,
                "operation_manifest_sha256":bindings.operation_manifest_sha256,
            })
            .to_string()
            .as_bytes(),
        );
        let lease = json!({
            "schema":"coverage-local-one-shot-lease/1",
            "scope":SCOPE,
            "status":"consumed",
            "stage_uuid":STAGE,
            "operation_id":input.operation_id,
            "request_sha256":request_pin,
            "permit_sha256":input.permit_sha256,
        })
        .to_string();
        let lease_name = sha_json(&json!([SCOPE, STAGE, input.operation_id])).unwrap();
        assert_eq!(
            lease_name,
            "14eab2159af318cc131b7d8c7c66dcea2ddb73acd1e26ee01345f4fd955a94d8"
        );
        root.write(&format!("{lease_name}.lease.json"), lease.as_bytes());
        assert!(consume(&input, &bindings, &request_pin, &root.0).is_err());
        input.lease_sha256 = digest(lease.as_bytes());

        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut headers = Vec::new();
            while !headers.ends_with(b"\r\n\r\n") {
                assert!(headers.len() < 4096);
                headers.push(socket.read_u8().await.unwrap());
            }
            let headers = String::from_utf8(headers).unwrap();
            assert!(headers.starts_with("POST /v1/chat/completions HTTP/1.1\r\n"));
            assert!(
                headers
                    .lines()
                    .any(|line| line == format!("host: {authority}"))
            );
            assert!(headers.contains("authorization: Bearer fixture-bearer-key\r\n"));
            let mut raw = vec![0; BODY.len()];
            socket.read_exact(&mut raw).await.unwrap();
            assert_eq!(raw, BODY.as_bytes());
            socket.write_all(
                b"HTTP/1.1 302 Found\r\nLocation: /deny\r\nContent-Encoding: gzip\r\nContent-Length: 4\r\nConnection: close\r\n\r\nwire"
            ).await.unwrap();
        });
        let lease_pin = input.lease_sha256.clone();
        let mut output = Vec::new();
        dispatch(input, &root.0, Instant::now(), &mut output)
            .await
            .unwrap();
        server.await.unwrap();
        let end = output.iter().position(|byte| *byte == b'\n').unwrap();
        let metadata: Value = serde_json::from_slice(&output[..end]).unwrap();
        let milliseconds = metadata["timeout_milliseconds"].as_u64().unwrap();
        assert!((1..=5_000).contains(&milliseconds));
        assert_eq!(
            metadata,
            json!({
                "content_encoding": ["gzip"],
                "status": 302,
                "timeout_milliseconds": milliseconds,
            })
        );
        assert_eq!(&output[end + 1..], b"\0\0\0\x04wire\0\0\0\0");
        assert_eq!(
            fs::read_to_string(root.0.join(format!("{lease_name}.native-dispatch"))).unwrap(),
            lease_pin
        );
        let mut retry = fixture(
            &endpoint,
            &dial,
            Some(&format!("Answer-Svc:{}", addr.port())),
            &resolved,
        );
        retry.lease_sha256 = lease_pin;
        assert!(consume(&retry, &bindings, &request_pin, &root.0).is_err());
    }
}
