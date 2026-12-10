//! Compile a registered capture schedule without acquiring a lease or making requests.
use super::{
    acquisition::valid_uuid,
    read_bounded,
    transport::{digest, is_digest},
};
use serde::{Deserialize, Serialize, de};
use serde_json::{Value, json, value::RawValue};
use ssx_application::{normalise_url, retrieval::classify_retrieval_url};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    path::Path,
};

const MAX_SOURCES: usize = 640;
const MAX_HEALTH_CALLS: usize = 1;
const MAX_OWNED_CALLS: usize = MAX_SOURCES + MAX_HEALTH_CALLS;
const MAX_URL_BYTES: usize = 4_096;
const MAX_TITLE_CHARS: usize = 4_096;
const MAX_CONTEXT_CHARS: usize = 8_000;
const MAX_SOURCE_CHUNK: usize = 20;
const MAX_RESPONSE_BYTES: usize = 2_000_000;
const REQUEST_TIMEOUT_SECONDS: usize = 30;
const STAGE_WALL_SECONDS: usize = 28_800;
// Allow all 640 rows at their registered size limits, including JSON escaping.
const MAX_MANIFEST_BYTES: usize = 40 * 1024 * 1024;
const MAX_PROTOCOL_BYTES: usize = 4 * 1024 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    candidate_endpoint_sha256: String,
    candidate_identity_sha256: String,
    cohorts_sha256: String,
    protocol_sha256: String,
    schema: String,
    source_revision: String,
    sources: Vec<Source>,
    stage: String,
    stage_uuid: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Source {
    engine: String,
    result_index: Box<RawValue>,
    source_id: String,
    task_id: String,
    title: String,
    url: Option<String>,
}

struct UniqueObject(BTreeMap<String, Box<RawValue>>);
impl<'de> Deserialize<'de> for UniqueObject {
    fn deserialize<D: de::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ObjectVisitor;
        impl<'de> de::Visitor<'de> for ObjectVisitor {
            type Value = UniqueObject;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("an object with unique capture protocol keys")
            }

            fn visit_map<M: de::MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                let mut values = BTreeMap::new();
                while let Some(key) = map.next_key::<String>()? {
                    if values.insert(key, map.next_value()?).is_some() {
                        return Err(de::Error::custom("duplicate capture protocol key"));
                    }
                }
                Ok(UniqueObject(values))
            }
        }
        deserializer.deserialize_map(ObjectVisitor)
    }
}

fn validate_protocol_json(raw: &RawValue, depth: usize) -> Result<(), String> {
    if depth > 100 {
        return Err("capture protocol JSON depth exceeded".into());
    }
    match raw.get().as_bytes().first() {
        Some(b'{') => {
            let object: UniqueObject =
                serde_json::from_str(raw.get()).map_err(|error| error.to_string())?;
            for child in object.0.values() {
                validate_protocol_json(child, depth + 1)?;
            }
        }
        Some(b'[') => {
            let values: Vec<Box<RawValue>> =
                serde_json::from_str(raw.get()).map_err(|error| error.to_string())?;
            for child in &values {
                validate_protocol_json(child, depth + 1)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn protocol_cohorts(bytes: &[u8]) -> Result<String, String> {
    let raw: Box<RawValue> = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    validate_protocol_json(&raw, 0)?;
    let protocol: Value = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    match protocol["schema"].as_str() {
        Some(
            "coverage-first-study-protocol/1"
            | "coverage-first-study-protocol/2"
            | "coverage-first-study-protocol/3",
        ) => {}
        Some("coverage-first-study-protocol/4") => {
            let quality = &protocol["quality"];
            if quality["useful_count_role"] != "diagnostic_only"
                || quality.get("useful_count_loss_allowed").is_some()
            {
                return Err("capture protocol useful-count policy mismatch".into());
            }
        }
        _ => return Err("unknown capture protocol schema".into()),
    }
    let capture = &protocol["capture"];
    let limits = [
        ("context_unicode_characters", MAX_CONTEXT_CHARS),
        ("max_health_calls", MAX_HEALTH_CALLS),
        ("max_owned_http_calls", MAX_OWNED_CALLS),
        ("max_owned_scrape_calls", MAX_SOURCES),
        ("source_chunk_maximum", MAX_SOURCE_CHUNK),
        ("response_bytes", MAX_RESPONSE_BYTES),
        ("retries", 0),
        ("timeout_seconds", REQUEST_TIMEOUT_SECONDS),
    ];
    if limits
        .into_iter()
        .any(|(key, expected)| capture[key].as_f64() != Some(expected as f64))
        || capture["one_attempt_per_distinct_public_url"] != true
        || protocol["phase_limits"]["stage_wall_seconds"].as_f64()
            != Some(STAGE_WALL_SECONDS as f64)
    {
        return Err("capture protocol limits mismatch".into());
    }
    protocol["cohorts_sha256"]
        .as_str()
        .filter(|sha256| is_digest(sha256))
        .map(str::to_owned)
        .ok_or_else(|| "invalid capture protocol cohorts pin".into())
}

fn valid_id(value: &str, limit: usize, punctuation: &[u8]) -> bool {
    let mut bytes = value.bytes();
    value.len() <= limit
        && bytes
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || punctuation.contains(&byte))
}

fn source_key(source: &Source) -> Option<String> {
    let url = source.url.as_deref()?;
    let decision = classify_retrieval_url(url);
    (decision.status == "ok"
        && matches!(decision.scheme.as_deref(), Some("http" | "https"))
        && decision.url.as_deref() == Some(url))
    .then(|| normalise_url(url))
}

fn operations(manifest: &Manifest) -> Result<(Vec<Value>, usize), String> {
    let mut ids = BTreeSet::new();
    let mut urls = BTreeSet::new();
    let mut identities = BTreeMap::new();
    let mut rows = Vec::with_capacity(manifest.sources.len());
    for (index, source) in manifest.sources.iter().enumerate() {
        let rank = source.result_index.get().as_bytes();
        if !valid_id(&source.task_id, 64, b"._-")
            || !valid_id(&source.source_id, 128, b"._:-")
            || !ids.insert((&source.task_id, &source.source_id))
            || !rank.first().is_some_and(|byte| matches!(byte, b'1'..=b'9'))
            || !rank.iter().all(u8::is_ascii_digit)
            || source
                .url
                .as_ref()
                .is_some_and(|url| url.len() > MAX_URL_BYTES)
            || source.title.chars().count() > MAX_TITLE_CHARS
            || source.engine.is_empty()
            || source.engine.chars().count() > 64
        {
            return Err("invalid or duplicate capture source row".into());
        }
        let key = source_key(source);
        let identity = (key.is_some(), key.as_deref().or(source.url.as_deref()));
        if identities
            .insert(
                &source.source_id,
                (identity.0, identity.1.map(str::to_owned)),
            )
            .is_some_and(|previous| (previous.0, previous.1.as_deref()) != identity)
        {
            return Err("capture source ID refers to conflicting URLs".into());
        }
        let (status, request) = match key {
            None => ("unsupported_url_not_attempted", None),
            Some(key) if urls.contains(&key) => ("duplicate_url_not_attempted", None),
            Some(key) => {
                urls.insert(key);
                let mut body = ssx_json::canonical_json_text(
                    &json!({"url": source.url, "formats": ["markdown"], "onlyMainContent": true})
                        .to_string(),
                    ssx_json::JsonProfile::Utf8Compact,
                )
                .map_err(|error| error.to_string())?;
                if !body.ends_with(b"\n") {
                    body.push(b'\n');
                }
                let sha256 = digest(&body);
                let body = String::from_utf8(body).map_err(|error| error.to_string())?;
                (
                    "pending",
                    Some(json!({
                        "method": "POST", "path": "/v2/scrape", "body_json": body,
                        "body_sha256": sha256,
                    })),
                )
            }
        };
        rows.push(json!({
            "sequence": index + 1,
            "operation_id": format!("source-{:04}", index + 1),
            "task_id": source.task_id,
            "source_id": source.source_id,
            "status": status,
            "request": request,
        }));
    }
    Ok((rows, urls.len()))
}

fn prepare(
    manifest_bytes: &[u8],
    manifest_pin: &str,
    protocol_bytes: &[u8],
    protocol_pin: &str,
) -> Result<Value, String> {
    if manifest_bytes.len() > MAX_MANIFEST_BYTES
        || protocol_bytes.len() > MAX_PROTOCOL_BYTES
        || !is_digest(manifest_pin)
        || !is_digest(protocol_pin)
        || digest(manifest_bytes) != manifest_pin
        || digest(protocol_bytes) != protocol_pin
    {
        return Err("capture manifest or protocol pin mismatch".into());
    }
    let protocol_cohorts = protocol_cohorts(protocol_bytes)?;
    let manifest: Manifest =
        serde_json::from_slice(manifest_bytes).map_err(|error| error.to_string())?;
    // These closed structs declare fields in Python's sorted order.
    let mut canonical = serde_json::to_vec(&manifest).map_err(|error| error.to_string())?;
    canonical.push(b'\n');
    if canonical != manifest_bytes
        || manifest.schema != "coverage-source-capture-manifest/1"
        || !matches!(manifest.stage.as_str(), "development" | "confirmation")
        || !valid_uuid(&manifest.stage_uuid)
        || manifest.source_revision.len() != 40
        || !manifest
            .source_revision
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        || manifest.protocol_sha256 != protocol_pin
        || manifest.cohorts_sha256 != protocol_cohorts
        || !is_digest(&manifest.candidate_identity_sha256)
        || !is_digest(&manifest.candidate_endpoint_sha256)
        || manifest.sources.len() > MAX_SOURCES
    {
        return Err("invalid capture manifest shape, bindings or limits".into());
    }
    let (operations, reserved_scrapes) = operations(&manifest)?;
    Ok(json!({
        "schema": "slopsearx-coverage-source-capture-schedule/1",
        "stage_uuid": manifest.stage_uuid,
        "stage": manifest.stage,
        "source_revision": manifest.source_revision,
        "source_manifest_sha256": manifest_pin,
        "protocol_sha256": protocol_pin,
        "cohorts_sha256": manifest.cohorts_sha256,
        "candidate_identity_sha256": manifest.candidate_identity_sha256,
        "candidate_endpoint_sha256": manifest.candidate_endpoint_sha256,
        "health": {"operation_id": "health", "method": "GET", "path": "/health"},
        "reserved_health_calls": MAX_HEALTH_CALLS,
        "reserved_scrape_calls": reserved_scrapes,
        "reserved_owned_calls": MAX_HEALTH_CALLS + reserved_scrapes,
        "request_timeout_seconds": REQUEST_TIMEOUT_SECONDS,
        "response_bytes_limit": MAX_RESPONSE_BYTES,
        "stage_wall_seconds": STAGE_WALL_SECONDS,
        "retries": 0,
        "provider_requests": 0,
        "execution_authorized": false,
        "quality_credit": false,
        "operations": operations,
    }))
}

pub(super) fn cli(
    manifest: &Path,
    manifest_pin: &str,
    protocol: &Path,
    protocol_pin: &str,
) -> Result<(), String> {
    let manifest = read_bounded(manifest, MAX_MANIFEST_BYTES)?;
    let protocol = read_bounded(protocol, MAX_PROTOCOL_BYTES)?;
    let schedule = prepare(&manifest, manifest_pin, &protocol, protocol_pin)?;
    let mut stdout = std::io::stdout().lock();
    serde_json::to_writer(&mut stdout, &schedule).map_err(|error| error.to_string())?;
    stdout.write_all(b"\n").map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROTOCOL: &[u8] = include_bytes!(
        "../../../../../docs/experiments/evidence/coverage-first-study/protocol.json"
    );

    fn canonical(value: &Value) -> Vec<u8> {
        let mut raw =
            ssx_json::canonical_json_text(&value.to_string(), ssx_json::JsonProfile::Utf8Compact)
                .unwrap();
        if !raw.ends_with(b"\n") {
            raw.push(b'\n');
        }
        raw
    }

    fn row(task: &str, source: &str, url: Option<&str>) -> Value {
        json!({
            "engine":"wikipedia", "result_index":1, "source_id":source,
            "task_id":task, "title":"example", "url":url,
        })
    }

    fn manifest(protocol: &[u8], sources: Vec<Value>) -> Value {
        let raw: Value = serde_json::from_slice(protocol).unwrap();
        json!({
            "candidate_endpoint_sha256":"a".repeat(64),
            "candidate_identity_sha256":"b".repeat(64),
            "cohorts_sha256": raw["cohorts_sha256"],
            "protocol_sha256":digest(protocol),
            "schema":"coverage-source-capture-manifest/1",
            "source_revision":"c".repeat(40),
            "sources":sources,
            "stage":"development",
            "stage_uuid":"f611a79a-9eef-46f4-b211-3d4d394e9e21",
        })
    }

    fn compile(value: &Value, protocol: &[u8]) -> Result<Value, String> {
        let bytes = canonical(value);
        prepare(&bytes, &digest(&bytes), protocol, &digest(protocol))
    }

    #[test]
    fn capture_schedule_preserves_order_bodies_and_reserved_calls() {
        let value = manifest(
            PROTOCOL,
            vec![
                row(
                    "D01",
                    "shared",
                    Some("https://example.com/A?utm_source=feed"),
                ),
                row("D02", "shared", Some("https://example.com/A")),
                row("D01", "unsupported", Some("http://127.0.0.1/test")),
                row("D01", "later", Some("https://example.org/next")),
                row("D01", "missing", None),
            ],
        );
        let schedule = compile(&value, PROTOCOL).unwrap();
        let rows = schedule["operations"].as_array().unwrap();
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0]["operation_id"], "source-0001");
        assert_eq!(rows[1]["status"], "duplicate_url_not_attempted");
        assert!(rows[1]["request"].is_null());
        assert_eq!(rows[2]["status"], "unsupported_url_not_attempted");
        assert_eq!(rows[3]["operation_id"], "source-0004");
        assert!(rows[4]["request"].is_null());
        let body = "{\"formats\":[\"markdown\"],\"onlyMainContent\":true,\"url\":\"https://example.com/A?utm_source=feed\"}\n";
        assert_eq!(rows[0]["request"]["body_json"], body);
        assert_eq!(rows[0]["request"]["body_sha256"], digest(body.as_bytes()));
        assert_eq!(schedule["reserved_health_calls"], 1);
        assert_eq!(schedule["reserved_scrape_calls"], 2);
        assert_eq!(schedule["reserved_owned_calls"], 3);
        assert_eq!(schedule["provider_requests"], 0);
        assert_eq!(schedule["execution_authorized"], false);
    }

    #[test]
    fn capture_schedule_rejects_unpinned_or_unregistered_inputs() {
        let base = manifest(
            PROTOCOL,
            vec![row("D01", "one", Some("https://example.com/"))],
        );
        let canonical_manifest = canonical(&base);
        assert!(
            prepare(
                &canonical_manifest,
                &"0".repeat(64),
                PROTOCOL,
                &digest(PROTOCOL)
            )
            .is_err()
        );
        let noncanonical = serde_json::to_vec_pretty(&base).unwrap();
        assert!(
            prepare(
                &noncanonical,
                &digest(&noncanonical),
                PROTOCOL,
                &digest(PROTOCOL)
            )
            .is_err()
        );

        let mut wrong_cohorts = base.clone();
        wrong_cohorts["cohorts_sha256"] = json!("d".repeat(64));
        assert!(compile(&wrong_cohorts, PROTOCOL).is_err());
        let mut bad_limit: Value = serde_json::from_slice(PROTOCOL).unwrap();
        bad_limit["capture"]["retries"] = json!(1);
        let bad_limit = canonical(&bad_limit);
        assert!(compile(&manifest(&bad_limit, vec![]), &bad_limit).is_err());
        let mut duplicate_protocol = PROTOCOL
            .iter()
            .copied()
            .skip_while(|byte| byte.is_ascii_whitespace())
            .collect::<Vec<_>>();
        duplicate_protocol.splice(1..1, b"\"capture\":{},".iter().copied());
        assert!(protocol_cohorts(&duplicate_protocol).is_err());

        let conflict = manifest(
            PROTOCOL,
            vec![
                row("D01", "shared", Some("https://example.com/")),
                row("D02", "shared", Some("https://example.org/")),
            ],
        );
        assert!(compile(&conflict, PROTOCOL).is_err());
        let duplicate = manifest(PROTOCOL, vec![row("D01", "shared", None); 2]);
        assert!(compile(&duplicate, PROTOCOL).is_err());
        let overflow = manifest(
            PROTOCOL,
            (0..=MAX_SOURCES)
                .map(|index| row("D01", &format!("s{index}"), None))
                .collect(),
        );
        assert!(compile(&overflow, PROTOCOL).is_err());
        assert_eq!(
            compile(&manifest(PROTOCOL, vec![]), PROTOCOL).unwrap()["reserved_owned_calls"],
            1
        );
    }
}
