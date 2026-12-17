use serde_json::{Value, json};

pub(crate) fn selector_success_response(request: &Value, w0: bool) -> Vec<u8> {
    if w0 {
        let candidates = request["candidate_source_ids"].as_array().unwrap();
        let answers = candidates
            .iter()
            .enumerate()
            .map(|(index, _)| {
                (
                    format!("c{index}"),
                    json!({"type": "score", "score": 9 - index % 10}),
                )
            })
            .collect::<serde_json::Map<_, _>>();
        return serde_json::to_vec(&json!({
            "model": "jev-1.13.0",
            "answers": answers,
            "usage": {"input_tokens": 12, "output_tokens": 3},
        }))
        .unwrap();
    }
    let compiled: Value = serde_json::from_str(request["request_json"].as_str().unwrap()).unwrap();
    let question_ids = compiled["questions"].as_object().unwrap().keys();
    let candidate_ids = question_ids
        .filter_map(|key| key.strip_prefix("score:"))
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let mut answers = serde_json::Map::new();
    for id in candidate_ids {
        let legend = compiled["questions"][format!("score:{id}")]["criteria"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
            .map(|(index, text)| (index.to_string(), text.clone()))
            .collect::<serde_json::Map<_, _>>();
        let probabilities = (0..10)
            .map(|index| (index.to_string(), json!(usize::from(index == 5))))
            .collect::<serde_json::Map<_, _>>();
        answers.insert(
            format!("score:{id}"),
            json!({"type":"score","score":5,"legend":legend,"probabilities":probabilities,"confidence":1}),
        );
        let profile_options = compiled["questions"][format!("profile:{id}")]["criteria"]
            .as_object()
            .unwrap()
            .keys()
            .map(|key| (key.clone(), json!(usize::from(key == "none"))))
            .collect::<serde_json::Map<_, _>>();
        answers.insert(
            format!("profile:{id}"),
            json!({"type":"choice","choice":"none","probabilities":profile_options,"confidence":1}),
        );
    }
    serde_json::to_vec(&json!({
        "model": compiled["model"],
        "answers": answers,
        "usage": {"input_tokens": 12, "output_tokens": 3},
    }))
    .unwrap()
}
