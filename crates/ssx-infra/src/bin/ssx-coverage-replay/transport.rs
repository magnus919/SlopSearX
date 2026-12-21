//! Strict, offline replay for the four frozen coverage-study adapters.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use reqwest::{
    Method, Url,
    header::{HeaderMap, HeaderName, HeaderValue},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use ssx_infra::http::{Error, ExchangeFuture, Request, Response, Transport};
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

const SCHEMA: &str = "slopsearx-coverage-engine-replay/1";
pub(super) const MAX_BUNDLE_BYTES: usize = 32 * 1024 * 1024;
const MAX_SCENARIOS: usize = 4096;
const REQUEST_HEADERS: &[&str] = &["accept", "accept-encoding", "content-type", "user-agent"];
const RESPONSE_HEADERS: &[&str] = &[
    "cache-control",
    "content-encoding",
    "content-type",
    "etag",
    "last-modified",
    "location",
];

type BundleResult<T> = std::result::Result<T, &'static str>;

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    RecordedReplay,
    SyntheticScenario,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Bundle {
    schema: String,
    mode: Mode,
    scenarios: Vec<Scenario>,
    capture: Option<Capture>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Capture {
    capture_id: String,
    captured_at: String,
    source_digest: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub(super) enum Engine {
    Github,
    Arxiv,
    Openalex,
    Wikipedia,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Scenario {
    scenario_id: String,
    engine: Engine,
    request: ExpectedRequest,
    outcome: Outcome,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExpectedRequest {
    method: String,
    url: String,
    #[serde(default)]
    headers: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Outcome {
    Http {
        status_code: u16,
        headers: BTreeMap<String, String>,
        body_base64: String,
        body_sha256: String,
    },
    Timeout,
    ConnectionError,
    Incomplete,
}

#[derive(Hash, PartialEq, Eq)]
struct RequestKey {
    method: Method,
    host: String,
    port: Option<u16>,
    path: String,
    query: Vec<(String, String)>,
}

impl RequestKey {
    fn new(method: Method, url: &Url) -> BundleResult<Self> {
        let host = url.host_str().ok_or("request-url-invalid")?;
        if url.scheme() != "https"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err("request-url-invalid");
        }
        let mut query: Vec<_> = url.query_pairs().into_owned().collect();
        if query.iter().any(|(key, _)| credential_name(key)) {
            return Err("request-credential-query-forbidden");
        }
        query.sort_unstable();
        Ok(Self {
            method,
            host: host.to_ascii_lowercase(),
            port: url.port(),
            path: url.path().to_owned(),
            query,
        })
    }
}

pub(super) fn credential_name(name: &str) -> bool {
    name.split(['-', '_']).any(|word| {
        [
            "key",
            "apikey",
            "subscriptionkey",
            "token",
            "accesstoken",
            "secret",
            "auth",
            "authorization",
            "credential",
            "password",
            "passwd",
        ]
        .iter()
        .any(|denied| word.eq_ignore_ascii_case(denied))
    })
}

pub(super) fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub(super) fn is_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn headers(values: BTreeMap<String, String>, allow: &[&str]) -> BundleResult<HeaderMap> {
    let mut out = HeaderMap::new();
    for (name, value) in values {
        let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| "header-name-invalid")?;
        if !allow.contains(&name.as_str()) {
            return Err("header-not-allowlisted");
        }
        let value = HeaderValue::from_str(&value).map_err(|_| "header-value-invalid")?;
        if out.insert(name, value).is_some() {
            return Err("duplicate-header");
        }
    }
    Ok(out)
}

struct Pending {
    id: String,
    headers: HeaderMap,
    response: Result<Response, Error>,
}

struct State {
    pending: HashMap<(Engine, RequestKey), VecDeque<Pending>>,
    consumed: Vec<String>,
}

#[derive(Serialize)]
pub struct ReplayReceipt {
    pub bundle_sha256: String,
    pub mode: Mode,
    pub consumed_scenario_ids: Vec<String>,
    pub unused_scenario_ids: Vec<String>,
    pub denied_requests: usize,
    pub quality_credit: bool,
}

/// A caller-owned transport. Missing, invalid, and exhausted requests cannot
/// fall back to a live HTTP client.
pub struct EngineReplay {
    bundle_sha256: String,
    mode: Mode,
    scenario_ids: Vec<String>,
    state: Mutex<State>,
    denied_requests: AtomicUsize,
}

impl EngineReplay {
    pub fn from_bytes(raw: &[u8], expected_sha256: &str) -> BundleResult<Self> {
        Self::decode(raw, expected_sha256, false)
    }

    pub(super) fn from_stage_bytes(raw: &[u8], expected_sha256: &str) -> BundleResult<Self> {
        Self::decode(raw, expected_sha256, true)
    }

    fn decode(raw: &[u8], expected_sha256: &str, allow_empty: bool) -> BundleResult<Self> {
        if raw.len() > MAX_BUNDLE_BYTES {
            return Err("bundle-byte-limit");
        }
        if !is_digest(expected_sha256) {
            return Err("bundle-pin-invalid");
        }
        let bundle_sha256 = digest(raw);
        if bundle_sha256 != expected_sha256 {
            return Err("bundle-hash-mismatch");
        }
        let document: serde_json::Value =
            serde_json::from_slice(raw).map_err(|_| "bundle-json-invalid")?;
        if serde_json::to_vec(&document).map_err(|_| "bundle-json-invalid")? != raw {
            return Err("bundle-not-canonical");
        }
        let has_capture = document.get("capture").is_some();
        let bundle: Bundle = serde_json::from_slice(raw).map_err(|_| "bundle-shape-invalid")?;
        if bundle.schema != SCHEMA || (!allow_empty && bundle.scenarios.is_empty()) {
            return Err("bundle-version-or-scenarios-invalid");
        }
        match (bundle.mode, bundle.capture, has_capture) {
            (Mode::RecordedReplay, Some(capture), true)
                if !capture.capture_id.is_empty() && is_digest(&capture.source_digest) =>
            {
                if capture.captured_at.parse::<jiff::Timestamp>().is_err()
                    && capture
                        .captured_at
                        .parse::<jiff::civil::DateTime>()
                        .is_err()
                {
                    return Err("recorded-capture-time-invalid");
                }
            }
            (Mode::SyntheticScenario, None, false) => {}
            _ => return Err("bundle-capture-invalid"),
        }
        if bundle.scenarios.len() > MAX_SCENARIOS {
            return Err("bundle-scenario-limit");
        }
        let mut ids = HashSet::new();
        let mut scenario_ids = Vec::new();
        let mut pending: HashMap<_, VecDeque<_>> = HashMap::new();
        for scenario in bundle.scenarios {
            if scenario.scenario_id.is_empty() || !ids.insert(scenario.scenario_id.clone()) {
                return Err("scenario-id-invalid");
            }
            let method =
                Method::from_bytes(scenario.request.method.to_ascii_uppercase().as_bytes())
                    .map_err(|_| "request-method-invalid")?;
            let url = Url::parse(&scenario.request.url).map_err(|_| "request-url-invalid")?;
            let key = RequestKey::new(method, &url)?;
            let expected_headers = headers(scenario.request.headers, REQUEST_HEADERS)?;
            let response = match scenario.outcome {
                Outcome::Http {
                    status_code,
                    headers: fields,
                    body_base64,
                    body_sha256,
                } => {
                    if !(100..=599).contains(&status_code) {
                        return Err("scenario-status-invalid");
                    }
                    let body = STANDARD
                        .decode(body_base64)
                        .map_err(|_| "scenario-body-invalid")?;
                    if body_sha256 != digest(&body) {
                        return Err("scenario-body-hash-mismatch");
                    }
                    Ok(Response {
                        status: status_code,
                        url,
                        headers: headers(fields, RESPONSE_HEADERS)?,
                        body,
                    })
                }
                Outcome::Timeout => Err(Error::Deadline),
                Outcome::ConnectionError => Err(Error::Network),
                Outcome::Incomplete => Err(Error::InvalidResponse),
            };
            scenario_ids.push(scenario.scenario_id.clone());
            pending
                .entry((scenario.engine, key))
                .or_default()
                .push_back(Pending {
                    id: scenario.scenario_id,
                    headers: expected_headers,
                    response,
                });
        }
        Ok(Self {
            bundle_sha256,
            mode: bundle.mode,
            scenario_ids,
            denied_requests: AtomicUsize::default(),
            state: Mutex::new(State {
                pending,
                consumed: Vec::new(),
            }),
        })
    }

    pub fn receipt(&self) -> ReplayReceipt {
        let state = self.state.lock().expect("replay state mutex");
        let consumed: HashSet<_> = state.consumed.iter().collect();
        ReplayReceipt {
            bundle_sha256: self.bundle_sha256.clone(),
            mode: self.mode,
            consumed_scenario_ids: state.consumed.clone(),
            unused_scenario_ids: self
                .scenario_ids
                .iter()
                .filter(|id| !consumed.contains(id))
                .cloned()
                .collect(),
            denied_requests: self.denied_requests.load(Ordering::Relaxed),
            quality_credit: false,
        }
    }

    pub fn for_engine(self: &Arc<Self>, engine: Engine) -> Arc<dyn Transport> {
        Arc::new(ScopedReplay {
            replay: self.clone(),
            engine,
        })
    }

    fn take(&self, engine: Engine, request: Request) -> Result<Result<Response, Error>, Error> {
        if request
            .headers
            .keys()
            .any(|name| credential_name(name.as_str()))
        {
            return Err(Error::InvalidRequest);
        }
        let key =
            RequestKey::new(request.method, &request.url).map_err(|_| Error::InvalidRequest)?;
        let mut state = self.state.lock().expect("replay state mutex");
        let queue = state
            .pending
            .get_mut(&(engine, key))
            .ok_or(Error::InvalidRequest)?;
        let next = queue.front().ok_or(Error::InvalidRequest)?;
        if !next.headers.iter().all(|(name, value)| {
            let values = request.headers.get_all(name);
            let mut received = values.iter();
            received.next() == Some(value) && received.next().is_none()
        }) {
            return Err(Error::InvalidRequest);
        }
        let next = queue.pop_front().expect("checked replay head");
        state.consumed.push(next.id);
        Ok(next.response.map(|mut response| {
            response.url = request.url;
            response
        }))
    }
}

struct ScopedReplay {
    replay: Arc<EngineReplay>,
    engine: Engine,
}

impl Transport for ScopedReplay {
    fn exchange(&self, request: Request) -> ExchangeFuture<'_> {
        Box::pin(async move {
            match self.replay.take(self.engine, request) {
                Ok(outcome) => outcome,
                Err(error) => {
                    self.replay.denied_requests.fetch_add(1, Ordering::Relaxed);
                    Err(error)
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn bundle(scenarios: Vec<Value>) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "schema": SCHEMA,
            "mode": "synthetic-scenario",
            "scenarios": scenarios,
        }))
        .unwrap()
    }

    fn fixture(id: &str, outcome: Value) -> Value {
        json!({
            "scenario_id": id,
            "engine": "wikipedia",
            "request": {
                "method": "get",
                "url": "https://replay.example/?q=fixture&limit=1",
                "headers": {"accept": "application/json"}
            },
            "outcome": outcome,
        })
    }

    fn response() -> Value {
        let body = b"[]";
        json!({
            "kind": "http",
            "status_code": 200,
            "headers": {"content-type": "application/json"},
            "body_base64": STANDARD.encode(body),
            "body_sha256": digest(body),
        })
    }

    fn request() -> Request {
        let mut request = Request::get("https://replay.example/?limit=1&q=fixture").unwrap();
        request
            .headers
            .insert("accept", HeaderValue::from_static("application/json"));
        request
    }

    #[tokio::test]
    async fn match_once_in_request_order_and_record_outcomes() {
        let raw = bundle(vec![
            fixture("response", response()),
            fixture("timeout", json!({"kind": "timeout"})),
            fixture("connection", json!({"kind": "connection_error"})),
            fixture("incomplete", json!({"kind": "incomplete"})),
        ]);
        let replay = Arc::new(EngineReplay::from_bytes(&raw, &digest(&raw)).unwrap());
        let transport = replay.for_engine(Engine::Wikipedia);
        let wrong_engine = replay.for_engine(Engine::Github);
        assert!(matches!(
            wrong_engine.exchange(request()).await,
            Err(Error::InvalidRequest)
        ));
        let mut unwanted = request();
        unwanted
            .headers
            .insert("authorization", HeaderValue::from_static("forbidden"));
        assert!(matches!(
            transport.exchange(unwanted).await,
            Err(Error::InvalidRequest)
        ));
        let mut mismatched = request();
        mismatched.headers.clear();
        assert!(matches!(
            transport.exchange(mismatched).await,
            Err(Error::InvalidRequest)
        ));
        assert_eq!(replay.receipt().unused_scenario_ids.len(), 4);
        let reply = transport.exchange(request()).await.unwrap();
        assert_eq!((reply.status, reply.body.as_slice()), (200, &b"[]"[..]));
        assert!(matches!(
            transport.exchange(request()).await,
            Err(Error::Deadline)
        ));
        assert!(matches!(
            transport.exchange(request()).await,
            Err(Error::Network)
        ));
        assert!(matches!(
            transport.exchange(request()).await,
            Err(Error::InvalidResponse)
        ));
        assert!(matches!(
            transport.exchange(request()).await,
            Err(Error::InvalidRequest)
        ));
        let receipt = replay.receipt();
        assert_eq!(
            receipt.consumed_scenario_ids,
            ["response", "timeout", "connection", "incomplete"]
        );
        assert!(receipt.unused_scenario_ids.is_empty());
        assert_eq!(receipt.denied_requests, 4);
        assert!(!receipt.quality_credit);

        const OPENALEX: &str = "https://replay.example/works?search=test";
        let body = br#"{"results":[]}"#;
        let mut row = fixture("header-match", response());
        row["engine"] = json!("openalex");
        row["request"]["url"] = json!(OPENALEX);
        row["outcome"]["body_base64"] = json!(STANDARD.encode(body));
        row["outcome"]["body_sha256"] = json!(digest(body));
        let raw = bundle(vec![row]);
        let replay = Arc::new(EngineReplay::from_bytes(&raw, &digest(&raw)).unwrap());
        let transport = replay.for_engine(Engine::Openalex);
        let mut request = Request::get(OPENALEX).unwrap();
        request
            .headers
            .insert("accept", HeaderValue::from_static("text/plain"));
        assert!(matches!(
            transport.exchange(request).await,
            Err(Error::InvalidRequest)
        ));
        let untouched = replay.receipt();
        assert!(untouched.consumed_scenario_ids.is_empty());
        assert_eq!(untouched.unused_scenario_ids, ["header-match"]);
        let mut request = Request::get(OPENALEX).unwrap();
        request
            .headers
            .insert("accept", HeaderValue::from_static("application/json"));
        let reply = transport.exchange(request).await.unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&reply.body).unwrap(),
            json!({"results": []})
        );
        assert_eq!(replay.receipt().consumed_scenario_ids, ["header-match"]);
    }

    #[tokio::test]
    async fn empty_stage_bundle_denies_any_exchange() {
        let raw = bundle(Vec::new());
        let pin = digest(&raw);
        assert!(matches!(
            EngineReplay::from_bytes(&raw, &pin),
            Err("bundle-version-or-scenarios-invalid")
        ));
        let replay = Arc::new(EngineReplay::from_stage_bytes(&raw, &pin).unwrap());
        assert!(matches!(
            replay.for_engine(Engine::Github).exchange(request()).await,
            Err(Error::InvalidRequest)
        ));
        let receipt = replay.receipt();
        assert_eq!(receipt.denied_requests, 1);
        assert!(receipt.unused_scenario_ids.is_empty());
        assert!(receipt.consumed_scenario_ids.is_empty());
    }

    #[test]
    fn reject_tampered_and_unbound_fixtures_before_any_exchange() {
        let raw = bundle(vec![fixture("response", response())]);
        assert!(matches!(
            EngineReplay::from_bytes(&raw, &"0".repeat(64)),
            Err("bundle-hash-mismatch")
        ));
        let mut tampered = fixture("response", response());
        tampered["outcome"]["body_sha256"] = json!("0".repeat(64));
        let tampered_bytes = bundle(vec![tampered]);
        assert!(matches!(
            EngineReplay::from_bytes(&tampered_bytes, &digest(&tampered_bytes)),
            Err("scenario-body-hash-mismatch")
        ));
        for name in ["client_secret", "subscription-key", "access_token"] {
            let mut prohibited = fixture("response", response());
            prohibited["request"]["url"] = json!(format!("https://replay.example/?{name}=hidden"));
            let raw = bundle(vec![prohibited]);
            assert!(matches!(
                EngineReplay::from_bytes(&raw, &digest(&raw)),
                Err("request-credential-query-forbidden")
            ));
        }

        for name in [
            "x-api-key",
            "x-auth-token",
            "x-github-token",
            "subscription-key",
            "x-custom-context",
        ] {
            let mut prohibited = fixture("response", response());
            prohibited["request"]["headers"][name] = json!("fixture");
            let raw = bundle(vec![prohibited]);
            assert!(matches!(
                EngineReplay::from_bytes(&raw, &digest(&raw)),
                Err("header-not-allowlisted")
            ));
        }

        for name in ["x-api-key", "x-auth-token", "x-github-token"] {
            let mut prohibited = fixture("response", response());
            prohibited["outcome"]["headers"][name] = json!("fixture");
            let raw = bundle(vec![prohibited]);
            assert!(matches!(
                EngineReplay::from_bytes(&raw, &digest(&raw)),
                Err("header-not-allowlisted")
            ));
        }

        let mut recorded: Value = serde_json::from_slice(&raw).unwrap();
        recorded["mode"] = json!("recorded-replay");
        let without_capture = serde_json::to_vec(&recorded).unwrap();
        assert!(matches!(
            EngineReplay::from_bytes(&without_capture, &digest(&without_capture)),
            Err("bundle-capture-invalid")
        ));
        recorded["capture"] = json!({
            "capture_id": "sanitized-capture-1",
            "captured_at": "2026-10-14T00:00:00Z",
            "source_digest": "a".repeat(64)
        });
        let with_capture = serde_json::to_vec(&recorded).unwrap();
        let receipt = EngineReplay::from_bytes(&with_capture, &digest(&with_capture))
            .unwrap()
            .receipt();
        assert!(matches!(receipt.mode, Mode::RecordedReplay));
        assert!(!receipt.quality_credit);
    }
}
