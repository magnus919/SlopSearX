//! One admitted selector exchange. Stream encoded bytes to the receipt owner.
use super::{
    owned_wire,
    saved_package::{DIRECTORY_FLAGS, directory_stat, entry_stat, read_private},
    transport::{digest, is_digest},
};
use nix::{
    dir::Dir,
    fcntl::{OFlag, openat},
    sys::stat::Mode,
    unistd::geteuid,
};
use reqwest::{RequestBuilder, header};
use serde::Deserialize;
use serde_json::json;
use std::{
    fs::File,
    io::Write,
    path::Path,
    time::{Duration, Instant},
};

#[cfg(target_os = "linux")]
const ENDPOINT: &str = "https://api.typesafe.ai/v1/systemone";
const MAX_REQUEST: usize = 384_000;
#[cfg(target_os = "linux")]
const MAX_INPUT: u64 = 3_000_000;
const MAX_FRAME: usize = 65_536;

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    permit_json: String,
    permit_sha256: String,
    request_json: String,
    key: String,
    accept_encoding: String,
    milliseconds: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Permit {
    schema: String,
    status: String,
    stage_uuid: String,
    operation_id: String,
    parser_mode: String,
    source_revision: String,
    protocol_sha256: String,
    source_closure_sha256: String,
    operation_input_sha256: String,
    request_body_sha256: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Claim {
    schema: String,
    stage_uuid: String,
    operation_id: String,
    permit_sha256: String,
    operation_input_sha256: String,
    request_body_sha256: String,
}

fn admit(input: &Input, root: &Path) -> Result<(), &'static str> {
    if input.permit_json.len() > 16_384
        || input.permit_sha256 != digest(input.permit_json.as_bytes())
        || !(1..=MAX_REQUEST).contains(&input.request_json.len())
        || !(1..=8_192).contains(&input.key.len())
        || input.key.trim() != input.key
        || input.request_json.contains(&input.key)
        || !(1..=1_000).contains(&input.milliseconds)
    {
        return Err("selector wire input bound or permit pin");
    }
    let permit: Permit =
        serde_json::from_str(&input.permit_json).map_err(|_| "invalid selector wire permit")?;
    let uuid = permit.stage_uuid.as_bytes();
    if permit.schema != "coverage-jev-operation-permit/1"
        || permit.status != "verified-admitted"
        || !matches!(permit.parser_mode.as_str(), "coverage" | "original-v1")
        || uuid.len() != 36
        || !uuid.iter().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                *byte == b'-'
            } else {
                byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()
            }
        })
        || !(1..=64).contains(&permit.operation_id.len())
        || !super::answer_pairs::identifier(&permit.operation_id)
        || permit.source_revision.len() != 40
        || !permit
            .source_revision
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        || !is_digest(&permit.protocol_sha256)
        || !is_digest(&permit.source_closure_sha256)
        || !is_digest(&permit.operation_input_sha256)
        || permit.request_body_sha256 != digest(input.request_json.as_bytes())
    {
        return Err("selector wire permit binding");
    }
    let dir =
        Dir::open(root, DIRECTORY_FLAGS, Mode::empty()).map_err(|_| "selector wire claim root")?;
    if directory_stat(&dir)
        .map_err(|_| "selector wire claim root")?
        .st_uid
        != geteuid().as_raw()
    {
        return Err("selector wire claim root owner");
    }
    let basename = format!("{}.{}", permit.stage_uuid, permit.operation_id);
    let name = format!("{basename}.claim.json");
    let info = entry_stat(&dir, name.as_str()).map_err(|_| "selector wire claim absent")?;
    if info.st_uid != geteuid().as_raw() {
        return Err("selector wire claim owner");
    }
    let mut raw = Vec::new();
    read_private(&dir, name.as_str(), &info, 4_096, |chunk| {
        raw.extend_from_slice(chunk)
    })
    .map_err(|_| "selector wire claim unreadable")?;
    let claim: Claim = serde_json::from_slice(&raw).map_err(|_| "invalid selector wire claim")?;
    if claim.schema != "coverage-jev-one-shot-claim/1"
        || claim.stage_uuid != permit.stage_uuid
        || claim.operation_id != permit.operation_id
        || claim.permit_sha256 != input.permit_sha256
        || claim.operation_input_sha256 != permit.operation_input_sha256
        || claim.request_body_sha256 != permit.request_body_sha256
    {
        return Err("selector wire claim binding");
    }

    // A restart after claiming cannot spend a second request for the same slot.
    let marker = format!("{basename}.native-dispatch");
    claim_dispatch(&dir, &marker, &input.permit_sha256)
}

pub(super) fn claim_dispatch(dir: &Dir, marker: &str, pin: &str) -> Result<(), &'static str> {
    let fd = openat(
        dir,
        marker,
        OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        Mode::S_IRUSR | Mode::S_IWUSR,
    )
    .map_err(|_| "selector wire dispatch already claimed or unavailable")?;
    let mut file = File::from(fd);
    file.write_all(pin.as_bytes())
        .and_then(|()| file.sync_all())
        .and_then(|()| nix::unistd::fsync(dir).map_err(std::io::Error::from))
        .map_err(|_| "selector wire dispatch claim persistence")
}

pub(super) fn request_headers(
    key: &str,
    accept_encoding: &str,
) -> Result<(header::HeaderValue, header::HeaderValue), &'static str> {
    let mut authorization = header::HeaderValue::from_str(&format!("Bearer {key}"))
        .map_err(|_| "invalid selector authorization")?;
    authorization.set_sensitive(true);
    if accept_encoding.len() > 64
        || !accept_encoding.split(',').all(|value| {
            matches!(
                value.trim(),
                "identity" | "gzip" | "deflate" | "br" | "zstd"
            )
        })
    {
        return Err("invalid selector encoding negotiation");
    }
    let encoding = header::HeaderValue::from_str(accept_encoding)
        .map_err(|_| "invalid selector encoding negotiation")?;
    Ok((authorization, encoding))
}

pub(super) async fn stream_response(
    request: RequestBuilder,
    timeout_milliseconds: Option<u64>,
    out: &mut impl Write,
) -> Result<(), &'static str> {
    let mut response = request
        .send()
        .await
        .map_err(|_| "native wire send failed")?;
    let mut encoding = Vec::new();
    for value in response.headers().get_all(header::CONTENT_ENCODING) {
        let text = value
            .to_str()
            .map_err(|_| "invalid selector response encoding")?;
        if text.len() > 128 || encoding.len() == 8 {
            return Err("selector response encoding bound");
        }
        encoding.push(text);
    }
    let mut metadata = json!({"status": response.status().as_u16(), "content_encoding": encoding});
    if let Some(timeout) = timeout_milliseconds {
        metadata["timeout_milliseconds"] = json!(timeout);
    }
    writeln!(out, "{metadata}")
        .and_then(|()| out.flush())
        .map_err(|_| "selector wire output failed")?;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "selector wire stream failed")?
    {
        for frame in chunk.chunks(MAX_FRAME) {
            let size = u32::try_from(frame.len()).map_err(|_| "selector wire frame length")?;
            out.write_all(&size.to_be_bytes())
                .and_then(|()| out.write_all(frame))
                .and_then(|()| out.flush())
                .map_err(|_| "selector wire output failed")?;
        }
    }
    out.write_all(&0u32.to_be_bytes())
        .and_then(|()| out.flush())
        .map_err(|_| "selector wire output failed")
}

async fn dispatch_admitted<F>(
    input: Input,
    root: &Path,
    started: Instant,
    build_request: F,
    out: &mut impl Write,
) -> Result<(), &'static str>
where
    F: FnOnce(Input) -> RequestBuilder,
{
    admit(&input, root)?;
    let elapsed_milliseconds = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let remaining_milliseconds = input.milliseconds.saturating_sub(elapsed_milliseconds);
    if remaining_milliseconds == 0 {
        return Err("selector wire deadline before send");
    }
    let request = build_request(input).timeout(Duration::from_millis(remaining_milliseconds));
    stream_response(request, None, out).await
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
        .map_err(|_| "selector wire input unavailable")?;
    if raw.len() as u64 > MAX_INPUT {
        return Err("selector wire input bound".into());
    }
    let input: Input = serde_json::from_slice(&raw).map_err(|_| "invalid selector wire input")?;
    let (authorization, encoding) = request_headers(&input.key, &input.accept_encoding)?;
    let client = owned_wire::client_builder()
        .build()
        .map_err(|_| "selector wire client unavailable")?;
    dispatch_admitted(
        input,
        root,
        started,
        |input| {
            client
                .post(ENDPOINT)
                .header(header::AUTHORIZATION, authorization)
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ACCEPT_ENCODING, encoding)
                .body(input.request_json)
        },
        &mut std::io::stdout().lock(),
    )
    .await
    .map_err(str::to_owned)
}

#[cfg(target_os = "linux")]
pub(super) struct RegisteredExchange {
    pub(super) body: Vec<u8>,
    pub(super) status: &'static str,
    pub(super) http_status: Option<u16>,
}

#[cfg(target_os = "linux")]
pub(super) async fn exchange_registered(
    root: &Path,
    permit_json: &str,
    permit_sha256: &str,
    request_json: &str,
    key: &str,
    remaining: Duration,
) -> Result<RegisteredExchange, String> {
    use super::capture_body::{BodyFailure, ContentEncoding, verified_body};

    let milliseconds = u64::try_from(remaining.min(Duration::from_secs(1)).as_millis())
        .map_err(|_| "selector dispatch deadline invalid")?;
    const ENCODING: &str = "gzip, deflate, identity";
    let input = Input {
        permit_json: permit_json.into(),
        permit_sha256: permit_sha256.into(),
        request_json: request_json.into(),
        key: key.into(),
        accept_encoding: ENCODING.into(),
        milliseconds,
    };
    let (authorization, encoding) = request_headers(key, ENCODING)?;
    let client = owned_wire::client_builder()
        .build()
        .map_err(|_| "selector wire client unavailable")?;
    let started = Instant::now();
    admit(&input, root)?;
    let left = Duration::from_millis(milliseconds)
        .checked_sub(started.elapsed())
        .filter(|left| !left.is_zero())
        .ok_or("selector wire deadline before send")?;
    let mut output = RegisteredExchange {
        body: Vec::new(),
        status: "transport-error",
        http_status: None,
    };
    let response = client
        .post(ENDPOINT)
        .header(header::AUTHORIZATION, authorization)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT_ENCODING, encoding)
        .timeout(left)
        .body(input.request_json)
        .send()
        .await;
    let mut response = match response {
        Ok(response) => response,
        Err(error) => {
            if error.is_timeout() {
                output.status = "phase-deadline-exceeded";
            }
            return Ok(output);
        }
    };
    output.http_status = Some(response.status().as_u16());
    let encodings = response.headers().get_all(header::CONTENT_ENCODING);
    let mut values = encodings.iter();
    let encoding = match values.next() {
        None => ContentEncoding::parse(None),
        Some(value) if values.next().is_none() => value
            .to_str()
            .map_err(|_| BodyFailure::UnsupportedEncoding)
            .and_then(|value| ContentEncoding::parse(Some(value))),
        _ => Err(BodyFailure::UnsupportedEncoding),
    };
    let Ok(encoding) = encoding else {
        output.status = "response-decode-failed";
        return Ok(output);
    };
    const LIMIT: usize = 2_000_000;
    let mut encoded = Vec::new();
    let mut observed = 0;
    if let Err(error) =
        owned_wire::read_body(&mut response, LIMIT, &mut encoded, &mut observed).await
    {
        output.status = match error {
            owned_wire::WireFailure::Stream => "partial-or-interrupted",
            owned_wire::WireFailure::Limit => "response-too-large",
        };
        // An incomplete stream cannot prove the credential was absent at its boundary.
        return Ok(output);
    }
    match verified_body(&encoded, encoding, Some(key)) {
        Ok(decoded) => {
            output.body = decoded.into_owned();
            output.status = if response.status().is_success() {
                "complete"
            } else {
                "http-failure"
            };
        }
        Err(failure) => {
            output.status = match failure {
                BodyFailure::CredentialReflection => "credential-reflection-suppressed",
                BodyFailure::EncodedLimit | BodyFailure::DecodedLimit => "response-too-large",
                _ => "response-decode-failed",
            };
        }
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::{DirBuilderExt, OpenOptionsExt},
        path::PathBuf,
        time::{SystemTime, UNIX_EPOCH},
    };
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    struct ScratchRoot(PathBuf);

    impl ScratchRoot {
        fn new(label: &str) -> Self {
            let base = std::env::var_os("SLOPSEARX_TEST_TEMP_ROOT")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
                .expect("configure SLOPSEARX_TEST_TEMP_ROOT for selector wire tests");
            assert!(
                base.is_absolute(),
                "selector wire test root must be absolute"
            );
            let metadata = fs::symlink_metadata(&base).expect("inspect selector wire test root");
            assert!(metadata.is_dir() && !metadata.file_type().is_symlink());
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system time after epoch")
                .as_nanos();
            let root = base.join(format!("{label}-{}-{nonce}", std::process::id()));
            fs::DirBuilder::new()
                .mode(0o700)
                .create(&root)
                .expect("create private selector wire test root");
            Self(root)
        }
    }

    impl std::ops::Deref for ScratchRoot {
        type Target = Path;

        fn deref(&self) -> &Self::Target {
            &self.0
        }
    }

    impl Drop for ScratchRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn claim_for(input: &Input) -> (String, serde_json::Value) {
        let permit: Permit = serde_json::from_str(&input.permit_json).unwrap();
        let stem = format!("{}.{}", permit.stage_uuid, permit.operation_id);
        let claim = json!({
            "schema": "coverage-jev-one-shot-claim/1",
            "stage_uuid": permit.stage_uuid,
            "operation_id": permit.operation_id,
            "permit_sha256": input.permit_sha256,
            "operation_input_sha256": permit.operation_input_sha256,
            "request_body_sha256": permit.request_body_sha256,
        });
        (stem, claim)
    }

    fn write_claim(input: &Input, root: &Path) -> (PathBuf, PathBuf) {
        let (stem, claim) = claim_for(input);
        let claim_path = root.join(format!("{stem}.claim.json"));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&claim_path)
            .unwrap();
        file.write_all(claim.to_string().as_bytes()).unwrap();
        (claim_path, root.join(format!("{stem}.native-dispatch")))
    }

    fn loopback_request(client: &reqwest::Client, endpoint: &str, input: &Input) -> RequestBuilder {
        let (authorization, encoding) =
            request_headers(&input.key, &input.accept_encoding).unwrap();
        client
            .post(endpoint)
            .header(header::AUTHORIZATION, authorization)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT_ENCODING, encoding)
            .body(input.request_json.clone())
    }

    async fn assert_no_loopback_request(listener: &TcpListener) {
        assert!(
            tokio::time::timeout(Duration::from_millis(100), listener.accept())
                .await
                .is_err(),
            "unexpected loopback request"
        );
    }

    fn fixture() -> Input {
        let body = r#"{"model":"fixture"}"#;
        let permit_json = json!({
            "schema": "coverage-jev-operation-permit/1",
            "status": "verified-admitted",
            "stage_uuid": "11111111-2222-4333-8444-555555555555",
            "operation_id": "research-01-base-w0",
            "parser_mode": "original-v1",
            "source_revision": "a".repeat(40),
            "protocol_sha256": "b".repeat(64),
            "source_closure_sha256": "c".repeat(64),
            "operation_input_sha256": "d".repeat(64),
            "request_body_sha256": digest(body.as_bytes()),
        })
        .to_string();
        Input {
            permit_sha256: digest(permit_json.as_bytes()),
            permit_json,
            request_json: body.into(),
            key: "synthetic-bearer-key".into(),
            accept_encoding: "gzip, deflate".into(),
            milliseconds: 1000,
        }
    }

    #[test]
    fn selector_wire_requires_the_matching_permit_and_consumes_one_dispatch() {
        let input = fixture();
        let root = ScratchRoot::new("ssx-selector-wire-claim");
        assert_eq!(admit(&input, &root), Err("selector wire claim absent"));
        let stem = "11111111-2222-4333-8444-555555555555.research-01-base-w0";
        let claim = json!({
            "schema": "coverage-jev-one-shot-claim/1",
            "stage_uuid": "11111111-2222-4333-8444-555555555555",
            "operation_id": "research-01-base-w0",
            "permit_sha256": input.permit_sha256,
            "operation_input_sha256": "d".repeat(64),
            "request_body_sha256": digest(input.request_json.as_bytes()),
        });
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(root.join(format!("{stem}.claim.json")))
            .unwrap();
        file.write_all(claim.to_string().as_bytes()).unwrap();
        drop(file);
        let claim_path = root.join(format!("{stem}.claim.json"));
        let marker_path = root.join(format!("{stem}.native-dispatch"));
        let mut mismatched_claim = claim.clone();
        mismatched_claim["permit_sha256"] = json!("e".repeat(64));
        fs::write(&claim_path, mismatched_claim.to_string()).unwrap();
        assert_eq!(admit(&input, &root), Err("selector wire claim binding"));
        assert!(!marker_path.exists());
        fs::write(&claim_path, claim.to_string()).unwrap();
        let mut changed = fixture();
        changed.request_json.push(' ');
        assert_eq!(admit(&changed, &root), Err("selector wire permit binding"));
        assert!(!marker_path.exists());
        assert_eq!(admit(&input, &root), Ok(()));
        assert_eq!(
            admit(&input, &root),
            Err("selector wire dispatch already claimed or unavailable")
        );
        assert_eq!(
            fs::read_to_string(marker_path).unwrap(),
            input.permit_sha256
        );
    }

    #[tokio::test]
    async fn selector_wire_streams_encoded_response_without_following_redirect() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let endpoint = format!("http://{}/fixture", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut headers = Vec::new();
            while !headers.ends_with(b"\r\n\r\n") {
                assert!(headers.len() < 4096);
                headers.push(socket.read_u8().await.unwrap());
            }
            let headers = String::from_utf8(headers).unwrap().to_ascii_lowercase();
            assert!(headers.starts_with("post /fixture http/1.1\r\n"));
            assert!(headers.contains("authorization: bearer synthetic-bearer-key\r\n"));
            assert!(headers.contains("accept-encoding: gzip, deflate\r\n"));
            let mut body = vec![0; r#"{"model":"fixture"}"#.len()];
            socket.read_exact(&mut body).await.unwrap();
            assert_eq!(body, br#"{"model":"fixture"}"#);
            socket.write_all(b"HTTP/1.1 302 Found\r\nLocation: /denied\r\nContent-Encoding: gzip\r\nContent-Length: 4\r\nConnection: close\r\n\r\nwire").await.unwrap();
        });
        let client = owned_wire::client_builder()
            .https_only(false)
            .build()
            .unwrap();
        let input = fixture();
        let mut output = Vec::new();
        let (authorization, encoding) =
            request_headers(&input.key, &input.accept_encoding).unwrap();
        let request = client
            .post(&endpoint)
            .header(header::AUTHORIZATION, authorization)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT_ENCODING, encoding)
            .body(input.request_json);
        stream_response(request, None, &mut output).await.unwrap();
        let end = output.iter().position(|byte| *byte == b'\n').unwrap();
        let metadata: serde_json::Value = serde_json::from_slice(&output[..end]).unwrap();
        assert_eq!(
            metadata,
            json!({"content_encoding": ["gzip"], "status": 302})
        );
        assert_eq!(&output[end + 1..], b"\0\0\0\x04wire\0\0\0\0");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn selector_wire_admission_streams_once_over_loopback_with_bound_frames() {
        let input = fixture();
        let root = ScratchRoot::new("ssx-selector-wire-loopback");
        let (_, marker_path) = write_claim(&input, &root);
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let endpoint = format!("http://{}/fixture", listener.local_addr().unwrap());
        let response_body = (0..(MAX_FRAME * 2 + 17))
            .map(|index| (index % 251) as u8)
            .collect::<Vec<_>>();
        let client = owned_wire::client_builder()
            .https_only(false)
            .build()
            .unwrap();

        let mut changed = fixture();
        changed.request_json.push(' ');
        let mut changed_request_built = false;
        let mut changed_output = Vec::new();
        assert_eq!(
            dispatch_admitted(
                changed,
                &root,
                Instant::now(),
                |changed| {
                    changed_request_built = true;
                    loopback_request(&client, &endpoint, &changed)
                },
                &mut changed_output,
            )
            .await,
            Err("selector wire permit binding")
        );
        assert!(!changed_request_built);
        assert!(!marker_path.exists());
        assert_no_loopback_request(&listener).await;

        let server = tokio::spawn(async move {
            let (mut socket, _) = tokio::time::timeout(Duration::from_secs(2), listener.accept())
                .await
                .expect("selector request reached the loopback server")
                .unwrap();
            let mut raw_headers = Vec::new();
            while !raw_headers.ends_with(b"\r\n\r\n") {
                assert!(raw_headers.len() < 4096);
                raw_headers.push(socket.read_u8().await.unwrap());
            }
            let headers = String::from_utf8(raw_headers).unwrap().to_ascii_lowercase();
            assert!(headers.starts_with("post /fixture http/1.1\r\n"));
            assert!(headers.contains("authorization: bearer synthetic-bearer-key\r\n"));
            assert!(headers.contains("accept-encoding: gzip, deflate\r\n"));
            let content_length = headers
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .unwrap()
                .trim()
                .parse::<usize>()
                .unwrap();
            let mut request_body = vec![0; content_length];
            socket.read_exact(&mut request_body).await.unwrap();
            let response_headers = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                response_body.len()
            );
            socket.write_all(response_headers.as_bytes()).await.unwrap();
            socket.write_all(&response_body).await.unwrap();
            drop(socket);
            (listener, request_body, response_body)
        });

        let mut output = Vec::new();
        dispatch_admitted(
            input.clone(),
            &root,
            Instant::now(),
            |input| loopback_request(&client, &endpoint, &input),
            &mut output,
        )
        .await
        .unwrap();
        let metadata_end = output.iter().position(|byte| *byte == b'\n').unwrap();
        let metadata: serde_json::Value = serde_json::from_slice(&output[..metadata_end]).unwrap();
        assert_eq!(metadata, json!({"content_encoding": [], "status": 200}));
        assert_eq!(
            fs::read_to_string(&marker_path).unwrap(),
            input.permit_sha256
        );

        let (listener, request_body, expected_response_body) = server.await.unwrap();
        assert_eq!(request_body, input.request_json.as_bytes());

        let mut frame_offset = metadata_end + 1;
        let mut frame_count = 0;
        let mut decoded_response = Vec::new();
        let mut saw_terminator = false;
        while frame_offset + 4 <= output.len() {
            let length =
                u32::from_be_bytes(output[frame_offset..frame_offset + 4].try_into().unwrap())
                    as usize;
            frame_offset += 4;
            if length == 0 {
                saw_terminator = true;
                break;
            }
            assert!(length <= MAX_FRAME, "response frame exceeded MAX_FRAME");
            let frame_end = frame_offset.checked_add(length).unwrap();
            assert!(frame_end <= output.len(), "truncated response frame");
            decoded_response.extend_from_slice(&output[frame_offset..frame_end]);
            frame_offset = frame_end;
            frame_count += 1;
        }
        assert!(saw_terminator, "response stream omitted its terminator");
        assert!(
            frame_count > 1,
            "large response did not use multiple frames"
        );
        assert_eq!(frame_offset, output.len(), "bytes followed the terminator");
        assert_eq!(decoded_response, expected_response_body);

        let mut retry_request_built = false;
        let mut retry_output = Vec::new();
        assert_eq!(
            dispatch_admitted(
                input.clone(),
                &root,
                Instant::now(),
                |input| {
                    retry_request_built = true;
                    loopback_request(&client, &endpoint, &input)
                },
                &mut retry_output,
            )
            .await,
            Err("selector wire dispatch already claimed or unavailable")
        );
        assert!(!retry_request_built);
        assert_no_loopback_request(&listener).await;

        let expired_root = ScratchRoot::new("ssx-selector-wire-expired");
        let mut expired = fixture();
        expired.milliseconds = 1;
        let (_, expired_marker) = write_claim(&expired, &expired_root);
        let mut expired_request_built = false;
        let mut expired_output = Vec::new();
        assert_eq!(
            dispatch_admitted(
                expired,
                &expired_root,
                Instant::now() - Duration::from_secs(2),
                |expired| {
                    expired_request_built = true;
                    loopback_request(&client, &endpoint, &expired)
                },
                &mut expired_output,
            )
            .await,
            Err("selector wire deadline before send")
        );
        assert!(!expired_request_built);
        assert!(expired_marker.exists());
        assert_no_loopback_request(&listener).await;
    }
}
