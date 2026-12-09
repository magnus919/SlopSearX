//! Offline ranking for archived responses from the original V1 control.
use super::{MODEL, strict_json};
use std::{collections::BTreeSet, time::Duration};
use tokio::time::Instant;

pub struct FrozenW0Replay {
    pub ordered_indices: Option<Vec<usize>>,
    pub strict_reason: &'static str,
    pub usage: Option<(String, String)>,
}

fn scores(root: strict_json::Ref<'_>, ids: &[String]) -> Result<Vec<f64>, &'static str> {
    if !root.is_object() {
        return Err("root_not_object");
    }
    let answers = root
        .get("answers")
        .filter(strict_json::Ref::is_object)
        .filter(|_| {
            root.get("model")
                .is_some_and(|model| model.is_string(MODEL))
        })
        .ok_or("model_or_answers_invalid")?;
    let keys: BTreeSet<_> = ids.iter().cloned().collect();
    if !answers.has_keys(&keys) {
        return Err("candidate_id_set_mismatch");
    }
    ids.iter()
        .map(|id| {
            let answer = answers
                .get(id)
                .filter(strict_json::Ref::is_object)
                .ok_or("answer_not_object")?;
            let score = answer
                .get("score")
                .filter(strict_json::Ref::is_number)
                .filter(|_| {
                    answer
                        .get("type")
                        .is_some_and(|kind| kind.is_string("score"))
                })
                .ok_or("score_type_invalid")?;
            score.score().ok_or("score_range_invalid")
        })
        .collect()
}

fn observe_usage(root: strict_json::Ref<'_>) -> Option<(String, String)> {
    let usage = root.get("usage")?;
    let input = usage.get("input_tokens")?;
    let output = usage.get("output_tokens")?;
    Some((
        input.unsigned_integer()?.to_owned(),
        output.unsigned_integer()?.to_owned(),
    ))
}

/// Replay frozen V1 ranking and independently report current JSON compatibility.
pub async fn replay_frozen_w0_response(bytes: &[u8], candidate_count: usize) -> FrozenW0Replay {
    const ACCEPTED: &str = "strict_current_parser_accepts";
    let mut replay = FrozenW0Replay {
        ordered_indices: None,
        strict_reason: "strict_json_rejected",
        usage: None,
    };
    if !(2..=40).contains(&candidate_count) {
        return replay;
    }
    let ids: Vec<_> = (0..candidate_count)
        .map(|index| format!("c{index}"))
        .collect();
    let deadline = Instant::now() + Duration::from_secs(30);
    let strict = strict_json::parse(bytes, deadline).await;
    let legacy;
    let root = if let Some(document) = &strict {
        let root = document.root();
        replay.strict_reason = scores(root, &ids).err().unwrap_or(ACCEPTED);
        root
    } else {
        legacy = strict_json::parse_frozen_v1(bytes, deadline).await;
        let Some(document) = &legacy else {
            return replay;
        };
        replay.strict_reason = "strict_json_rejected:ValueError";
        document.root()
    };

    replay.usage = observe_usage(root);
    // V1 calls usage.get before validating the answers.
    if root.get("usage").is_some_and(|usage| !usage.is_object()) {
        return replay;
    }
    if let Ok(scores) = scores(root, &ids) {
        let mut order: Vec<_> = (0..candidate_count).collect();
        order.sort_by(|&left, &right| {
            // score() already restricts both values to the finite range.
            scores[right].partial_cmp(&scores[left]).unwrap()
        });
        replay.ordered_indices = Some(order);
    }
    replay
}
