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
use std::{fs::File, io::Write, path::Path};

#[cfg(target_os = "linux")]
const ENDPOINT: &str = "https://api.typesafe.ai/v1/systemone";
const MAX_REQUEST: usize = 384_000;
#[cfg(target_os = "linux")]
const MAX_INPUT: u64 = 3_000_000;
const MAX_FRAME: usize = 65_536;

#[derive(Deserialize)]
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

#[cfg(target_os = "linux")]
pub(super) async fn cli(root: &Path) -> Result<(), String> {
    use std::{
        io::Read,
        time::{Duration, Instant},
    };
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
    let mut input: Input =
        serde_json::from_slice(&raw).map_err(|_| "invalid selector wire input")?;
    let (authorization, encoding) = request_headers(&input.key, &input.accept_encoding)?;
    let client = owned_wire::client_builder()
        .build()
        .map_err(|_| "selector wire client unavailable")?;
    admit(&input, root)?;
    input.milliseconds = input
        .milliseconds
        .saturating_sub(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX));
    if input.milliseconds == 0 {
        return Err("selector wire deadline before send".into());
    }
    let request = client
        .post(ENDPOINT)
        .header(header::AUTHORIZATION, authorization)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT_ENCODING, encoding)
        .timeout(Duration::from_millis(input.milliseconds))
        .body(input.request_json);
    stream_response(request, None, &mut std::io::stdout().lock())
        .await
        .map_err(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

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
        let root = std::env::temp_dir().join(format!("ssx-selector-wire-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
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
}
