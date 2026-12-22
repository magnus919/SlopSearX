use ssx_application::ranking::{Feeds, rank};
use ssx_domain::SearchResult;
use ssx_json::{Value, json};
use std::collections::BTreeMap;

fn feed(engine: &str, rows: &[(&str, &str)]) -> (String, Vec<SearchResult>) {
    (
        engine.into(),
        rows.iter()
            .map(|(url, title)| SearchResult {
                url: (*url).into(),
                title: (*title).into(),
                engine: engine.into(),
                ..SearchResult::default()
            })
            .collect(),
    )
}

fn generated_feed(engine: &str, url_prefix: &str, title_prefix: &str, count: usize) -> Feeds {
    Feeds::from_iter([(
        engine.into(),
        (0..count)
            .map(|index| SearchResult {
                url: format!("https://{url_prefix}-{index}.com"),
                title: format!("{title_prefix}{index}"),
                engine: engine.into(),
                ..SearchResult::default()
            })
            .collect(),
    )])
}

fn observe(case: &str, actual: Value, expected: Value) {
    assert_eq!(actual, expected, "{case}");
    println!("O05_MERGER {}", json!({"case": case, "observed": actual}));
}

#[test]
fn original_presence_ranking_predicates() {
    let no_budgets = BTreeMap::new();
    let presence = |feeds: &Feeds| rank(feeds, "presence", &no_budgets);
    let a = "https://a.com";
    let b = "https://b.com";
    let c = "https://c.com";
    let d = "https://d.com";

    let empty_positions: Vec<_> = presence(&Feeds::new())
        .into_iter()
        .map(|result| result.position)
        .collect();
    observe("test_empty_results", json!(empty_positions), json!([]));

    let single = presence(&Feeds::from_iter([feed(
        "brave",
        &[(a, "A"), (b, "B"), (c, "C")],
    )]));
    let positions: Vec<_> = single.iter().map(|result| result.position).collect();
    observe(
        "test_single_engine",
        json!({"positions": positions}),
        json!({"positions": [1, 2, 3]}),
    );

    let shared = Feeds::from_iter([feed("brave", &[(a, "A")]), feed("wikipedia", &[(a, "A")])]);
    let dedup = presence(&shared);
    observe(
        "test_cross_engine_dedup",
        json!({"count": dedup.len(), "score": dedup[0].score.get(), "engines": dedup[0].engines}),
        json!({"count": 1, "score": 2.0, "engines": ["brave", "wikipedia"]}),
    );

    let boosted = presence(&Feeds::from_iter([
        feed("brave", &[(a, "Shared"), (c, "Only Brave")]),
        feed("wikipedia", &[(a, "Shared"), (d, "Only Wiki")]),
    ]));
    observe(
        "test_presence_boost",
        json!({"count": boosted.len(), "first_url": boosted[0].url, "score": boosted[0].score.get()}),
        json!({"count": 3, "first_url": a, "score": 2.0}),
    );

    let triple = presence(&Feeds::from_iter([
        feed("brave", &[(a, "Triple")]),
        feed("wikipedia", &[(a, "Triple")]),
        feed("duckduckgo", &[(a, "Triple")]),
    ]));
    observe(
        "test_multiple_engines_boost",
        json!({"count": triple.len(), "score": triple[0].score.get()}),
        json!({"count": 1, "score": 3.0}),
    );

    let tracked = presence(&Feeds::from_iter([
        feed(
            "brave",
            &[(
                "https://example.com/page?utm_source=twitter&fbclid=123",
                "Page",
            )],
        ),
        feed("google", &[("https://example.com/page?gclid=456", "Page")]),
    ]));
    observe(
        "test_tracking_params_stripped",
        json!({"count": tracked.len(), "score": tracked[0].score.get(), "engines": tracked[0].engines}),
        json!({"count": 1, "score": 2.0, "engines": ["brave", "google"]}),
    );

    let limited = rank(
        &generated_feed("brave", "brave-only", "B", 5),
        "presence",
        &BTreeMap::from([("brave".into(), 2)]),
    );
    observe(
        "test_budget_limits_results",
        json!({"count": limited.len()}),
        json!({"count": 2}),
    );

    let default_budget = presence(&generated_feed("brave", "a", "A", 10));
    observe(
        "test_budget_zero_means_no_limit",
        json!({"count": default_budget.len()}),
        json!({"count": 10}),
    );

    let different_budgets = rank(
        &Feeds::from_iter([
            feed(
                "brave",
                &[("https://b1.com", "B1"), ("https://b2.com", "B2")],
            ),
            feed(
                "wikipedia",
                &[
                    ("https://w1.com", "W1"),
                    ("https://w2.com", "W2"),
                    ("https://w3.com", "W3"),
                    ("https://w4.com", "W4"),
                ],
            ),
        ]),
        "presence",
        &BTreeMap::from([("brave".into(), 1), ("wikipedia".into(), 3)]),
    );
    observe(
        "test_budget_per_engine_different",
        json!({"count": different_budgets.len()}),
        json!({"count": 4}),
    );

    observe(
        "test_wraps_presence_ranker",
        json!({"count": dedup.len(), "score": dedup[0].score.get()}),
        json!({"count": 1, "score": 2.0}),
    );

    let fallback = rank(
        &Feeds::from_iter([feed("brave", &[(a, "A")])]),
        "cosmic_vibes",
        &no_budgets,
    );
    observe(
        "test_unknown_strategy_falls_back",
        json!({"count": fallback.len()}),
        json!({"count": 1}),
    );
}
