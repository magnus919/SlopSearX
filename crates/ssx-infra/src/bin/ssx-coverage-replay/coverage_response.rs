//! Validate recorded coverage predictions and replay the registered selection.
use super::{
    coverage_request::{self, LEVELS, SelectionInput},
    response_archive::read_archive,
};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, MapAccess, Visitor},
};
use serde_json::{Value, value::RawValue};
use ssx_application::rerank::MODEL;
use ssx_json::{Map, Number};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    io::Write,
    marker::PhantomData,
    path::Path,
};

const TOLERANCE: f64 = 1e-6;
const MIN_USEFUL_SCORE: f64 = 5.0;
const UNIT_MASS: i32 = 1000;

#[derive(Serialize)]
#[serde(transparent)]
pub(super) struct UniqueMap<V>(pub(super) Map<String, V>);

impl<'de, V: Deserialize<'de>> Deserialize<'de> for UniqueMap<V> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct UniqueVisitor<V>(PhantomData<V>);
        impl<'de, V: Deserialize<'de>> Visitor<'de> for UniqueVisitor<V> {
            type Value = UniqueMap<V>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an object with unique keys")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Self::Value, A::Error> {
                let mut entries = Map::new();
                while let Some((key, value)) = access.next_entry()? {
                    if entries.insert(key, value).is_some() {
                        return Err(de::Error::custom("duplicate response key"));
                    }
                }
                Ok(UniqueMap(entries))
            }
        }
        deserializer.deserialize_map(UniqueVisitor(PhantomData))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Response {
    model: String,
    answers: UniqueMap<Box<RawValue>>,
    usage: Usage,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Usage {
    input_tokens: Number,
    output_tokens: Number,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Score {
    #[serde(rename = "type", skip_serializing)]
    kind: String,
    score: Number,
    legend: UniqueMap<String>,
    probabilities: UniqueMap<Number>,
    confidence: Number,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    #[serde(rename = "type", skip_serializing)]
    kind: String,
    choice: String,
    probabilities: UniqueMap<Number>,
    confidence: Number,
}

#[derive(Serialize)]
struct ScoreAudit {
    #[serde(flatten)]
    answer: Score,
    mean_validation: &'static str,
}

#[derive(Serialize)]
#[serde(untagged)]
enum EffectiveProfile {
    Unknown(&'static str),
    Facets(Vec<String>),
}

#[derive(Serialize)]
struct ProfileAudit {
    #[serde(flatten)]
    answer: Profile,
    tied_maximum: bool,
    effective_profile: EffectiveProfile,
}

#[derive(Serialize)]
struct UnreservedFacet<'a> {
    facet_id: &'a str,
    reason: &'static str,
}

#[derive(Serialize)]
struct Audit<'a> {
    scores: BTreeMap<&'a str, f64>,
    score_audit: BTreeMap<&'a str, ScoreAudit>,
    profiles: BTreeMap<&'a str, ProfileAudit>,
    reserved_facets: BTreeMap<&'a str, &'a str>,
    unreserved_facets: Vec<UnreservedFacet<'a>>,
    unknown_profile_ids: Vec<&'a str>,
    none_profile_ids: Vec<&'a str>,
    usage: Usage,
}

struct Selection<'a> {
    ordered_ids: Vec<&'a str>,
    reason: &'static str,
    audit: Audit<'a>,
}

fn in_range(value: &Number, maximum: f64) -> Option<f64> {
    value.as_f64().filter(|n| (0.0..=maximum).contains(n))
}

fn valid_token_count(value: &Number) -> bool {
    let raw = value.as_str();
    raw.len() <= 4300 && raw.bytes().all(|byte| byte.is_ascii_digit())
}

fn stable_sum(values: impl IntoIterator<Item = f64>) -> f64 {
    // Match the reference sum for the finite, nonnegative inputs in this parser.
    let mut sum = 0.0_f64;
    let mut correction = 0.0;
    for value in values {
        let next = sum + value;
        correction += if sum.abs() >= value.abs() {
            (sum - next) + value
        } else {
            (value - next) + sum
        };
        sum = next;
    }
    sum + correction
}

fn displayed_interval(value: f64, maximum: i32) -> Option<(i32, i32)> {
    let hundredths = (value * 100.0).round() as i32;
    let center = f64::from(hundredths) / 100.0;
    if !(center.next_down()..=center.next_up()).contains(&value) {
        return None;
    }
    let units = hundredths * 10;
    Some(((units - 5).max(0), (units + 5).min(maximum)))
}

fn score_mean_feasible(score: f64, probabilities: &[f64]) -> Option<bool> {
    let (score_low, score_high) = displayed_interval(score, 9 * UNIT_MASS)?;
    let intervals: Vec<_> = probabilities
        .iter()
        .map(|&value| displayed_interval(value, UNIT_MASS))
        .collect::<Option<_>>()?;
    let remaining = UNIT_MASS - intervals.iter().map(|&(low, _)| low).sum::<i32>();
    let capacity = intervals.iter().map(|&(low, high)| high - low).sum::<i32>();
    if !(0..=capacity).contains(&remaining) {
        return Some(false);
    }
    let base: i32 = intervals
        .iter()
        .zip(0..)
        .map(|(&(low, _), level)| low * level)
        .sum();
    let extreme = |levels: &mut dyn Iterator<Item = usize>| {
        let mut mass = remaining;
        let mut mean = base;
        for level in levels {
            let (low, high) = intervals[level];
            let added = (high - low).min(mass);
            mean += added * level as i32;
            mass -= added;
        }
        mean
    };
    Some(extreme(&mut (0..10)) <= score_high && extreme(&mut (0..10).rev()) >= score_low)
}

fn profile_mass_feasible(probabilities: &[f64]) -> Option<bool> {
    let ranges: Vec<_> = probabilities
        .iter()
        .map(|&value| displayed_interval(value, UNIT_MASS))
        .collect::<Option<_>>()?;
    Some(
        ranges.iter().map(|&(low, _)| low).sum::<i32>() <= UNIT_MASS
            && ranges.iter().map(|&(_, high)| high).sum::<i32>() >= UNIT_MASS,
    )
}

fn check_score(raw: &RawValue) -> Option<(f64, ScoreAudit)> {
    let answer: Score = serde_json::from_str(raw.get()).ok()?;
    if answer.kind != "score" || answer.legend.0.len() != 10 || answer.probabilities.0.len() != 10 {
        return None;
    }
    let score = in_range(&answer.score, 9.0)?;
    in_range(&answer.confidence, 1.0)?;
    let mut by_level = Vec::with_capacity(10);
    for (level, label) in LEVELS.iter().enumerate() {
        let key = level.to_string();
        if answer.legend.0.get(&key).map(String::as_str) != Some(*label) {
            return None;
        }
        by_level.push(in_range(answer.probabilities.0.get(&key)?, 1.0)?);
    }
    // Use response order for floating-point sums, as in the reference parser.
    let pairs: Vec<_> = answer
        .probabilities
        .0
        .keys()
        .map(|key| {
            let level: usize = key.parse().expect("validated level inventory");
            (level, by_level[level])
        })
        .collect();
    let mass = stable_sum(pairs.iter().map(|&(_, probability)| probability));
    let mean = stable_sum(
        pairs
            .iter()
            .map(|&(level, probability)| level as f64 * probability),
    );
    let delta = (score - mean).abs();
    let mean_validation = if (mass - 1.0).abs() > TOLERANCE || delta > TOLERANCE {
        if !score_mean_feasible(score, &by_level)? {
            return None;
        }
        "hundredth-rounding-interval"
    } else if delta == 0.0 {
        "exact"
    } else {
        "within-tolerance"
    };
    Some((
        score,
        ScoreAudit {
            answer,
            mean_validation,
        },
    ))
}

fn check_profile(raw: &RawValue, options: &BTreeSet<String>) -> Option<ProfileAudit> {
    let answer: Profile = serde_json::from_str(raw.get()).ok()?;
    if answer.kind != "choice"
        || !options.contains(&answer.choice)
        || answer.probabilities.0.len() != options.len()
        || !answer
            .probabilities
            .0
            .keys()
            .all(|key| options.contains(key))
    {
        return None;
    }
    in_range(&answer.confidence, 1.0)?;
    let probabilities: Vec<_> = answer
        .probabilities
        .0
        .values()
        .map(|value| in_range(value, 1.0))
        .collect::<Option<_>>()?;
    let mass = stable_sum(probabilities.iter().copied());
    if (mass - 1.0).abs() > TOLERANCE && !profile_mass_feasible(&probabilities)? {
        return None;
    }
    let maximum = probabilities.iter().copied().fold(0.0_f64, f64::max);
    let tolerance = if maximum > 0.0 {
        maximum - maximum.next_down()
    } else {
        0.0
    };
    let winner = in_range(answer.probabilities.0.get(&answer.choice)?, 1.0)?;
    if maximum - winner > tolerance {
        return None;
    }
    let tied_maximum = probabilities
        .iter()
        .filter(|&&value| maximum - value <= tolerance)
        .count()
        > 1;
    let effective_profile = if tied_maximum || answer.choice == "unknown" {
        EffectiveProfile::Unknown("unknown")
    } else if answer.choice == "none" {
        EffectiveProfile::Facets(Vec::new())
    } else {
        let facets = answer
            .choice
            .strip_prefix("facets:")?
            .split(',')
            .map(str::to_owned)
            .collect();
        EffectiveProfile::Facets(facets)
    };
    Some(ProfileAudit {
        answer,
        tied_maximum,
        effective_profile,
    })
}

fn select<'a>(body: &[u8], input: &'a SelectionInput) -> Option<Selection<'a>> {
    let response: Response = serde_json::from_slice(body).ok()?;
    if response.model != MODEL
        || response.answers.0.len() != input.candidate_ids.len() * 2
        || !valid_token_count(&response.usage.input_tokens)
        || !valid_token_count(&response.usage.output_tokens)
    {
        return None;
    }
    let mut scores = BTreeMap::new();
    let mut score_audit = BTreeMap::new();
    let mut profiles = BTreeMap::new();
    for id in &input.candidate_ids {
        let (score, score_record) = check_score(response.answers.0.get(&format!("score:{id}"))?)?;
        let profile = check_profile(
            response.answers.0.get(&format!("profile:{id}"))?,
            &input.options,
        )?;
        scores.insert(id.as_str(), score);
        score_audit.insert(id.as_str(), score_record);
        profiles.insert(id.as_str(), profile);
    }

    let mut ranked: Vec<_> = input.candidate_ids.iter().map(String::as_str).collect();
    // Request compilation already sorted cards by the registered tie key.
    ranked.sort_by(|left, right| {
        scores[right]
            .partial_cmp(&scores[left])
            .expect("finite scores")
    });
    let mut reserved_facets = BTreeMap::new();
    let mut unreserved_facets = Vec::new();
    for facet in &input.facets {
        let best = ranked.iter().copied().find(|id| {
            scores[id] >= MIN_USEFUL_SCORE
                && matches!(
                    &profiles[id].effective_profile,
                    EffectiveProfile::Facets(facets) if facets.contains(facet)
                )
        });
        if let Some(id) = best {
            reserved_facets.insert(facet.as_str(), id);
        } else {
            unreserved_facets.push(UnreservedFacet {
                facet_id: facet,
                reason: "no_eligible_lead",
            });
        }
    }
    let reserved: BTreeSet<_> = reserved_facets.values().copied().collect();
    let (mut ordered_ids, tail): (Vec<_>, Vec<_>) =
        ranked.into_iter().partition(|id| reserved.contains(id));
    ordered_ids.extend(tail);
    let reason = if unreserved_facets.is_empty() {
        "facet_leads_reserved"
    } else if reserved.is_empty() {
        "no_eligible_facet_leads_score_ranked"
    } else {
        "partial_facet_lead_reservation"
    };
    let unknown_profile_ids = profiles
        .iter()
        .filter_map(|(&id, audit)| {
            matches!(audit.effective_profile, EffectiveProfile::Unknown(_)).then_some(id)
        })
        .collect();
    let none_profile_ids = profiles.iter().filter_map(|(&id, audit)| {
        matches!(&audit.effective_profile, EffectiveProfile::Facets(facets) if facets.is_empty()).then_some(id)
    }).collect();
    Some(Selection {
        ordered_ids,
        reason,
        audit: Audit {
            scores,
            score_audit,
            profiles,
            reserved_facets,
            unreserved_facets,
            unknown_profile_ids,
            none_profile_ids,
            usage: response.usage,
        },
    })
}

pub(super) fn diagnostic_result(body: &[u8], input: &SelectionInput) -> Result<Value, String> {
    let (status, reason, ordered_ids, audit) = match select(body, input) {
        Some(selected) => (
            "selected",
            selected.reason,
            selected.ordered_ids,
            serde_json::to_value(selected.audit).map_err(|error| error.to_string())?,
        ),
        None => (
            "fallback",
            "invalid_response",
            input.incumbent_order.iter().map(String::as_str).collect(),
            Value::Object(Default::default()),
        ),
    };
    Ok(serde_json::json!({
        "status": status,
        "reason": reason,
        "ordered_ids": ordered_ids,
        "audit": audit,
    }))
}

#[derive(Serialize)]
struct Replay<'a> {
    schema: &'static str,
    stage_uuid: &'a str,
    source_revision: &'a str,
    snapshot_index_sha256: &'a str,
    snapshot_sha256: &'a serde_json::Value,
    operation_id: &'a str,
    acquisition_operation_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    neutral_fixture_sha256: Option<&'a serde_json::Value>,
    variant: &'a str,
    operation_input_sha256: &'a serde_json::Value,
    request_sha256: &'a str,
    archive_receipt_sha256: &'a str,
    response_sha256: &'a str,
    response_bytes: usize,
    status: &'static str,
    reason: &'static str,
    ordered_ids: Vec<&'a str>,
    #[serde(serialize_with = "serialize_audit")]
    audit: Option<Audit<'a>>,
    provider_requests: u8,
    fresh_execution_authorized: bool,
    quality_credit: bool,
}

fn serialize_audit<S: serde::Serializer>(
    audit: &Option<Audit<'_>>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    if let Some(audit) = audit {
        audit.serialize(serializer)
    } else {
        BTreeMap::<String, String>::new().serialize(serializer)
    }
}

pub(super) fn cli(
    snapshots: &Path,
    pin: &str,
    id: &str,
    variant: &str,
    archive: &Path,
    receipt_pin: &str,
) -> Result<(), String> {
    let prepared = coverage_request::prepare(snapshots, pin, id, variant)?;
    let raw = replay(prepared, variant, archive, receipt_pin)?;
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(&raw).map_err(|error| error.to_string())?;
    stdout.write_all(b"\n").map_err(|error| error.to_string())
}

pub(super) fn replay(
    prepared: (serde_json::Value, SelectionInput, String),
    variant: &str,
    archive: &Path,
    receipt_pin: &str,
) -> Result<Vec<u8>, String> {
    let (mut request, input, selector_id) = prepared;
    let id = request["operation_id"]
        .as_str()
        .ok_or("missing verified coverage operation")?
        .to_owned();
    request["operation_id"] = selector_id.into();
    let (receipt, body) = read_archive(archive, receipt_pin, &request)
        .map_err(|error| format!("coverage {error}"))?;
    let (status, reason, ordered_ids, audit) = match select(&body, &input) {
        Some(selected) => (
            "selected",
            selected.reason,
            selected.ordered_ids,
            Some(selected.audit),
        ),
        None => (
            "fallback",
            "invalid_response",
            input.incumbent_order.iter().map(String::as_str).collect(),
            None,
        ),
    };
    let replay = Replay {
        schema: "slopsearx-coverage-candidate-response-replay/1",
        stage_uuid: &receipt.stage_uuid,
        source_revision: &receipt.source_revision,
        snapshot_index_sha256: request["snapshot_index_sha256"]
            .as_str()
            .ok_or("missing verified snapshot pin")?,
        snapshot_sha256: &request["snapshot_sha256"],
        operation_id: &receipt.operation_id,
        acquisition_operation_id: (id != coverage_request::NEUTRAL_ID).then_some(id.as_str()),
        neutral_fixture_sha256: request.get("neutral_fixture_sha256"),
        variant,
        operation_input_sha256: &request["operation_input_sha256"],
        request_sha256: &receipt.request_body_sha256,
        archive_receipt_sha256: receipt_pin,
        response_sha256: &receipt.response_body_sha256,
        response_bytes: body.len(),
        status,
        reason,
        ordered_ids,
        audit,
        provider_requests: 0,
        fresh_execution_authorized: false,
        quality_credit: false,
    };
    serde_json::to_vec(&replay).map_err(|error| error.to_string())
}
