//! One-shot app-server protocol qualification with a child of the current fixture build.

use super::{Result, canonical, canonical_document, decode, host};
use crate::{custody, linux::Pin};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io::{BufRead, Read, Write},
    path::Path,
    process::Stdio,
    sync::OnceLock,
    time::Duration,
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, ChildStdout, Command};

const EVENT_LIMIT: usize = 3_000_000;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Mode {
    Complete,
    MissingFinal,
    DuplicateDelivery,
    Wait,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Self::Complete => "complete",
            Self::MissingFinal => "missing_final",
            Self::DuplicateDelivery => "duplicate_delivery",
            Self::Wait => "wait",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Fixture {
    schema: String,
    expected: host::Expected,
    namespace: String,
    packet: Pin,
    response: Pin,
    mode: Mode,
    timeout_ms: u64,
    #[serde(skip)]
    intent_sha256: Option<String>,
}

impl Fixture {
    pub(super) fn complete(
        expected: host::Expected,
        namespace: String,
        packet: Pin,
        response: Pin,
        timeout_ms: u64,
        intent_sha256: String,
    ) -> Self {
        Self {
            schema: "slopsearx-o08-synthetic-host-operation/1".into(),
            expected,
            namespace,
            packet,
            response,
            mode: Mode::Complete,
            timeout_ms,
            intent_sha256: Some(intent_sha256),
        }
    }
}

async fn send(stdin: &mut ChildStdin, events: &mut Vec<Value>, message: Value) -> Result<()> {
    let mut bytes = canonical(&message)?;
    bytes.push(b'\n');
    stdin
        .write_all(&bytes)
        .await
        .map_err(|_| "synthetic host pipe write failed")?;
    events.push(json!({"direction":"client","message":message}));
    Ok(())
}

async fn receive(
    stdout: &mut BufReader<ChildStdout>,
    events: &mut Vec<Value>,
) -> Result<Option<Value>> {
    let mut raw = Vec::new();
    if stdout
        .take(EVENT_LIMIT as u64 + 1)
        .read_until(b'\n', &mut raw)
        .await
        .map_err(|_| "synthetic host event read failed")?
        == 0
    {
        return Ok(None);
    }
    if raw.len() > EVENT_LIMIT || events.len() >= 64 || !raw.ends_with(b"\n") {
        return Err("synthetic host frame bound exceeded or incomplete".into());
    }
    let message = decode(&raw)?;
    events.push(json!({"direction":"server","message":message}));
    Ok(Some(message))
}

async fn request_response(
    stdin: &mut ChildStdin,
    stdout: &mut BufReader<ChildStdout>,
    events: &mut Vec<Value>,
    id: u64,
    method: &str,
    params: Value,
) -> Result<Value> {
    send(
        stdin,
        events,
        json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}),
    )
    .await?;
    let message = receive(stdout, events)
        .await?
        .ok_or("synthetic host response missing")?;
    if message["id"] != id || !message["result"].is_object() {
        return Err("synthetic host unexpected response".into());
    }
    Ok(message["result"].clone())
}

async fn exchange(
    stdin: &mut ChildStdin,
    stdout: &mut BufReader<ChildStdout>,
    expected: &host::Expected,
    packet: &[u8],
    directory: &Path,
) -> Result<Vec<Value>> {
    let mut events = Vec::new();
    let text = std::str::from_utf8(packet).map_err(|_| "fixture packet is not UTF-8")?;
    request_response(stdin,stdout,&mut events,1,"initialize",json!({
        "clientInfo":{"name":"coverage-native-grader","version":"1"},"capabilities":{"experimentalApi":true}
    })).await?;
    send(
        stdin,
        &mut events,
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
    )
    .await?;
    let thread = request_response(stdin,stdout,&mut events,2,"thread/start",json!({
        "model":expected.model,"allowProviderModelFallback":false,"approvalPolicy":"never",
        "sandbox":"read-only","ephemeral":true,"environments":[],"dynamicTools":[],"cwd":directory
    })).await?;
    let thread = thread["thread"]["id"]
        .as_str()
        .ok_or("synthetic host thread ID missing")?;
    request_response(
        stdin,
        stdout,
        &mut events,
        3,
        "turn/start",
        json!({
            "threadId":thread,"model":expected.model,"input":[{"type":"text","text":text}],
            "outputSchema":expected.output_schema
        }),
    )
    .await?;
    stdin
        .shutdown()
        .await
        .map_err(|_| "synthetic host input close failed")?;
    while receive(stdout, &mut events).await?.is_some() {}
    Ok(events)
}

pub(super) fn claim(expected: &host::Expected, packet: &Pin) -> Result<Vec<u8>> {
    canonical(&json!({
        "schema": "slopsearx-o08-synthetic-host-claim/1",
        "packet_id": expected.packet_id,
        "packet_sha256": packet.sha256,
        "expected_executable_sha256": expected.cli_executable_sha256,
    }))
}

pub(super) fn successful_exit(intent_sha256: &str, transcript_sha256: &str) -> Result<Vec<u8>> {
    canonical(&json!({
        "schema": "slopsearx-o08-synthetic-host-successful-exit/1",
        "intent_sha256": intent_sha256,
        "transcript_sha256": transcript_sha256,
    }))
}

fn running_image_sha256() -> Result<&'static str> {
    // Every child executes through this process's executable link. Linux pins
    // the executable inode and prevents writes while the process runs.
    static IMAGE_SHA256: OnceLock<Result<String>> = OnceLock::new();
    IMAGE_SHA256
        .get_or_init(|| {
            let mut executable = std::fs::File::open("/proc/self/exe")
                .map_err(|_| "synthetic host executable unavailable")?;
            let image = executable
                .metadata()
                .map_err(|_| "synthetic host image metadata unavailable")?;
            custody::hash_opened(&mut executable, &image, 256 * 1024 * 1024)
                .map(|(sha256, _)| sha256)
        })
        .as_deref()
        .map_err(Clone::clone)
}

pub(super) async fn run(fixture: Fixture, output: &Path) -> Result<Value> {
    if fixture.schema != "slopsearx-o08-synthetic-host-operation/1"
        || !(1..=30_000).contains(&fixture.timeout_ms)
        || fixture.expected.model != "gpt-6.1-sol"
    {
        return Err("synthetic host fixture descriptor invalid".into());
    }
    crate::linux::verify_synthetic_namespace(&fixture.namespace)?;
    let packet = fixture.packet.read(host::PACKET_CAP)?;
    let doc = canonical_document(&packet)?;
    if doc["packet_id"] != fixture.expected.packet_id {
        return Err("synthetic host packet identity mismatch".into());
    }
    if fixture.expected.phase == "references" && doc["model_input"]["model_call_required"] == false
    {
        return Ok(
            json!({"schema":"slopsearx-o08-synthetic-host-result/1","outcome":"no-call",
            "packet_sha256":fixture.packet.sha256,"process_created":false}),
        );
    }
    if !host::eligible_packet(&doc, &fixture.expected) {
        return Err("synthetic host packet not eligible for dispatch".into());
    }
    let response = fixture.response.read(host::RESPONSE_CAP)?;
    let image_sha = running_image_sha256()?;
    if image_sha != fixture.expected.cli_executable_sha256 {
        return Err("synthetic host executable pin differs from the current fixture image".into());
    }
    // Claim the destination before creating a child. Failure or interruption cannot
    // authorize a second turn in this destination.
    custody::fresh_output(output)?;
    custody::write_new(
        output,
        "dispatch-claim.json",
        &claim(&fixture.expected, &fixture.packet)?,
    )?;
    let mut child = Command::new("/proc/self/exe")
        .arg("__synthetic-grader-peer")
        .arg(fixture.mode.name())
        .arg(&fixture.response.path)
        .arg(&fixture.response.sha256)
        .env_clear()
        .current_dir(output)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| "synthetic host child could not start")?;
    let mut stdin = child.stdin.take().ok_or("synthetic host stdin missing")?;
    let mut stdout = BufReader::new(child.stdout.take().ok_or("synthetic host stdout missing")?);
    let completed = tokio::time::timeout(Duration::from_millis(fixture.timeout_ms), async {
        let events = exchange(&mut stdin, &mut stdout, &fixture.expected, &packet, output).await?;
        let status = child
            .wait()
            .await
            .map_err(|_| "synthetic host child wait failed")?;
        if !status.success() {
            return Err("synthetic host child exited unsuccessfully".into());
        }
        Ok::<_, String>(events)
    })
    .await;
    let events = match completed {
        Ok(Ok(events)) => events,
        failure => {
            let _ = child.start_kill();
            tokio::time::timeout(Duration::from_secs(5), child.wait())
                .await
                .map_err(|_| "synthetic host child failed to reap after interruption")?
                .map_err(|_| "synthetic host child wait failed")?;
            return Err(match failure {
                Ok(Err(error)) => error,
                _ => "synthetic host deadline exceeded".into(),
            });
        }
    };
    let expected = &fixture.expected;
    let transcript = canonical(&json!({"schema":"coverage-native-host-transcript/3",
        "packet_id":expected.packet_id,"packet_sha256":fixture.packet.sha256,"packet_byte_count":packet.len(),
        "stage_uuid":expected.stage_uuid,"phase":expected.phase,"model":expected.model,
        "cli_executable_sha256":expected.cli_executable_sha256,"cli_version":expected.cli_version,
        "model_catalog_row_sha256":expected.model_catalog_row_sha256,
        "model_catalog_response_sha256":expected.model_catalog_response_sha256,
        "tool_policy":expected.tool_policy,"events":events}))?;
    custody::write_new(output, "transcript.json", &transcript)?;
    let verified = host::verify(&transcript, &packet, &response, expected)?;
    if verified["host_reported_provider"] != "synthetic-host" {
        return Err("fixture host did not identify as synthetic".into());
    }
    if let Some(intent_sha256) = &fixture.intent_sha256 {
        // This private record proves the child exited successfully and its evidence
        // passed host verification before the public-facing child result was written.
        let exit = successful_exit(intent_sha256, &super::digest(&transcript))?;
        custody::publish_exact(output, "successful-exit.json", &exit, EVENT_LIMIT)?;
    }
    custody::publish_exact(output, "result.json", &canonical(&verified)?, EVENT_LIMIT)?;
    Ok(verified)
}

fn read_fixture_event(reader: &mut impl BufRead) -> Result<Value> {
    let mut raw = Vec::new();
    std::io::Read::by_ref(reader)
        .take(EVENT_LIMIT as u64 + 1)
        .read_until(b'\n', &mut raw)
        .map_err(|_| "fixture failed to read client frame")?;
    if raw.len() > EVENT_LIMIT || !raw.ends_with(b"\n") {
        return Err("fixture client frame incomplete or oversized".into());
    }
    decode(&raw)
}

fn emit(writer: &mut impl Write, event: Value) -> Result<()> {
    let bytes = canonical(&event)?;
    writer
        .write_all(&bytes)
        .and_then(|()| writer.write_all(b"\n"))
        .and_then(|()| writer.flush())
        .map_err(|_| "fixture failed to write protocol frame".into())
}

pub(crate) fn peer(mode: &str, response: Pin) -> Result<()> {
    if !matches!(
        mode,
        "complete" | "missing_final" | "duplicate_delivery" | "wait"
    ) {
        return Err("synthetic host behavior mode invalid".into());
    }
    let raw = response.read(host::RESPONSE_CAP)?;
    let response = std::str::from_utf8(&raw).map_err(|_| "synthetic response not UTF-8")?;
    let (mut stdin, mut stdout) = (std::io::stdin().lock(), std::io::stdout().lock());
    let init = read_fixture_event(&mut stdin)?;
    if init["method"] != "initialize" {
        return Err("fixture requires initialize first".into());
    }
    emit(&mut stdout, json!({"id":1,"result":{}}))?;
    let initialized = read_fixture_event(&mut stdin)?;
    let start = read_fixture_event(&mut stdin)?;
    if initialized["method"] != "initialized" || start["method"] != "thread/start" {
        return Err("fixture requires initialized and thread/start".into());
    }
    let thread = "native-synthetic-thread";
    let mut turn_bytes = [0_u8; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut device| device.read_exact(&mut turn_bytes))
        .map_err(|_| "synthetic host turn identity unavailable")?;
    turn_bytes[6] = (turn_bytes[6] & 0x0f) | 0x40;
    turn_bytes[8] = (turn_bytes[8] & 0x3f) | 0x80;
    let turn_hex = custody::digest_hex(&turn_bytes);
    let turn = format!(
        "{}-{}-{}-{}-{}",
        &turn_hex[..8],
        &turn_hex[8..12],
        &turn_hex[12..16],
        &turn_hex[16..20],
        &turn_hex[20..]
    );
    emit(
        &mut stdout,
        json!({"id":2,"result":{"thread":{"id":thread},"model":start["params"]["model"],
        "modelProvider":"synthetic-host"}}),
    )?;
    let call = read_fixture_event(&mut stdin)?;
    if call["method"] != "turn/start" {
        return Err("fixture requires turn/start".into());
    }
    emit(&mut stdout, json!({"id":3,"result":{"turn":{"id":turn}}}))?;
    emit(
        &mut stdout,
        json!({"method":"turn/started","params":{"threadId":thread,"turn":{"id":turn}}}),
    )?;
    if mode == "wait" {
        std::thread::sleep(Duration::from_secs(35));
        return Ok(());
    }
    let items = [
        json!({"id":"user","type":"userMessage","content":call["params"]["input"]}),
        json!({"id":"assistant","type":"agentMessage","text":response}),
    ];
    for (index, item) in items.iter().enumerate() {
        emit(
            &mut stdout,
            json!({"method":"item/started","params":{"threadId":thread,"turnId":turn,
            "startedAtMs":index*2+1,"item":item}}),
        )?;
        let complete = json!({"method":"item/completed","params":{"threadId":thread,"turnId":turn,
            "completedAtMs":index*2+2,"item":item}});
        emit(&mut stdout, complete.clone())?;
        if index == 1 && mode == "duplicate_delivery" {
            emit(&mut stdout, complete)?;
        }
    }
    if mode != "missing_final" {
        emit(
            &mut stdout,
            json!({"method":"turn/completed","params":{"threadId":thread,
            "turn":{"id":turn,"status":"completed","items":items}}}),
        )?;
    }
    Ok(())
}
