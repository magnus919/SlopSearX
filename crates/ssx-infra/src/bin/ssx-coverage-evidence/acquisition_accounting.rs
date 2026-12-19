//! Independently reconcile O07 acquisition facts and the signed peer witness.
use super::{
    Context, DOCUMENT_LIMIT, METADATA_LIMIT, Mode, OBSERVATION_SCHEMA, OPERATION, Observation,
    PROCESS_LIMIT, PROFILE, Pin, REQUEST_LIMIT, Result, custody, json_line, operation, read_json,
    sha256_hex, signed, valid_sha256,
};
use crate::coverage_evidence_contract::{
    validate_qualification_binding, validate_runtime_receipt, validate_source_receipt,
};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde::Deserialize;
use serde_json::{Value, json};
use ssx_json::Value as NativeValue;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    os::unix::ffi::OsStrExt,
    path::Path,
};
use url::Url;

const WIRE_PLAN_SCHEMA: &str = "slopsearx-o08-acquisition-wire-plan/1";
const SETTLEMENT_SCHEMA: &str = "slopsearx-o08-acquisition-settlement/1";
const RECEIPT_SCHEMA: &str = "coverage-acquisition-http-receipt/1";
const BODY_LIMIT: usize = 2_000_001;
const BINDINGS: &[&str] = &[
    "schema",
    "sequence",
    "operation_id",
    "engine",
    "method",
    "host",
    "path",
    "request_sha256",
    "request_bytes",
    "timeout_seconds",
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct WirePlan {
    schema: String,
    operations: Vec<String>,
    requests: Vec<ExpectedRequest>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExpectedRequest {
    id: String,
    operation_id: String,
    engine: String,
    url: String,
    native_headers: Vec<(String, String)>,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct WireTarget {
    host: String,
    path: String,
    query: Vec<(String, String)>,
}

fn url_parts(raw: &str) -> Result<WireTarget> {
    let url = Url::parse(raw).map_err(|_| "registered wire URL invalid")?;
    let host = url.host_str().ok_or("registered wire host missing")?;
    if url.scheme() != "https"
        || url.port().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || !matches!(
            host,
            "api.github.com" | "api.openalex.org" | "en.wikipedia.org" | "export.arxiv.org"
        )
    {
        return Err("registered wire URL outside the signed synthetic acquisition scope".into());
    }
    let mut query = url.query_pairs().into_owned().collect::<Vec<_>>();
    query.sort_unstable();
    Ok(WireTarget {
        host: host.to_owned(),
        path: url.path().to_owned(),
        query,
    })
}

pub(super) fn check_wire_plan(plan: &WirePlan) -> Result<()> {
    let operations = plan.operations.iter().collect::<BTreeSet<_>>();
    let mut ids = BTreeSet::new();
    let mut urls = BTreeSet::new();
    if plan.schema != WIRE_PLAN_SCHEMA
        || operations.len() != 13
        || plan.operations.len() != operations.len()
        || plan.requests.is_empty()
        || plan.requests.len() as u64 > REQUEST_LIMIT
        || plan.requests.iter().any(|request| {
            request.id.is_empty()
                || !operations.contains(&request.operation_id)
                || !ids.insert(&request.id)
                || native_headers(request).is_err()
                || !url_parts(&request.url).is_ok_and(|url| {
                    matches!(
                        (request.engine.as_str(), url.host.as_str()),
                        ("github", "api.github.com")
                            | ("openalex", "api.openalex.org")
                            | ("wikipedia", "en.wikipedia.org")
                            | ("arxiv", "export.arxiv.org")
                    ) && urls.insert(url)
                })
        })
    {
        return Err("signed acquisition wire plan is not a closed registered schedule".into());
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settlement {
    schema: String,
    reservation_sha256: String,
    observation_sha256: String,
    settled_unix_ms: u64,
    stage_uuid: String,
    request_ledger_sha256: String,
    wire: Pin,
    cost: Cost,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Cost {
    SyntheticNonBillable,
    Unknown,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireRow {
    phase: String,
    id: String,
    request_url: String,
    request_sha256: String,
    response_sha256: Option<String>,
    response_status: Option<u16>,
    request_method: String,
    request_headers: Vec<(String, String)>,
    request_body_sha256: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ledger {
    schema: String,
    stage_uuid: String,
    entries: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    sequence: u64,
    operation_id: String,
    engine: String,
    start_file: String,
    start_sha256: String,
    start_bytes: usize,
    final_file: String,
    final_sha256: String,
    final_bytes: usize,
    raw_response_file: String,
    raw_response_sha256: String,
    raw_response_bytes: usize,
    raw_response_complete: bool,
    raw_response_overflow_witness: bool,
}

fn native_headers(expected: &ExpectedRequest) -> Result<HeaderMap> {
    let mut headers = HeaderMap::new();
    for (name, value) in &expected.native_headers {
        if !matches!(name.as_str(), "user-agent" | "accept" | "accept-encoding") {
            return Err(
                "O08 signed request contains a header outside synthetic acquisition policy".into(),
            );
        }
        let name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| "invalid O08 native header name")?;
        let value = HeaderValue::from_str(value).map_err(|_| "invalid O08 native header value")?;
        if headers.insert(name, value).is_some() {
            return Err("duplicate native request header commitment".into());
        }
    }
    if !headers.contains_key("user-agent")
        || headers
            .get("accept-encoding")
            .and_then(|value| value.to_str().ok())
            != Some("gzip, deflate")
    {
        return Err("missing required synthetic acquisition headers".into());
    }
    Ok(headers)
}

fn independent_material(
    row: &WireRow,
    expected: &ExpectedRequest,
    target: &WireTarget,
) -> Result<(String, usize)> {
    if row.request_method != "GET" || row.request_body_sha256 != sha256_hex(b"") {
        return Err(
            "synthetic acquisition requires a directly observed GET with an empty body".into(),
        );
    }
    let headers = native_headers(expected)?;
    let mut seen = BTreeSet::new();
    for (name, value) in &row.request_headers {
        if !seen.insert(name.as_str()) {
            return Err("independent acquisition observed duplicate request headers".into());
        }
        if let Some(native) = headers.get(name.as_str()) {
            if native.as_bytes() != value.as_bytes() {
                return Err(
                    "independent acquisition header value differs from signed commitment".into(),
                );
            }
        } else if !(name == "host" && *value == target.host
            || name == "accept" && value == "*/*"
            || name == "connection" && value == "close"
            || name == "content-length" && value == "0")
        {
            return Err("unexpected header on independently observed synthetic acquisition".into());
        }
    }
    if !seen.contains("host") || !headers.keys().all(|name| seen.contains(name.as_str())) {
        return Err("independent acquisition is missing a signed request header".into());
    }
    // Match O07 acquisition_archive::request_digest over the direct native
    // headers, using exact independently observed raw URL bytes. Transport
    // additions are checked above and excluded from the native commitment.
    let mut material = Vec::new();
    material.extend_from_slice(row.request_method.as_bytes());
    material.push(0);
    material.extend_from_slice(row.request_url.as_bytes());
    material.push(0);
    for (index, (name, value)) in headers.iter().enumerate() {
        if index != 0 {
            material.push(b'\n');
        }
        material.extend_from_slice(name.as_str().as_bytes());
        material.push(b':');
        material.extend_from_slice(value.as_bytes());
    }
    material.push(0);
    Ok((sha256_hex(&material), material.len()))
}

fn evidence_file(
    directory: &Path,
    name: &str,
    expected: &str,
    bytes: usize,
    limit: usize,
) -> Result<Vec<u8>> {
    let mode = if name.ends_with("-response.bin") {
        Mode::PrivateBytes
    } else {
        Mode::Private
    };
    let raw = custody::pinned(&directory.join(name), expected, mode, limit)?;
    if raw.len() != bytes {
        return Err("O08 archived evidence size does not match the recorded bytes".into());
    }
    Ok(raw)
}

fn read_native_archive(raw: &[u8]) -> Result<NativeValue> {
    let text = std::str::from_utf8(raw)
        .ok()
        .and_then(|text| text.strip_suffix('\n'))
        .ok_or("native acquisition archive JSON line is invalid")?;
    let canonical = ssx_json::canonical_json_text(text, ssx_json::JsonProfile::Utf8Compact)
        .map_err(|_| "native acquisition archive JSON is invalid")?;
    if canonical != text.as_bytes() {
        return Err("native acquisition archive is not canonical JSON".into());
    }
    ssx_json::from_slice(raw).map_err(|_| "native acquisition archive JSON is invalid".into())
}

fn native_optional_unsigned(document: &NativeValue, key: &str) -> Result<Option<u64>> {
    match document.get(key) {
        Some(NativeValue::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .map(Some)
            .ok_or_else(|| format!("native acquisition {key} is not an unsigned integer")),
        None => Err(format!("native acquisition {key} is missing")),
    }
}

fn expected_names(sequence: u64) -> [String; 3] {
    [
        format!("http-{sequence:04}-start.json"),
        format!("http-{sequence:04}-final.json"),
        format!("http-{sequence:04}-response.bin"),
    ]
}

struct Accounting {
    dispatched: u64,
    settled: u64,
    unresolved: u64,
    failed: Option<Value>,
    commitments: Vec<Value>,
}

fn reconcile(
    plan: &WirePlan,
    peer: &[u8],
    archive: &Path,
    ledger: Ledger,
    invocations: &BTreeMap<&str, (u64, u64)>,
    elapsed_ms: u64,
) -> Result<Accounting> {
    let mut witness = BTreeMap::new();
    let mut previous_operation = 0;
    let planned = plan
        .requests
        .iter()
        .map(|request| (&request.id, request))
        .collect::<BTreeMap<_, _>>();
    // A present signed empty trace can prove that a sealed cutoff made no
    // requests. Missing or unsealed evidence is rejected by its caller.
    let peer = if peer.is_empty() {
        peer
    } else {
        peer.strip_suffix(b"\n")
            .ok_or("unterminated acquisition wire log")?
    };
    for line in peer
        .split(|byte| *byte == b'\n')
        .filter(|_| !peer.is_empty())
    {
        let row: WireRow = read_json(line)?;
        let request = planned
            .get(&row.id)
            .ok_or("unreserved peer request observed")?;
        let operation = plan
            .operations
            .iter()
            .position(|id| id == &request.operation_id)
            .ok_or("observed operation was not ordered in the signed plan")?;
        let url = url_parts(&row.request_url)?;
        let material = independent_material(&row, request, &url)?;
        if row.phase != "acquisition"
            || operation < previous_operation
            || url != url_parts(&request.url)?
            || row.request_sha256 != sha256_hex(row.request_url.as_bytes())
            || row.response_status.is_some() != row.response_sha256.is_some()
            || row
                .response_sha256
                .as_deref()
                .is_some_and(|pin| !valid_sha256(pin))
            || witness
                .insert(row.id.clone(), (row, url, material))
                .is_some()
        {
            return Err(
                "peer request or response contradicts the signed acquisition commitment".into(),
            );
        }
        previous_operation = operation;
    }

    custody::private_directory(archive)?;
    let mut seen = BTreeSet::new();
    let mut summary = Accounting {
        dispatched: 0,
        settled: 0,
        unresolved: 0,
        failed: None,
        commitments: Vec::new(),
    };
    let mut previous_operation = 0;
    for (index, row) in ledger.entries.into_iter().enumerate() {
        let sequence = index as u64 + 1;
        let names = expected_names(sequence);
        if row.sequence != sequence
            || [&row.start_file, &row.final_file, &row.raw_response_file]
                != [&names[0], &names[1], &names[2]]
        {
            return Err("O08 request ledger sequence or archive filename mismatch".into());
        }
        seen.extend(names);
        let start_raw = evidence_file(
            archive,
            &row.start_file,
            &row.start_sha256,
            row.start_bytes,
            METADATA_LIMIT,
        )?;
        let end_raw = evidence_file(
            archive,
            &row.final_file,
            &row.final_sha256,
            row.final_bytes,
            METADATA_LIMIT,
        )?;
        let body = evidence_file(
            archive,
            &row.raw_response_file,
            &row.raw_response_sha256,
            row.raw_response_bytes,
            BODY_LIMIT,
        )?;
        let start = read_native_archive(&start_raw)?;
        let end = read_native_archive(&end_raw)?;
        let operation = plan
            .operations
            .iter()
            .position(|id| id == &row.operation_id)
            .ok_or("archived acquisition operation is unregistered")?;
        if operation < previous_operation
            || start["schema"] != RECEIPT_SCHEMA
            || start["sequence"].as_u64() != Some(sequence)
            || start["status"] != "attempted"
            || start["operation_id"] != row.operation_id.as_str()
            || start["engine"] != row.engine.as_str()
            || start["method"] != "GET"
            || !start["request_sha256"].as_str().is_some_and(valid_sha256)
            || start["request_bytes"]
                .as_u64()
                .is_none_or(|bytes| bytes == 0)
            || start["timeout_seconds"]
                .as_f64()
                .is_none_or(|seconds| seconds <= 0.0)
            || BINDINGS
                .iter()
                .any(|key| start.get(key).is_none() || start.get(key) != end.get(key))
            || end["complete"] != row.raw_response_complete
            || row.raw_response_overflow_witness != (body.len() == BODY_LIMIT)
        {
            return Err("O08 acquisition request receipt or operation order mismatch".into());
        }
        previous_operation = operation;
        let dispatched = end["dispatched"]
            .as_bool()
            .ok_or("O08 dispatch fact missing")?;
        let offset = native_optional_unsigned(&end, "dispatch_offset_us")?;
        let response_status = native_optional_unsigned(&end, "response_status")?;
        if response_status.is_some_and(|status| !(100..=599).contains(&status)) {
            return Err("native acquisition response status is outside HTTP range".into());
        }
        if !dispatched {
            if !body.is_empty()
                || offset.is_some()
                || row.raw_response_complete
                || response_status.is_some()
                || end.get("response_sha256") != Some(&NativeValue::Null)
                || end["response_bytes"] != 0
                || end["status"] != "failed-before-dispatch"
            {
                return Err(
                    "undispatched acquisition attempt has response or clock evidence".into(),
                );
            }
            summary.commitments.push(json!({"sequence":sequence,"operation_id":row.operation_id,
                "engine":row.engine,"native_request_sha256":start["request_sha256"],"status":"undispatched"}));
            continue;
        }
        let (start_offset, end_offset) = invocations
            .get(row.operation_id.as_str())
            .ok_or("dispatch recorded for an uninvoked acquisition operation")?;
        if !offset.is_some_and(|value| {
            (*start_offset..=*end_offset).contains(&value) && value / 1000 <= elapsed_ms
        }) {
            return Err(
                "native acquisition dispatch offset is unavailable or exceeds observed invocation"
                    .into(),
            );
        }
        let raw_digest = sha256_hex(&body);
        if row.raw_response_complete {
            if end["response_bytes"].as_u64() != Some(body.len() as u64)
                || end["response_sha256"] != raw_digest.as_str()
                || response_status.is_none()
                || !matches!(
                    end["status"].as_str(),
                    Some("complete" | "rejected-response")
                )
            {
                return Err(
                    "complete acquisition response disagrees with native terminal evidence".into(),
                );
            }
        } else {
            let retained = if row.raw_response_overflow_witness {
                if end["failure_code"] != "response_body_cap"
                    || !end["response_bytes"]
                        .as_u64()
                        .is_some_and(|bytes| bytes >= BODY_LIMIT as u64)
                {
                    return Err("native incomplete acquisition overflow evidence invalid".into());
                }
                NativeValue::String(sha256_hex(&body[..BODY_LIMIT - 1]))
            } else if body.is_empty() {
                NativeValue::Null
            } else {
                NativeValue::String(raw_digest.clone())
            };
            if end.get("response_sha256") != Some(&retained)
                || (!row.raw_response_overflow_witness
                    && end["response_bytes"].as_u64() != Some(body.len() as u64))
                || end["status"] != "partial-or-transport-failure"
            {
                return Err(
                    "native incomplete acquisition response disagrees with its retained prefix"
                        .into(),
                );
            }
        }
        // Engine calls within one operation may race. Bind each native slot to
        // one independently observed approved request and retain native order.
        let matches = witness
            .iter()
            .filter(|(id, (observed, url, _))| {
                let expected = planned[*id];
                expected.operation_id == row.operation_id
                    && expected.engine == row.engine
                    && start["host"] == url.host.as_str()
                    && start["path"] == url.path.as_str()
                    && if row.raw_response_complete {
                        observed.response_status.map(u64::from) == response_status
                            && observed.response_sha256.as_deref() == Some(raw_digest.as_str())
                    } else {
                        observed.response_status.is_none() && observed.response_sha256.is_none()
                    }
            })
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        let [witness_id] = matches.as_slice() else {
            return Err(
                "native acquisition dispatch lacks one exact independent peer observation".into(),
            );
        };
        let (observed, _, (native_sha256, native_bytes)) = witness
            .remove(witness_id)
            .ok_or("peer observation disappeared")?;
        if start["request_sha256"] != native_sha256.as_str()
            || start["request_bytes"].as_u64() != Some(native_bytes as u64)
        {
            return Err(
                "native acquisition commitment differs from independently observed request bytes"
                    .into(),
            );
        }
        summary.dispatched += 1;
        let status = if row.raw_response_complete {
            summary.settled += 1;
            if response_status.is_some_and(|status| status >= 400) && summary.failed.is_none() {
                summary.failed = Some(json!({
                    "reason_code":"acquisition-provider-http-failure",
                    "terminal_evidence":{"sha256":row.final_sha256,"size_bytes":row.final_bytes,"path":archive.join(row.final_file)},
                }));
            }
            "settled"
        } else {
            summary.unresolved += 1;
            "unresolved"
        };
        summary.commitments.push(json!({"sequence":sequence,"operation_id":row.operation_id,"engine":row.engine,
            "native_request_sha256":start["request_sha256"],"peer_request_sha256":observed.request_sha256,
            "wire_id":witness_id,"dispatch_offset_us":offset,"status":status}));
    }
    let actual = fs::read_dir(archive)
        .map_err(|_| "native acquisition archive directory cannot be read")?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<std::io::Result<Vec<_>>>()
        .map_err(|_| "native acquisition archive entry cannot be read")?;
    let actual = actual
        .into_iter()
        .filter(|name| name.as_bytes().starts_with(b"http-"))
        .map(|name| {
            name.into_string()
                .map_err(|_| "non-UTF-8 request archive member".into())
        })
        .collect::<Result<BTreeSet<_>>>()?;
    if !witness.is_empty() || actual != seen {
        return Err(
            "native acquisition or peer archive has missing, extra, or unmatched requests".into(),
        );
    }
    Ok(summary)
}

fn validate_admission(context: &Context, terminal: &Value, archive: &Path) -> Result<()> {
    let admission_pin = terminal["admission_sha256"]
        .as_str()
        .ok_or("native O07 admission pin missing")?;
    let admission: Value = read_json(&custody::pinned(
        &archive.join("admission.json"),
        admission_pin,
        Mode::Private,
        METADATA_LIMIT,
    )?)?;
    let mut expected =
        json!({"schema":"coverage-native-registered-source-acquisition-admission/1"});
    for key in [
        "stage_uuid",
        "source_revision",
        "pool_input_mode",
        "execution_profile",
        "stage_manifest_sha256",
        "acquisition_plan_sha256",
        "config_sha256",
        "stage_clock_sha256",
        "executable_sha256",
        "authority_response_sha256",
        "permit_sha256",
        "lease_sha256",
    ] {
        expected[key] = terminal[key].clone();
    }
    if admission != expected {
        return Err("native acquisition admission differs from its bound terminal".into());
    }
    let lease_id = json!(["acquisition", context.config.stage_uuid, null]);
    let lease_name = format!("{}.lease.json", sha256_hex(lease_id.to_string().as_bytes()));
    let lease_pin = terminal["lease_sha256"]
        .as_str()
        .ok_or("native acquisition lease pin missing")?;
    let lease: Value = read_json(&custody::pinned(
        &context.config.directories.lease_root.join(lease_name),
        lease_pin,
        Mode::Private,
        METADATA_LIMIT,
    )?)?;
    if lease
        != json!({
            "schema":"coverage-local-one-shot-lease/1","scope":"acquisition","stage_uuid":context.config.stage_uuid,
            "status":"consumed","operation_id":null,"request_sha256":null,"permit_sha256":context.reservation.permit.sha256,
        })
    {
        return Err(
            "native acquisition lease does not bind the independently authorized permit".into(),
        );
    }
    Ok(())
}

fn validate_operations<'a>(
    plan: &'a WirePlan,
    terminal: &Value,
    directory: &Path,
) -> Result<BTreeMap<&'a str, (u64, u64)>> {
    let rows = terminal["operations"]
        .as_array()
        .filter(|rows| rows.len() == plan.operations.len())
        .ok_or("native acquisition operation rows missing")?;
    let mut invocations = BTreeMap::new();
    let mut previous_end = 0;
    let mut stopped = false;
    for (sequence, (row, id)) in rows.iter().zip(&plan.operations).enumerate() {
        let invocation = &row["invocation"];
        let filename = format!("operation-{}.json", sha256_hex(id.as_bytes()));
        let pin = row["sha256"]
            .as_str()
            .ok_or("native operation archive digest missing")?;
        let size = row["bytes"]
            .as_u64()
            .and_then(|size| usize::try_from(size).ok())
            .ok_or("native operation size invalid")?;
        if row["operation_id"] != *id
            || invocation["operation_id"] != *id
            || invocation["sequence"] != sequence + 1
            || row["file"] != filename
        {
            return Err(
                "native acquisition operation order differs from signed authorization".into(),
            );
        }
        let operation = read_native_archive(&evidence_file(
            directory,
            &filename,
            pin,
            size,
            DOCUMENT_LIMIT,
        )?)?;
        if operation["operation_id"] != id.as_str()
            || !row["kind"]
                .as_str()
                .is_some_and(|kind| operation["kind"] == kind)
            || !row["status"]
                .as_str()
                .is_some_and(|status| operation["status"] == status)
        {
            return Err(
                "native acquisition operation content differs from the terminal row".into(),
            );
        }
        match (
            invocation["start_offset_us"].as_u64(),
            invocation["end_offset_us"].as_u64(),
        ) {
            (Some(start), Some(end)) if !stopped && previous_end <= start && start <= end => {
                invocations.insert(id.as_str(), (start, end));
                previous_end = end;
            }
            (None, None)
                if invocation.get("start_offset_us") == Some(&Value::Null)
                    && invocation.get("end_offset_us") == Some(&Value::Null) =>
            {
                stopped = true
            }
            _ => {
                return Err(
                    "native acquisition invocation windows are incomplete or out of order".into(),
                );
            }
        }
    }
    Ok(invocations)
}

fn runtime_outcome(summary: &Accounting, known_cost: bool, complete: bool) -> &'static str {
    if summary.unresolved > 0 {
        "outcome_unknown"
    } else if summary.failed.is_some() {
        "failure"
    } else if summary.dispatched == 0 {
        "inconclusive"
    } else if !known_cost {
        "outcome_unknown"
    } else if complete {
        "accepted"
    } else {
        "inconclusive"
    }
}

pub(super) fn verify(
    context: &Context,
    bundle: &Path,
    settlement_pin: Pin,
    observation_pin: &str,
) -> Result<Vec<u8>> {
    let observation_raw = custody::pinned(
        &bundle.join("observation.json"),
        observation_pin,
        Mode::Private,
        METADATA_LIMIT,
    )?;
    let observed: Observation = read_json(&observation_raw)?;
    let claim = context.claim()?;
    let claim_sha256 = sha256_hex(&claim);
    let output = custody::pinned(
        &bundle.join("operator-terminal.json"),
        &observed.output_sha256,
        Mode::Private,
        DOCUMENT_LIMIT,
    )?;
    if observed.schema != OBSERVATION_SCHEMA
        || observed.reservation_sha256 != context.reservation_sha256
        || observed.issuer_key_sha256 != context.issuer_key_sha256
        || observed.claim_sha256 != claim_sha256
        || observed.authority_response_sha256 != sha256_hex(&context.response)
        || observed.executable_sha256 != context.build.binary_sha256
        || observed.image_custody != operation::IMAGE_CUSTODY
        || observed.started_unix_ms < context.reservation.issued_unix_ms
        || observed.finished_unix_ms > context.reservation.deadline_unix_ms
        || u128::from(observed.monotonic_elapsed_ms) > PROCESS_LIMIT.as_millis()
        || custody::pinned(
            &bundle.join("reservation-claim.json"),
            &claim_sha256,
            Mode::Private,
            METADATA_LIMIT,
        )? != claim
        || custody::pinned(
            &context
                .config
                .directories
                .lease_root
                .join(context.claim_name()),
            &claim_sha256,
            Mode::Private,
            METADATA_LIMIT,
        )? != claim
        || custody::pinned(
            &context
                .config
                .directories
                .lease_root
                .join(context.stage_claim_name()),
            &claim_sha256,
            Mode::Private,
            METADATA_LIMIT,
        )? != claim
    {
        return Err(
            "O08 acquisition observation or single-use reservation custody mismatch".into(),
        );
    }
    let settlement: Settlement = signed(&settlement_pin, &context.issuer_key)?;
    let terminal: Value = read_json(&output)?;
    let archive = context.stage_root.join("acquisition");
    if settlement.schema != SETTLEMENT_SCHEMA
        || settlement.reservation_sha256 != context.reservation_sha256
        || settlement.observation_sha256 != observation_pin
        || settlement.settled_unix_ms < observed.finished_unix_ms
        || settlement.stage_uuid != context.config.stage_uuid
        || terminal["schema"] != "coverage-native-registered-live-acquisition/1"
        || terminal["stage_uuid"] != settlement.stage_uuid
        || terminal["source_revision"] != context.reservation.source_revision
        || terminal["config_sha256"] != context.reservation.config.sha256
        || terminal["stage_clock_sha256"] != context.reservation.stage_clock.sha256
        || terminal["executable_sha256"] != observed.executable_sha256
        || terminal["authority_response_sha256"] != observed.authority_response_sha256
        || terminal["permit_sha256"] != context.reservation.permit.sha256
        || terminal["execution_profile"] != PROFILE
        || terminal["pool_input_mode"] != "live-acquisition/1"
        || terminal["request_ledger_sha256"] != settlement.request_ledger_sha256
        || custody::read(
            &archive.join("acquisition-execution.json"),
            Mode::Private,
            DOCUMENT_LIMIT,
        )? != output
    {
        return Err("O08 signed settlement or native acquisition terminal binding mismatch".into());
    }
    let native = custody::pinned(
        &archive.join("request-ledger-index.json"),
        &settlement.request_ledger_sha256,
        Mode::Private,
        DOCUMENT_LIMIT,
    )?;
    let ledger: Ledger = read_json(&native)?;
    if ledger.schema != "coverage-frozen-request-ledger-index/1"
        || ledger.stage_uuid != settlement.stage_uuid
        || ledger.entries.len() as u64 > context.reservation.max_requests
        || terminal["transport_attempts"] != ledger.entries.len()
    {
        return Err("native acquisition ledger binding or reservation cap mismatch".into());
    }
    let request: Value = read_json(
        &context
            .reservation
            .acquisition_request
            .read(METADATA_LIMIT)?,
    )?;
    let bindings = &request["bindings"]["permit_bindings"];
    for (field, name) in [
        ("stage_manifest_sha256", "acquisition-manifest.json"),
        ("acquisition_plan_sha256", "acquisition-plan.json"),
    ] {
        let expected = bindings[field]
            .as_str()
            .ok_or("signed O07 input pin missing")?;
        if terminal[field] != expected {
            return Err("native acquisition input pin differs from signed authorization".into());
        }
        custody::pinned(&archive.join(name), expected, Mode::Private, DOCUMENT_LIMIT)?;
    }
    validate_admission(context, &terminal, &archive)?;
    let invocations = validate_operations(&context.wire_plan, &terminal, &archive)?;
    let peer = custody::pinned(
        &settlement.wire.path,
        &settlement.wire.sha256,
        Mode::PrivateBytes,
        DOCUMENT_LIMIT,
    )?;
    let summary = reconcile(
        &context.wire_plan,
        &peer,
        &archive,
        ledger,
        &invocations,
        observed.monotonic_elapsed_ms,
    )?;
    if terminal["physical_search_requests"] != summary.dispatched {
        return Err("verified native dispatches differ from terminal acquisition total".into());
    }
    let known_cost =
        summary.unresolved == 0 && matches!(settlement.cost, Cost::SyntheticNonBillable);
    let cost = if known_cost {
        json!({"status":"known","microusd":0})
    } else {
        json!({"status":"unknown","reason_code":if summary.unresolved>0 {"unresolved-dispatch"} else {"cost-evidence-unavailable"}})
    };
    let runtime_outcome = runtime_outcome(
        &summary,
        known_cost,
        terminal["status"] == "awaiting-independent-verification"
            && observed.exit_code == 0
            && summary.dispatched == context.wire_plan.requests.len() as u64,
    );
    let artifact = json!({"sha256":context.build.binary_sha256,
        "size_bytes":context.build.binary_bytes,"path":context.reservation.executable});
    let mut source = context.source.clone();
    source["schema_version"] = json!("1.0.0");
    source["receipt_kind"] = json!("native_source");
    source["plan_id"] = json!(context.reservation.plan_id);
    source["binary"] = artifact.clone();
    source["toolchain"] = context.toolchain.clone();
    source["configuration_sha256"] = json!(context.reservation.config.sha256);
    validate_source_receipt(source.clone())?;
    let mut runtime = json!({
        "schema_version":"1.0.0","receipt_kind":"native_runtime",
        "plan_id":context.reservation.plan_id,"run_id":context.reservation.run_id,
        "binary":artifact,"source":context.source,"toolchain":context.toolchain,
        "configuration":{"sha256":context.reservation.config.sha256,"redacted":true,"effective_keys":context.effective_keys},
        "authority":{"issuer":context.reservation.issuer,"reservation_id":context.reservation.reservation_id,
            "authorization_sha256":context.reservation_sha256,"scope":[OPERATION],"status":"authorized"},
        "clock":{"source":"system","started_unix_ms":observed.started_unix_ms,"finished_unix_ms":observed.finished_unix_ms,
            "monotonic_elapsed_ms":observed.monotonic_elapsed_ms,"deadline_unix_ms":context.reservation.deadline_unix_ms},
        "reservation":{"max_requests":context.reservation.max_requests,"max_cost_microusd":context.reservation.max_cost_microusd,
            "deadline_unix_ms":context.reservation.deadline_unix_ms},
        "accounting":{"requests_reserved":context.reservation.max_requests,"requests_dispatched":summary.dispatched,
            "requests_settled":summary.settled,"requests_unresolved":summary.unresolved,
            "requests_released":context.reservation.max_requests.checked_sub(summary.dispatched).ok_or("acquisition reservation exhausted")?,
            "cost_microusd_reserved":context.reservation.max_cost_microusd,"actual_cost":cost},
        "outcome":runtime_outcome,
    });
    if runtime_outcome == "failure" {
        runtime["failure"] = summary
            .failed
            .ok_or("known acquisition failure has no terminal evidence")?;
    }
    validate_runtime_receipt(runtime.clone())?;
    let runtime_raw = json_line(&runtime)?;
    let decision_time = operation::now_ms()?;
    if decision_time < settlement.settled_unix_ms {
        return Err("verification clock precedes independent acquisition settlement".into());
    }
    let status = match runtime_outcome {
        "accepted" => "passed",
        "failure" => "failed",
        _ => "unknown",
    };
    let qualification = json!({
        "schema_version":"1.0.0","plan_id":context.reservation.plan_id,
        "runtime_receipt_sha256":sha256_hex(&runtime_raw),"source_sha256":context.source["tree_sha256"],
        "checks":[
            {"check_id":"authenticated-acquisition-and-issuer","status":"passed","evidence_sha256":context.reservation_sha256},
            {"check_id":"conserved-native-and-peer-request-ledgers","status":"passed","evidence_sha256":settlement_pin.sha256},
            {"check_id":"complete-acquisition-with-known-cost","status":status,
                "evidence_sha256":observed.output_sha256},
        ],
        "outcome":runtime_outcome,
        "reason_codes":if runtime_outcome=="accepted" {vec![]} else {vec![runtime_outcome]},
        "decision_timestamp_unix_ms":decision_time,
    });
    validate_qualification_binding(qualification.clone(), &runtime_raw)?;
    json_line(&json!({
        "schema":"slopsearx-o08-native-acquisition-verification/1","operation":OPERATION,
        "source":source,"runtime":runtime,"qualification":qualification,
        "observation_sha256":observation_pin,"settlement_sha256":settlement_pin.sha256,
        "settled_unix_ms":settlement.settled_unix_ms,
        "signed_wire_plan_sha256":context.reservation.wire_plan.sha256,"wire_sha256":settlement.wire.sha256,
        "request_commitments":summary.commitments,"issuer_authenticated":true,"production_authority":false,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_archive_accepts_fractional_metadata_but_requires_exact_shape_and_counters() {
        let raw = b"{\"counter\":7,\"nullable\":null,\"snapshot\":{\"score\":1.25},\"timeout_seconds\":2.5}\n";
        let document = read_native_archive(raw).unwrap();
        assert_eq!(document["timeout_seconds"].as_f64(), Some(2.5));
        assert_eq!(document["snapshot"]["score"].as_f64(), Some(1.25));
        assert_eq!(
            native_optional_unsigned(&document, "counter").unwrap(),
            Some(7)
        );
        assert_eq!(
            native_optional_unsigned(&document, "nullable").unwrap(),
            None
        );
        assert!(native_optional_unsigned(&document, "missing").is_err());
        assert!(native_optional_unsigned(&document, "timeout_seconds").is_err());
        assert!(read_json::<Value>(raw).is_err());
        for corrupt in [
            b"{\"outer\":{\"score\":1.25,\"score\":1.25}}\n".as_slice(),
            b"{\"score\": 1.25}\n",
            b"{\"score\":1.25}",
            b"{\"score\":1.25}\n\n",
        ] {
            assert!(read_native_archive(corrupt).is_err());
        }
    }

    #[test]
    fn zero_dispatch_is_inconclusive_regardless_of_known_cost_or_completion() {
        let accounting = Accounting {
            dispatched: 0,
            settled: 0,
            unresolved: 0,
            failed: None,
            commitments: Vec::new(),
        };
        for known_cost in [false, true] {
            for complete in [false, true] {
                assert_eq!(
                    runtime_outcome(&accounting, known_cost, complete),
                    "inconclusive"
                );
            }
        }
    }

    #[test]
    #[ignore = "requires protected O08 scratch and the source-bound native ledger compiler"]
    fn sealed_zero_dispatch_distinguishes_empty_from_missing_private_payload() {
        let root = std::path::PathBuf::from(
            std::env::var_os("SSX_O08_EMPTY_ARCHIVE").expect("protected O08 scratch is required"),
        );
        let archive = root.join("sealed-zero");
        custody::fresh_output(&archive).unwrap();
        for name in ["peer.jsonl", "empty-response.bin"] {
            let pin = sha256_hex(b"");
            let path = archive.join(name);
            assert!(custody::pinned(&path, &pin, Mode::PrivateBytes, 1).is_err());
            custody::write_new(&archive, name, b"").unwrap();
            assert!(custody::pinned(&path, &pin, Mode::Private, 1).is_err());
            assert!(
                custody::pinned(&path, &pin, Mode::PrivateBytes, 1)
                    .unwrap()
                    .is_empty()
            );
        }
        let operations = (1..=13)
            .map(|index| format!("research-{index}"))
            .collect::<Vec<_>>();
        let plan = WirePlan {
            schema: WIRE_PLAN_SCHEMA.into(),
            requests: operations
                .iter()
                .map(|operation_id| ExpectedRequest {
                    id: format!("{operation_id}-openalex"),
                    operation_id: operation_id.clone(),
                    engine: "openalex".into(),
                    url: format!("https://api.openalex.org/works?search={operation_id}"),
                    native_headers: vec![
                        ("user-agent".into(), "synthetic-test".into()),
                        ("accept-encoding".into(), "gzip, deflate".into()),
                    ],
                })
                .collect(),
            operations,
        };
        check_wire_plan(&plan).unwrap();
        let stage = "12345678-1234-4567-8abc-123456789012";
        let manifest = json_line(&json!({"stage_uuid":stage})).unwrap();
        custody::write_new(&archive, "acquisition-manifest.json", &manifest).unwrap();
        let operator = std::env::var_os("SSX_O08_TEST_OPERATOR")
            .expect("the qualified native compiler is required");
        let compiled = std::process::Command::new(operator)
            .env_clear()
            .arg("compile-frozen-request-ledger")
            .arg(&archive)
            .arg(sha256_hex(&manifest))
            .arg("0")
            .output()
            .unwrap();
        assert!(
            compiled.status.success(),
            "{}",
            String::from_utf8_lossy(&compiled.stderr)
        );
        let ledger: Ledger = read_json(&compiled.stdout).unwrap();
        assert_eq!(ledger.schema, "coverage-frozen-request-ledger-index/1");
        assert_eq!(ledger.stage_uuid, stage);
        assert!(ledger.entries.is_empty());
        let peer = custody::pinned(
            &archive.join("peer.jsonl"),
            &sha256_hex(b""),
            Mode::PrivateBytes,
            1,
        )
        .unwrap();
        let accounting = reconcile(&plan, &peer, &archive, ledger, &BTreeMap::new(), 0).unwrap();
        assert_eq!(
            (
                accounting.dispatched,
                accounting.settled,
                accounting.unresolved
            ),
            (0, 0, 0)
        );
        assert!(accounting.commitments.is_empty());
        assert_eq!(runtime_outcome(&accounting, true, false), "inconclusive");
        assert_eq!(runtime_outcome(&accounting, false, false), "inconclusive");
    }
}
