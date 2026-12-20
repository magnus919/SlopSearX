use super::scores::Endpoint;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;

const COUNTS: &[&str] = &[
    "acquisition_physical_http_calls",
    "capture_owned_http_calls",
    "capture_scrape_calls",
    "capture_health_calls",
    "answerer_calls",
    "grader_submissions",
    "max_grader_request_bytes",
    "max_grader_response_bytes",
    "capture_unique_public_urls",
    "capture_attempts",
    "max_sources_per_task",
];
const CONTROL_FIELDS: &[(&str, &str)] = &[
    ("w0_control_source_sha256", "rerank_source_sha256"),
    ("w0_source_revision", "source_revision"),
    ("w0_model", "model"),
    ("w0_provider_configured", "provider_configured"),
    ("w0_ranking_strategy", "ranking_strategy"),
];
const EXACT_LIMITS: &[(&str, &str, &str, &str)] = &[
    (
        "selector_concurrency",
        "concurrency",
        "provider_schedule",
        "selector_concurrency",
    ),
    (
        "selector_retries",
        "retries",
        "provider_schedule",
        "selector_retries",
    ),
    (
        "acquisition_timeout_seconds",
        "timeout_seconds",
        "acquisition",
        "acquisition_timeout",
    ),
    (
        "acquisition_retries",
        "retries",
        "acquisition",
        "acquisition_retries",
    ),
    (
        "acquisition_pacing_seconds",
        "pacing_seconds",
        "acquisition",
        "acquisition_pacing",
    ),
    (
        "arxiv_pacing_seconds",
        "arxiv_physical_pacing_seconds",
        "acquisition",
        "arxiv_pacing",
    ),
    (
        "capture_timeout_seconds",
        "timeout_seconds",
        "capture",
        "capture_timeout",
    ),
    ("capture_retries", "retries", "capture", "capture_retries"),
    (
        "answerer_calls",
        "answerer_calls_maximum",
        "consumer",
        "answerer_calls",
    ),
    (
        "answerer_output_tokens_requested",
        "answerer_output_tokens_requested",
        "consumer",
        "answerer_output_tokens",
    ),
];
const MAXIMUM_LIMITS: &[(&str, &str, &str, &str)] = &[
    (
        "selector_elapsed_ms",
        "selector_phase_ms",
        "phase_limits",
        "selector_time",
    ),
    (
        "stage_elapsed_seconds",
        "stage_wall_seconds",
        "phase_limits",
        "stage_wall",
    ),
    (
        "acquisition_physical_http_calls",
        "max_physical_http_calls",
        "acquisition",
        "acquisition_calls",
    ),
    (
        "capture_owned_http_calls",
        "max_owned_http_calls",
        "capture",
        "capture_owned_calls",
    ),
    (
        "capture_scrape_calls",
        "max_owned_scrape_calls",
        "capture",
        "capture_scrape_calls",
    ),
    (
        "capture_health_calls",
        "max_health_calls",
        "capture",
        "capture_health_calls",
    ),
    (
        "capture_max_response_bytes",
        "response_bytes",
        "capture",
        "capture_response_bytes",
    ),
    (
        "capture_max_context_characters",
        "context_unicode_characters",
        "capture",
        "capture_context_chars",
    ),
    (
        "capture_unique_public_urls",
        "max_owned_scrape_calls",
        "capture",
        "capture_url_budget",
    ),
    (
        "answerer_max_request_bytes",
        "grader_input_bytes_maximum",
        "consumer",
        "answerer_request_bytes",
    ),
    (
        "answerer_max_response_bytes",
        "response_bytes",
        "capture",
        "answerer_response_bytes",
    ),
    (
        "answerer_max_words",
        "answer_words_maximum",
        "consumer",
        "answerer_word_limit",
    ),
    (
        "grader_concurrency",
        "assessor_concurrency_maximum",
        "consumer",
        "grader_concurrency",
    ),
    (
        "max_sources_per_task",
        "maximum_successful_sources",
        "consumer",
        "source_success_budget",
    ),
    (
        "grader_submissions",
        "max_logical_grader_submissions",
        "consumer",
        "grader_submissions",
    ),
    (
        "max_grader_request_bytes",
        "grader_input_bytes_maximum",
        "consumer",
        "grader_input_bytes",
    ),
    (
        "max_grader_response_bytes",
        "grader_output_bytes_maximum",
        "consumer",
        "grader_output_bytes",
    ),
];

pub(super) fn operation_schedule() -> Vec<String> {
    let mut calls = vec!["neutral-w0-first40".into(), "neutral-candidate-80".into()];
    for task in 1..=8 {
        for arm in ["w0", "candidate"] {
            calls.push(format!("research-{task:02}-base-{arm}"));
        }
    }
    for task in [1, 4, 7, 8] {
        for variant in ["repeat", "rotate"] {
            for arm in ["w0", "candidate"] {
                calls.push(format!("research-{task:02}-{variant}-{arm}"));
            }
        }
    }
    calls.extend((1..=5).map(|task| format!("navigation-{task:02}-w0")));
    calls
}

pub(super) fn evaluate(protocol: &Value, observed: &Value, selector: &Value) -> Endpoint {
    let operations = operation_schedule();
    if selector["usage_status"] != "known"
        || selector["operation_rows"].as_array().is_none_or(|rows| {
            rows.len() != operations.len()
                || rows.iter().zip(&operations).any(|(row, expected)| {
                    row["operation_id"] != expected.as_str()
                        || !matches!(
                            row["state"].as_str(),
                            Some("complete-success" | "complete-invalid-response")
                        )
                })
        })
    {
        return Endpoint::unknown("selector-terminal-inventory-incomplete");
    }
    let Some(fields) = observed.as_object() else {
        return Endpoint::unknown("resource-evidence-missing");
    };
    let required = [
        "terminal_inventory_complete",
        "selector_usage",
        "acquisition_engine_calls",
        "capture_internal_fanout",
        "atomic_fallback_verified",
        "candidate_source_sha256",
        "w0_parser_parity_verified",
        "answerer_timeout_seconds",
        "answerer_retries",
    ]
    .into_iter()
    .chain(COUNTS.iter().copied())
    .chain(CONTROL_FIELDS.iter().map(|entry| entry.0))
    .chain(EXACT_LIMITS.iter().map(|entry| entry.0))
    .chain(MAXIMUM_LIMITS.iter().map(|entry| entry.0))
    .collect::<BTreeSet<_>>();
    let missing = required
        .into_iter()
        .filter(|key| !fields.contains_key(*key))
        .collect::<Vec<_>>();
    if !missing.is_empty() {
        return Endpoint {
            passed: None,
            metrics: json!({"reason":"resource-evidence-incomplete","missing":missing}),
        };
    }
    if observed["terminal_inventory_complete"] != true {
        return Endpoint::unknown("terminal-inventory-incomplete");
    }
    if ["selector_elapsed_ms", "stage_elapsed_seconds"]
        .iter()
        .any(|field| {
            observed[*field]
                .as_f64()
                .is_none_or(|n| !n.is_finite() || n < 0.0)
        })
    {
        return Endpoint::unknown("timing-evidence-invalid");
    }
    if COUNTS
        .iter()
        .any(|field| observed[*field].as_u64().is_none())
    {
        return Endpoint::unknown("resource-count-invalid");
    }
    if observed["atomic_fallback_verified"] != true {
        return Endpoint::failed("atomic-fallback-not-verified");
    }
    let Some(usage) = observed["selector_usage"]
        .as_array()
        .filter(|rows| !rows.is_empty())
    else {
        return Endpoint::unknown("selector-usage-unavailable");
    };
    let mut used = BTreeSet::new();
    let mut observed_ids = Vec::with_capacity(usage.len());
    let (mut input_total, mut output_total) = (0_u64, 0_u64);
    let provider = &protocol["provider_schedule"];
    let cap_in = provider["call_input_maximum_and_reserve"]
        .as_u64()
        .expect("locked input cap");
    let cap_out = provider["call_output_maximum_and_reserve"]
        .as_u64()
        .expect("locked output cap");
    let stage_in = provider["stage_token_input_maximum"]
        .as_u64()
        .expect("locked stage input cap");
    let stage_out = provider["stage_token_output_maximum"]
        .as_u64()
        .expect("locked stage output cap");
    for row in usage {
        let Some(id) = row["operation_id"].as_str().filter(|id| used.insert(*id)) else {
            return Endpoint::unknown("selector-usage-row-invalid");
        };
        observed_ids.push(id);
        if row["status"] != "reported" {
            return Endpoint {
                passed: None,
                metrics: json!({"reason":"selector-usage-unknown","operation_id":id}),
            };
        }
        let (Some(input), Some(output)) =
            (row["input_tokens"].as_u64(), row["output_tokens"].as_u64())
        else {
            return Endpoint::unknown("selector-token-count-invalid");
        };
        if input > cap_in || output > cap_out {
            return Endpoint::failed("selector-per-call-cap-exceeded");
        }
        if input_total
            .checked_add(cap_in)
            .is_none_or(|total| total > stage_in)
            || output_total
                .checked_add(cap_out)
                .is_none_or(|total| total > stage_out)
        {
            return Endpoint::failed("selector-reserve-unavailable");
        }
        input_total += input;
        output_total += output;
    }
    if !observed_ids
        .iter()
        .copied()
        .eq(operations.iter().map(String::as_str))
    {
        return Endpoint::unknown("selector-usage-operation-inventory-mismatch");
    }
    let Some(engine_counts) = observed["acquisition_engine_calls"].as_object() else {
        return Endpoint::unknown("acquisition-engine-counts-invalid");
    };
    let engine_caps = protocol["acquisition"]["adapter_calls_maximum"]
        .as_object()
        .expect("locked engines");
    let expected_engines = engine_caps
        .keys()
        .map(String::as_str)
        .chain(["brave"])
        .collect::<BTreeSet<_>>();
    if engine_counts
        .keys()
        .map(String::as_str)
        .collect::<BTreeSet<_>>()
        != expected_engines
    {
        return Endpoint::unknown("acquisition-engine-inventory-incomplete");
    }
    if engine_counts.values().any(|value| value.as_u64().is_none()) {
        return Endpoint::unknown("acquisition-engine-counts-invalid");
    }
    let engine_ok = engine_counts["brave"] == 0
        && engine_caps
            .iter()
            .all(|(name, cap)| engine_counts[name].as_u64().unwrap() <= cap.as_u64().unwrap());
    let fanout = &observed["capture_internal_fanout"];
    if !fanout.is_null() && fanout.as_u64().is_none() {
        return Endpoint::unknown("capture-fanout-invalid");
    }
    if CONTROL_FIELDS
        .iter()
        .any(|(actual, expected)| observed[*actual] != protocol["primary_control"][*expected])
        || observed["w0_parser_parity_verified"] != true
        || observed["candidate_source_sha256"] != protocol["candidate_source_sha256"]
    {
        return Endpoint::failed("frozen-control-or-candidate-binding-mismatch");
    }
    let mut checks = Map::new();
    for (field, key, section, label) in EXACT_LIMITS {
        checks.insert(
            (*label).into(),
            json!(
                observed[*field]
                    .as_f64()
                    .zip(protocol[*section][*key].as_f64())
                    .is_some_and(|(actual, expected)| actual == expected)
            ),
        );
    }
    for (field, key, section, label) in MAXIMUM_LIMITS {
        checks.insert(
            (*label).into(),
            json!(
                observed[*field]
                    .as_f64()
                    .zip(protocol[*section][*key].as_f64())
                    .is_some_and(|(actual, maximum)| actual >= 0.0 && actual <= maximum)
            ),
        );
    }
    for (label, passed) in [
        ("acquisition_engine_caps", engine_ok),
        (
            "capture_one_shot_urls",
            observed["capture_attempts"] == observed["capture_unique_public_urls"],
        ),
        (
            "answerer_timeout",
            observed["answerer_timeout_seconds"].as_f64() == Some(30.0),
        ),
        (
            "answerer_retries",
            observed["answerer_retries"].as_f64() == Some(0.0),
        ),
    ] {
        checks.insert(label.into(), json!(passed));
    }
    Endpoint {
        passed: Some(checks.values().all(|check| check.as_bool() == Some(true))),
        metrics: json!({
            "limits":checks,"selector_input_tokens":input_total,"selector_output_tokens":output_total,
            "capture_internal_fanout":fanout,"capture_internal_fanout_status":if fanout.is_null() {"unknown"} else {"reported"},
        }),
    }
}
