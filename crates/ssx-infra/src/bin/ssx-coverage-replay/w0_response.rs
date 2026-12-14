//! Replay the frozen V1 control response without provider access.
use super::{
    frozen_pools::document, response_archive::read_archive, transport::digest, w0_request,
};
use serde_json::{Value, json};
use ssx_application::rerank::{Candidate, MAX_CANDIDATES};
use ssx_infra::rerank::{JevReranker, MAX_RESPONSE_BYTES, replay_frozen_w0_response};
use std::{io::Write, path::Path};

#[derive(Debug)]
struct ControlReplay {
    pool_indices: Vec<usize>,
    prefix_len: usize,
    ranked_indices: Option<Vec<usize>>,
    strict_reason: &'static str,
    usage: Option<(String, String)>,
    request_sha256: String,
    response_sha256: String,
    response_bytes: usize,
}

impl ControlReplay {
    fn source_orders(&self, source_pool_ids: &[String]) -> (Vec<String>, Vec<String>) {
        let full: Vec<_> = self
            .pool_indices
            .iter()
            .map(|&index| source_pool_ids[index].clone())
            .collect();
        let prefix = full[..self.prefix_len].to_vec();
        (prefix, full)
    }
}

pub(super) struct W0ReplayResult {
    pub(super) receipt: Value,
    pub(super) full_order: Vec<String>,
}

struct ArchivedExchange<'a> {
    request_bytes: &'a [u8],
    request_sha256: &'a str,
    response_sha256: &'a str,
    response_bytes: &'a [u8],
}

async fn replay_control(
    query: &str,
    source_pool_ids: &[String],
    candidate_source_ids: &[String],
    candidates: &[Candidate],
    archived: ArchivedExchange<'_>,
) -> Result<ControlReplay, String> {
    if source_pool_ids.len() < 2
        || source_pool_ids
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            != source_pool_ids.len()
    {
        return Err("W0 frozen source pool is invalid".into());
    }
    let candidate_count = source_pool_ids.len().min(MAX_CANDIDATES);
    if !(2..=MAX_CANDIDATES).contains(&candidates.len())
        || candidates.len() != candidate_count
        || candidate_source_ids.len() != candidate_count
        || candidates
            .iter()
            .enumerate()
            .any(|(index, candidate)| candidate.id != format!("c{index}"))
    {
        return Err("W0 candidate identities do not match the frozen source pool".into());
    }
    let expected_prefix: std::collections::BTreeSet<_> =
        source_pool_ids[..candidate_count].iter().collect();
    let candidate_set: std::collections::BTreeSet<_> = candidate_source_ids.iter().collect();
    if candidate_set.len() != candidate_count || candidate_set != expected_prefix {
        return Err("W0 candidates are not a permutation of the frozen pool prefix".into());
    }
    let request_body = JevReranker::request_body(query, candidates)
        .ok_or("W0 request exceeds native compiler limits")?;
    let request_sha256 = digest(&request_body);
    if request_body.as_slice() != archived.request_bytes
        || request_sha256 != archived.request_sha256
    {
        return Err("W0 request bytes or digest differ from archive receipt".into());
    }
    if archived.response_bytes.len() > MAX_RESPONSE_BYTES {
        return Err("W0 response exceeds native size limit".into());
    }
    let response_sha256 = digest(archived.response_bytes);
    if response_sha256 != archived.response_sha256 {
        return Err("W0 response digest differs from archive receipt".into());
    }
    let replay = replay_frozen_w0_response(archived.response_bytes, candidate_count).await;
    let ranked_indices = replay.ordered_indices.clone();
    let candidate_order: Vec<_> = ranked_indices
        .clone()
        .unwrap_or_else(|| (0..candidate_count).collect());
    let prefix_indices: Vec<_> = candidate_order
        .iter()
        .map(|&candidate_index| {
            let id = candidate_source_ids
                .get(candidate_index)
                .ok_or("invalid W0 response candidate index")?;
            source_pool_ids
                .iter()
                .position(|source_id| source_id == id)
                .ok_or("W0 response candidate is outside the source pool")
        })
        .collect::<Result<_, _>>()?;
    let selected: std::collections::BTreeSet<_> = prefix_indices.iter().copied().collect();
    let expected_indices: std::collections::BTreeSet<_> = (0..candidate_count).collect();
    if selected.len() != candidate_count || selected != expected_indices {
        return Err("W0 response did not preserve the source-pool prefix".into());
    }
    let pool_indices = prefix_indices
        .into_iter()
        .chain(candidate_count..source_pool_ids.len())
        .collect();
    Ok(ControlReplay {
        pool_indices,
        prefix_len: candidate_count,
        ranked_indices,
        strict_reason: replay.strict_reason,
        usage: replay.usage,
        request_sha256,
        response_sha256,
        response_bytes: archived.response_bytes.len(),
    })
}

pub(super) async fn cli(
    snapshots: &Path,
    pin: &str,
    id: &str,
    variant: &str,
    archive: &Path,
    receipt_pin: &str,
) -> Result<(), String> {
    let prepared = w0_request::prepare_for_replay(snapshots, pin, id, variant)?;
    let output = replay(
        &prepared.receipt,
        &prepared.source_pool_ids,
        variant,
        archive,
        receipt_pin,
    )
    .await?;
    std::io::stdout()
        .lock()
        .write_all(&document(&output)?)
        .map_err(|error| error.to_string())
}

pub(super) async fn replay_for_stage(
    request: &Value,
    source_pool_ids: &[String],
    variant: &str,
    archive: &Path,
    receipt_pin: &str,
) -> Result<W0ReplayResult, String> {
    let (receipt, body) =
        read_archive(archive, receipt_pin, request).map_err(|error| format!("W0 {error}"))?;
    let candidate_source_ids = request["candidate_source_ids"]
        .as_array()
        .ok_or("missing verified W0 source identities")?;
    let provider_request: Value = serde_json::from_str(
        request["request_json"]
            .as_str()
            .ok_or("missing compiled W0 provider request")?,
    )
    .map_err(|_| "invalid compiled W0 provider request")?;
    let query = provider_request["state"]["query"]
        .as_str()
        .ok_or("missing compiled W0 query")?;
    let candidates: Vec<Candidate> = provider_request["state"]["candidates"]
        .as_array()
        .ok_or("missing compiled W0 candidates")?
        .iter()
        .map(|candidate| {
            Ok(Candidate {
                id: candidate["id"]
                    .as_str()
                    .ok_or("invalid compiled W0 candidate id")?
                    .into(),
                title: candidate["title"]
                    .as_str()
                    .ok_or("invalid compiled W0 candidate title")?
                    .into(),
                url: candidate["url"]
                    .as_str()
                    .ok_or("invalid compiled W0 candidate URL")?
                    .into(),
                snippet: candidate["snippet"]
                    .as_str()
                    .ok_or("invalid compiled W0 candidate snippet")?
                    .into(),
            })
        })
        .collect::<Result<_, &str>>()?;
    let candidate_source_ids: Vec<String> = candidate_source_ids
        .iter()
        .map(|id| id.as_str().ok_or("invalid verified W0 source identity"))
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .map(str::to_owned)
        .collect();
    let encoded_request = request["request_json"]
        .as_str()
        .ok_or("missing compiled W0 provider request")?;
    let replay = replay_control(
        query,
        source_pool_ids,
        &candidate_source_ids,
        &candidates,
        ArchivedExchange {
            request_bytes: encoded_request.as_bytes(),
            request_sha256: &receipt.request_body_sha256,
            response_sha256: &receipt.response_body_sha256,
            response_bytes: &body,
        },
    )
    .await?;
    let ordered_ids = replay.ranked_indices.as_ref().map(|indices| {
        indices
            .iter()
            .map(|index| format!("c{index}"))
            .collect::<Vec<_>>()
    });
    let (ordered_source_ids, full_order) = replay.source_orders(source_pool_ids);
    let ordered_source_ids: Vec<_> = ordered_source_ids.iter().map(|id| json!(id)).collect();
    let receipt = json!({
        "schema": "slopsearx-coverage-w0-response-replay/1",
        "stage_uuid": receipt.stage_uuid,
        "source_revision": receipt.source_revision,
        "frozen_v1_source_sha256": request["frozen_v1_source_sha256"],
        "snapshot_index_sha256": request["snapshot_index_sha256"],
        "snapshot_sha256": request["snapshot_sha256"],
        "neutral_fixture_sha256": request["neutral_fixture_sha256"],
        "operation_id": receipt.operation_id,
        "acquisition_operation_id": request["acquisition_operation_id"],
        "variant": variant,
        "operation_input_sha256": request["operation_input_sha256"],
        "request_sha256": replay.request_sha256,
        "archive_receipt_sha256": receipt_pin,
        "response_sha256": replay.response_sha256,
        "response_bytes": replay.response_bytes,
        "status": if replay.ranked_indices.is_some() { "applied" } else { "fallback" },
        "ordered_ids": ordered_ids,
        "ordered_source_ids": ordered_source_ids,
        "current_strict_json_compatible": replay.strict_reason == "strict_current_parser_accepts",
        "current_strict_json_reason": replay.strict_reason,
        "usage": replay.usage.map(|(input, output)| json!({
            "input_tokens": input,
            "output_tokens": output,
        })),
        "provider_requests": 0,
        "fresh_execution_authorized": false,
        "quality_credit": false,
    });
    Ok(W0ReplayResult {
        receipt,
        full_order,
    })
}

pub(super) async fn replay(
    request: &Value,
    source_pool_ids: &[String],
    variant: &str,
    archive: &Path,
    receipt_pin: &str,
) -> Result<Value, String> {
    Ok(
        replay_for_stage(request, source_pool_ids, variant, archive, receipt_pin)
            .await?
            .receipt,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Map;

    const FROZEN_V1_SOURCE: &[u8] = include_bytes!(
        "../../../../../docs/experiments/evidence/coverage-first-study/w0-rerank-v1.py.txt"
    );

    struct Fixture {
        source_pool: Vec<String>,
        candidate_sources: Vec<String>,
        candidates: Vec<Candidate>,
        request: Vec<u8>,
        response: Vec<u8>,
    }

    fn fixture() -> Fixture {
        let source_pool: Vec<_> = (0..42).map(|index| format!("source-{index}")).collect();
        let candidate_sources = source_pool[..40].to_vec();
        let candidates: Vec<_> = (0..40)
            .map(|index| Candidate {
                id: format!("c{index}"),
                title: format!("title {index}"),
                url: format!("https://example.test/{index}"),
                snippet: format!("snippet {index}"),
            })
            .collect();
        let body = JevReranker::request_body("legacy control fixture", &candidates).unwrap();
        let mut answers = Map::new();
        for index in 0..40 {
            let score = match index {
                1 | 2 => 8,
                0 => 1,
                _ => 0,
            };
            answers.insert(format!("c{index}"), json!({"type":"score", "score":score}));
        }
        let response = json!({
            "model":"jev-1.13.0",
            "answers":answers,
            "usage":{"input_tokens":13,"output_tokens":7}
        })
        .to_string()
        .into_bytes();
        Fixture {
            source_pool,
            candidate_sources,
            candidates,
            request: body,
            response,
        }
    }

    #[tokio::test]
    async fn legacy_control_reorders_source_prefix_and_preserves_tail() {
        let Fixture {
            source_pool: pool,
            candidate_sources,
            candidates,
            request,
            response,
        } = fixture();
        let replay = replay_control(
            "legacy control fixture",
            &pool,
            &candidate_sources,
            &candidates,
            ArchivedExchange {
                request_bytes: &request,
                request_sha256: &digest(&request),
                response_sha256: &digest(&response),
                response_bytes: &response,
            },
        )
        .await
        .unwrap();

        let expected_indices: Vec<_> = [1, 2, 0].into_iter().chain(3..42).collect();
        let expected_full: Vec<_> = expected_indices
            .iter()
            .map(|&index| pool[index].clone())
            .collect();
        let (prefix, full) = replay.source_orders(&pool);
        assert_eq!(full, expected_full);
        assert_eq!(prefix, full[..40]);
        assert_eq!(prefix.len(), 40);
        assert_eq!(
            full[40..].iter().map(String::as_str).collect::<Vec<_>>(),
            ["source-40", "source-41"]
        );
        assert_eq!(
            full.iter().collect::<std::collections::BTreeSet<_>>().len(),
            pool.len()
        );
        assert_eq!(replay.ranked_indices, Some(expected_indices[..40].to_vec()));
        assert_eq!(replay.strict_reason, "strict_current_parser_accepts");
        assert_eq!(replay.usage, Some(("13".into(), "7".into())));
        assert_eq!(replay.request_sha256, digest(&request));
        assert_eq!(replay.response_sha256, digest(&response));
    }

    #[tokio::test]
    async fn legacy_control_checks_archive_pins_before_response_replay() {
        let Fixture {
            source_pool: pool,
            candidate_sources,
            candidates,
            request,
            response,
        } = fixture();

        assert!(
            replay_control(
                "legacy control fixture",
                &pool,
                &candidate_sources,
                &candidates,
                ArchivedExchange {
                    request_bytes: &request,
                    request_sha256: "not-a-request-digest",
                    response_sha256: &digest(&response),
                    response_bytes: &response,
                },
            )
            .await
            .unwrap_err()
            .contains("request bytes or digest")
        );
        assert!(
            replay_control(
                "legacy control fixture",
                &pool,
                &candidate_sources,
                &candidates,
                ArchivedExchange {
                    request_bytes: &request,
                    request_sha256: &digest(&request),
                    response_sha256: "not-a-response-digest",
                    response_bytes: &response,
                },
            )
            .await
            .unwrap_err()
            .contains("response digest")
        );

        let mut candidate_sources = candidate_sources;
        candidate_sources[0] = pool[40].clone();
        assert!(
            replay_control(
                "legacy control fixture",
                &pool,
                &candidate_sources,
                &candidates,
                ArchivedExchange {
                    request_bytes: &request,
                    request_sha256: &digest(&request),
                    response_sha256: &digest(&response),
                    response_bytes: &response,
                },
            )
            .await
            .unwrap_err()
            .contains("permutation of the frozen pool prefix")
        );
    }

    #[tokio::test]
    async fn legacy_control_invalid_response_falls_back_to_identity_with_unknown_usage() {
        let Fixture {
            source_pool: pool,
            candidate_sources,
            candidates,
            request,
            response: _,
        } = fixture();
        let response = b"not JSON";
        let replay = replay_control(
            "legacy control fixture",
            &pool,
            &candidate_sources,
            &candidates,
            ArchivedExchange {
                request_bytes: &request,
                request_sha256: &digest(&request),
                response_sha256: &digest(response),
                response_bytes: response,
            },
        )
        .await
        .unwrap();

        assert_eq!(replay.ranked_indices, None);
        let (prefix, full) = replay.source_orders(&pool);
        assert_eq!(prefix, pool[..40]);
        assert_eq!(full, pool);
        assert_eq!(replay.usage, None);
        assert_ne!(replay.strict_reason, "strict_current_parser_accepts");
    }

    #[tokio::test]
    async fn rotated_fallback_keeps_variant_prefix_order_and_original_tail() {
        let Fixture {
            source_pool: pool,
            mut candidate_sources,
            candidates,
            request,
            response: _,
        } = fixture();
        candidate_sources.rotate_left(1);
        let response = b"not JSON";
        let replay = replay_control(
            "legacy control fixture",
            &pool,
            &candidate_sources,
            &candidates,
            ArchivedExchange {
                request_bytes: &request,
                request_sha256: &digest(&request),
                response_sha256: &digest(response),
                response_bytes: response,
            },
        )
        .await
        .unwrap();

        let expected_prefix: Vec<_> = (1..40).chain([0]).collect();
        let expected_full: Vec<_> = (1..40).chain([0, 40, 41]).collect();
        assert_eq!(replay.ranked_indices, None);
        let (prefix, full) = replay.source_orders(&pool);
        assert_eq!(
            prefix,
            expected_prefix
                .iter()
                .map(|&i| pool[i].clone())
                .collect::<Vec<_>>()
        );
        assert_eq!(
            full,
            expected_full
                .iter()
                .map(|&i| pool[i].clone())
                .collect::<Vec<_>>()
        );
        assert_eq!(
            full[40..].iter().map(String::as_str).collect::<Vec<_>>(),
            ["source-40", "source-41"]
        );
        assert_eq!(
            full.iter().collect::<std::collections::BTreeSet<_>>().len(),
            pool.len()
        );
        assert_eq!(replay.usage, None);
    }

    #[test]
    fn legacy_source_fixture_matches_the_registered_artifact_pin() {
        assert_eq!(digest(FROZEN_V1_SOURCE), w0_request::FROZEN_V1_SHA256);
    }
}
