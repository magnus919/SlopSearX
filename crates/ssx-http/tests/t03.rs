//! Real-process T03 HTTP acceptance; only fixture inputs are synthetic.
use sha2::{Digest, Sha256};
use ssx_http::{
    HtmlRenderer,
    portal::{PortalRenderContext, PublicPortal, SCRIPT, STYLE, content_markup},
};
use ssx_json::{Value, json};
use std::fs;
#[path = "support/t03_peer.rs"]
mod peer;
use peer::{Process, params, yaml};
#[test]
fn static_assets_and_highlight_boundary_preserve_safe_progressive_rendering() {
    renderer_pagination_context_preserves_original_three_state_contract();
    renderer_omits_json_links_when_json_is_disabled();
    renderer_preserves_packages_scope_with_one_response();
    renderer_explains_the_configured_ranking_strategy();
    renderer_escapes_jev_specialist_labels();
    renderer_explains_publication_entities_and_group_members();
    renderer_preserves_only_safe_highlight_tags();
    renderer_uses_only_normalized_repository_identity();
    let html = PublicPortal::default().landing();
    assert!(html.len() <= 50 * 1024);
    assert!(STYLE.len() + SCRIPT.len() <= 30 * 1024);
    assert_eq!(html.matches("<script>").count(), 1);
    assert!(
        !html.contains("<script src=")
            && !html.contains("@import")
            && !html.contains("fonts.googleapis")
    );
    assert_eq!(
        content_markup(
            "before <STRONG>a <img src=x></strong> <em onclick=x>bad</em> <mark>x&y</mark>"
        ),
        "before <strong>a &lt;img src=x&gt;</strong> &lt;em onclick=x&gt;bad&lt;/em&gt; <mark>x&amp;y</mark>"
    );
    assert_eq!(
        content_markup("<strong>unclosed <em>safe</em>"),
        "&lt;strong&gt;unclosed <em>safe</em>"
    );

    let request = ssx_domain::SearchRequest {
        query: "<query>".into(),
        ..Default::default()
    };
    let response = ssx_domain::SearchResponse {
        query: request.query.clone(),
        results: vec![ssx_domain::SearchResult {
            url: "javascript:alert(1)".into(),
            title: r#"<script>alert("x")</script>"#.into(),
            content: "<img src=x onerror=alert(1)>".into(),
            ..Default::default()
        }],
        ..Default::default()
    };

    let result_html = PublicPortal::default().search(&response, &Value::Null, &request);
    // Preserve the original title, snippet, and URL checks (F:L548, F:L549, F:L551).
    assert!(result_html.contains("&lt;script&gt;alert(&quot;x&quot;)&lt;/script&gt;"));
    assert!(result_html.contains("&lt;img src=x onerror=alert(1)&gt;"));
    assert!(!result_html.contains("javascript:"));
    assert_unlinked_result(&result_html, r#"<script>alert("x")</script>"#);
}

fn assert_unlinked_result(body: &str, expected_title: &str) {
    let document = scraper::Html::parse_document(body);
    let card_selector = scraper::Selector::parse("article[data-result-card]").unwrap();
    let title_selector = scraper::Selector::parse("h2 > span.result-title").unwrap();
    let link_selector = scraper::Selector::parse("a[href]").unwrap();
    let mut cards = document.select(&card_selector);
    let card = cards.next().expect("the unsafe URL retains a result card");
    assert!(cards.next().is_none());
    let title = card
        .select(&title_selector)
        .next()
        .expect("readable non-link title");
    assert_eq!(title.text().collect::<String>(), expected_title);
    assert!(
        card.text()
            .collect::<String>()
            .contains("This result has no safe web destination.")
    );
    assert!(card.select(&link_selector).next().is_none());
}

fn renderer_preserves_only_safe_highlight_tags() {
    let request = ssx_domain::SearchRequest {
        query: "match".into(),
        ..Default::default()
    };
    let response = ssx_domain::SearchResponse {
        query: request.query.clone(),
        results: vec![ssx_domain::SearchResult {
            url: "https://example.com".into(),
            title: "Highlighted result".into(),
            content: r#"<strong>match</strong> <em>context</em> <strong onclick="alert(1)">unsafe</strong>"#
                .into(),
            ..Default::default()
        }],
        ..Default::default()
    };

    let html = PublicPortal::default().search(&response, &Value::Null, &request);
    // Preserve the original fixture and highlight predicates (F:L583–F:L585).
    assert!(html.contains("<strong>match</strong>"));
    assert!(html.contains("<em>context</em>"));
    assert!(html.contains("&lt;strong onclick=&quot;alert(1)&quot;&gt;unsafe&lt;/strong&gt;"));
    assert!(!html.contains("<strong onclick="));
}

fn renderer_preserves_packages_scope_with_one_response() {
    use ssx_domain::{EngineOutcome, ScopeDecision, SearchRequest, SearchResponse, SearchResult};

    let portal = PublicPortal::new(
        &json!({"engines": [
            {"name": "npm", "categories": ["packages"]},
            {"name": "crates", "categories": ["packages"]},
            {"name": "wikipedia", "categories": ["general"]},
        ]}),
        &["html".into(), "json".into()].into(),
        "dark",
    );
    let request = SearchRequest {
        query: "valkey".into(),
        categories: Some(vec!["packages".into()]),
        ..Default::default()
    };
    let response = SearchResponse {
        query: request.query.clone(),
        results: vec![SearchResult {
            url: "https://example.com".into(),
            title: "A result".into(),
            engine: "npm".into(),
            ..Default::default()
        }],
        scope: ScopeDecision {
            selected_engines: vec!["npm".into(), "crates".into()],
            resolved_categories: vec!["packages".into()],
            ..Default::default()
        },
        engine_outcomes: vec![
            EngineOutcome {
                engine: "npm".into(),
                status: "ok".into(),
                result_count: 1,
                ..Default::default()
            },
            EngineOutcome {
                engine: "crates".into(),
                status: "timeout".into(),
                ..Default::default()
            },
        ],
        partial: true,
        ..Default::default()
    };

    let html = portal.search(&response, &Value::Null, &request);
    // F:L642 and F:L645 apply to the same rendered Packages response.
    assert!(html.contains(r#"option value="packages" selected"#));
    assert!(html.contains("packages · 1 of 2 sources answered"));

    // F:L646 exercises a supplied formatter status with no adapter dispatch.
    let moderate = SearchRequest {
        safesearch: 1,
        ..request
    };
    let meta = json!({"enforcement": {"safesearch": {
        "requested": 1, "status": "partially_enforced", "reason": "one source"
    }}});
    let output = portal.search(&response, &meta, &moderate);
    let document = scraper::Html::parse_document(&output);
    let selector = scraper::Selector::parse(
        r#"p.enforcement[data-filter="safesearch"][data-status="partially_enforced"]"#,
    )
    .unwrap();
    let status = document.select(&selector).next().unwrap();
    assert!(
        status
            .text()
            .collect::<String>()
            .contains("partially enforced")
    );
}

fn renderer_explains_the_configured_ranking_strategy() {
    let portal = PublicPortal::default();
    let request = ssx_domain::SearchRequest {
        query: "climate".into(),
        ..Default::default()
    };
    let mut response = ssx_domain::SearchResponse {
        query: request.query.clone(),
        results: vec![ssx_domain::SearchResult {
            url: "https://docs.example.com/guide".into(),
            title: "A useful guide".into(),
            category: "science".into(),
            engine: "brave".into(),
            engines: ["brave".into(), "wikipedia".into()].into(),
            tier: 1,
            ..Default::default()
        }],
        ..Default::default()
    };
    let explanation = scraper::Selector::parse("details.result-explanation").unwrap();
    let render = |response: &ssx_domain::SearchResponse| {
        scraper::Html::parse_document(&portal.search(response, &Value::Null, &request))
    };
    let explanation_text = |document: &scraper::Html| {
        let details = document.select(&explanation).next().unwrap();
        details.text().collect::<String>()
    };

    let document = render(&response);
    let source_pills = scraper::Selector::parse("#result-1 .result-meta .result-pill").unwrap();
    let labels: Vec<String> = document
        .select(&source_pills)
        .map(|pill| pill.text().collect())
        .collect();
    // F:L665 requires both source labels on the same result.
    assert_eq!(labels, ["Brave", "Wikipedia"]);

    let presence = explanation_text(&document);
    assert!(presence.contains("Cross-source presence"));
    assert!(!presence.contains("Reciprocal rank fusion (k=60)"));

    response.ranking_explanation = "tier_then_reciprocal_rank_fusion_k60".into();
    let reciprocal_rank_fusion = explanation_text(&render(&response));
    assert!(reciprocal_rank_fusion.contains("Reciprocal rank fusion (k=60)"));
    assert!(reciprocal_rank_fusion.contains("it is not confidence"));
    assert!(!reciprocal_rank_fusion.contains("Cross-source presence"));
}

fn renderer_explains_publication_entities_and_group_members() {
    let publication = |engine: &str, url: &str, title: &str, data: Value, fields: &[&str]| {
        ssx_domain::SearchResult {
            url: url.into(),
            title: title.into(),
            engine: engine.into(),
            category: "science".into(),
            payload: Some(json!({
                "schema_version": 1,
                "domain": "science",
                "type": "publication",
                "data": data,
                "provenance": {
                    "engine": engine,
                    "adapter_fields": fields,
                    "inferred_fields": [],
                },
            })),
            ..Default::default()
        }
    };
    let request = ssx_domain::SearchRequest {
        query: "paper".into(),
        ..Default::default()
    };
    let response = ssx_domain::SearchResponse {
        query: request.query.clone(),
        results: vec![
            publication(
                "pubmed",
                "https://pubmed.ncbi.nlm.nih.gov/123456/",
                "Paper",
                json!({
                    "doi": "10.1000/example",
                    "pmid": "123456",
                    "title": "Paper",
                    "description<img>": "Original description",
                }),
                &["doi", "pmid", "title", "description<img>"],
            ),
            ssx_domain::SearchResult {
                url: "http://127.0.0.1/private".into(),
                title: "Local result".into(),
                ..Default::default()
            },
            publication(
                "openalex",
                "https://doi.org/10.1000/example",
                "Alternate title",
                json!({
                    "doi": "10.1000/example",
                    "title": "Alternate title",
                    "description<img>": "Alternate description",
                }),
                &["doi", "title", "description<img>"],
            ),
        ],
        ..Default::default()
    };
    let html = PublicPortal::default().search(&response, &Value::Null, &request);
    let document = scraper::Html::parse_document(&html);
    let explanation = scraper::Selector::parse("#result-1 details.result-explanation").unwrap();
    let details = document.select(&explanation).next().unwrap();
    let text = details.text().collect::<String>();
    // The original publication labels and nonadjacent member links (F:L778–F:L779, F:L733).
    assert!(text.contains("doi — doi: 10.1000/example"));
    assert!(text.contains("pmid — pmid: 123456"));
    // F:L732 keeps the source conflict label as text within the disclosure.
    assert!(text.contains("Source-reported conflicts: description<img>, title"));
    assert!(details.html().contains("description&lt;img&gt;"));
    let image = scraper::Selector::parse("img").unwrap();
    assert!(details.select(&image).next().is_none());
    let links = scraper::Selector::parse("a.explanation-link").unwrap();
    let member_links: Vec<_> = details
        .select(&links)
        .map(|link| link.value().attr("href").unwrap())
        .collect();
    assert_eq!(member_links, ["#result-1", "#result-3"]);

    // F:L748 binds the legacy reason to the local result's handoff disclosure.
    let local_handoff = scraper::Selector::parse(
        r#"#result-2 details.result-explanation [data-status="ineligible"]"#,
    )
    .unwrap();
    let status = document.select(&local_handoff).next().unwrap();
    assert_eq!(status.text().collect::<String>(), "not eligible");
    let handoff = scraper::ElementRef::wrap(status.parent().unwrap()).unwrap();
    assert!(
        handoff
            .text()
            .collect::<String>()
            .contains("non-global literal IP address")
    );
}

fn renderer_escapes_jev_specialist_labels() {
    let request = ssx_domain::SearchRequest {
        query: "query".into(),
        ..Default::default()
    };
    let response = ssx_domain::SearchResponse {
        query: request.query.clone(),
        results: vec![ssx_domain::SearchResult {
            url: "https://example.com".into(),
            title: "A result".into(),
            ..Default::default()
        }],
        scope: ssx_domain::ScopeDecision {
            jev_added_engines: vec!["pubmed".into(), "<script>bad</script>".into()],
            ..Default::default()
        },
        ..Default::default()
    };
    let discovery = json!({ "engines": [{ "name": "pubmed", "display_name": "PubMed" }] });
    let formats = std::collections::BTreeSet::from(["html".into(), "json".into()]);
    let portal = PublicPortal::new(&discovery, &formats, "dark");
    let html = portal.search(&response, &Value::Null, &request);
    let document = scraper::Html::parse_document(&html);
    let notes = scraper::Selector::parse("p.scope-note").unwrap();
    let notice = document
        .select(&notes)
        .find(|note| {
            note.text()
                .collect::<String>()
                .starts_with("Specialists added by Jev:")
        })
        .unwrap();

    // F:L560–F:L561 preserve the fallback label as text and use the configured PubMed name.
    assert_eq!(
        notice.text().collect::<String>(),
        "Specialists added by Jev: PubMed, <script>bad</script>",
    );
    assert!(notice.html().contains("&lt;script&gt;bad&lt;/script&gt;"));
    let script = scraper::Selector::parse("script").unwrap();
    assert!(notice.select(&script).next().is_none());
}

fn renderer_uses_only_normalized_repository_identity() {
    let repository = |name: &str, url: &str| ssx_domain::SearchResult {
        url: url.into(),
        title: "Search repository".into(),
        engine: "github".into(),
        payload: Some(json!({
            "schema_version": 1,
            "domain": "code",
            "type": "repository",
            "data": { "repository": name, "namespace": "repository_override" },
            "provenance": {
                "engine": "github",
                "adapter_fields": ["repository", "namespace"],
                "inferred_fields": [],
            },
        })),
        ..Default::default()
    };
    let request = ssx_domain::SearchRequest {
        query: "search".into(),
        ..Default::default()
    };
    let response = ssx_domain::SearchResponse {
        query: request.query.clone(),
        results: vec![
            repository("example-co/search", "https://github.com/example-co/search"),
            repository("example&co/search", "https://github.com/example-co/other"),
        ],
        ..Default::default()
    };
    let html = PublicPortal::default().search(&response, &Value::Null, &request);
    let document = scraper::Html::parse_document(&html);
    let explanations = scraper::Selector::parse("details.result-explanation").unwrap();
    let mut details = document.select(&explanations);
    let valid = details.next().unwrap().text().collect::<String>();
    let invalid = details.next().unwrap().text().collect::<String>();
    assert!(valid.contains("github_repository — repository: example-co/search"));
    assert!(!valid.contains("repository_override"));
    assert!(
        invalid
            .contains("unsupported for this result (invalid inferred or conflicting identifier)")
    );
    assert!(!invalid.contains("example&co/search"));
    assert!(!invalid.contains("repository_override"));
}

fn renderer_omits_json_links_when_json_is_disabled() {
    let request = ssx_domain::SearchRequest {
        query: "climate".into(),
        ..Default::default()
    };
    let response = ssx_domain::SearchResponse {
        query: request.query.clone(),
        results: vec![ssx_domain::SearchResult {
            url: "https://docs.example.com/guide".into(),
            title: "A useful guide".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let mut formats = std::collections::BTreeSet::from(["html".into(), "yaml".into()]);
    let disabled = PublicPortal::new(&Value::Null, &formats, "dark");
    formats.insert("json".into());
    let enabled = PublicPortal::new(&Value::Null, &formats, "dark");

    let enabled_html = enabled.search(&response, &Value::Null, &request);
    assert!(enabled_html.contains("Open JSON view ↗"));
    assert!(enabled_html.contains("format=json"));

    // Preserve the original formatter assertions F:L696 and F:L697.
    let disabled_html = disabled.search(&response, &Value::Null, &request);
    assert!(disabled_html.contains("A useful guide"));
    assert!(disabled_html.contains("Open YAML view ↗"));
    assert!(!disabled_html.contains("Open JSON view ↗"));
    assert!(!disabled_html.contains("format=json"));
}

// Keep the established top-level HTTP inventory; execute the pure formatter
// pagination cases from its existing static-assets/formatter boundary test.
fn renderer_pagination_context_preserves_original_three_state_contract() {
    let portal = PublicPortal::default();
    let links = scraper::Selector::parse("nav.pagination a").unwrap();
    for (page, previous, next) in [
        ("1", None, "2"),
        ("2", Some("1"), "3"),
        (
            "18446744073709551617",
            Some("18446744073709551616"),
            "18446744073709551618",
        ),
    ] {
        let request = ssx_domain::SearchRequest {
            query: "query & + / <snow> ☃".into(),
            categories: Some(vec!["general".into(), "science".into()]),
            engines: Some(vec!["openalex".into()]),
            language: "fr".into(),
            time_range: Some("month".into()),
            date_from: Some("2024-02-29".into()),
            date_to: Some("2024-03-01".into()),
            safesearch: 1,
            page: ssx_domain::SearchPage::new(page).unwrap(),
            interactive_timeout_ms: Some(1200),
            ..Default::default()
        };
        let expected_href = |page: &str| {
            let mut url = url::form_urlencoded::Serializer::new("/search?".to_owned());
            url.extend_pairs([
                ("categories", "general,science"),
                ("date_from", "2024-02-29"),
                ("date_to", "2024-03-01"),
                ("engines", "openalex"),
                ("interactive_timeout_ms", "1200"),
                ("language", "fr"),
                ("pageno", page),
                ("q", "query & + / <snow> ☃"),
                ("safesearch", "1"),
                ("time_range", "month"),
            ]);
            url.finish()
        };
        for populated in [false, true] {
            let response = ssx_domain::SearchResponse {
                query: request.query.clone(),
                results: if populated {
                    vec![ssx_domain::SearchResult {
                        url: "https://docs.example.com/guide".into(),
                        title: "A useful guide".into(),
                        ..Default::default()
                    }]
                } else {
                    vec![]
                },
                ..Default::default()
            };
            // This untyped metadata is not a source of pagination authority.
            let meta = json!({"has_more": false});
            let wire_before = ssx_http::formats::json_document(&response, meta.clone());
            let default_html = portal.search(&response, &meta, &request);
            for has_more in [None, Some(false), Some(true)] {
                let output = portal.search_with_context(
                    &response,
                    &meta,
                    &request,
                    PortalRenderContext { has_more },
                );
                if has_more.is_none() {
                    assert_eq!(output, default_html);
                }
                let next_available = match has_more {
                    None => populated,
                    Some(value) => value,
                };
                let document = scraper::Html::parse_document(&output);
                let actual = document
                    .select(&links)
                    .map(|link| {
                        (
                            link.value().attr("aria-label").unwrap().to_owned(),
                            link.value().attr("href").unwrap().to_owned(),
                            link.text().collect::<String>(),
                        )
                    })
                    .collect::<Vec<_>>();
                let mut expected = Vec::new();
                if let Some(previous) = previous {
                    expected.push((
                        "Previous result page".into(),
                        expected_href(previous),
                        "← Previous".into(),
                    ));
                }
                if next_available {
                    expected.push((
                        if has_more.is_none() {
                            "Try next result page"
                        } else {
                            "Next result page"
                        }
                        .into(),
                        expected_href(next),
                        if has_more.is_none() {
                            "Try next page →"
                        } else {
                            "Next page →"
                        }
                        .into(),
                    ));
                }
                assert_eq!(
                    actual, expected,
                    "page={page} populated={populated} has_more={has_more:?}"
                );
                assert_eq!(
                    output.contains(" · more may be available"),
                    has_more.is_none() && populated,
                );
                assert_eq!(
                    output.contains("<nav class=\"pagination\""),
                    previous.is_some() || next_available
                );
                assert_eq!(
                    ssx_http::formats::json_document(&response, meta.clone()),
                    wire_before
                );
            }
        }
    }
}

fn validate_pagination_href(
    href: Option<&str>,
    label: &str,
    expected_fields: &[(&str, &str)],
) -> Result<(), String> {
    let Some((path, query)) = href.and_then(|href| href.split_once('?')) else {
        return Err(format!("{label}: missing search link query"));
    };
    if path != "/search" {
        return Err(format!("{label}: unexpected path {path}"));
    }
    let pairs: Vec<_> = url::form_urlencoded::parse(query.as_bytes()).collect();
    for &(field, expected) in expected_fields {
        let actual = pairs
            .iter()
            .filter(|(key, _)| key == field)
            .map(|(_, value)| value.as_ref());
        if !actual.eq([expected]) {
            return Err(format!("{label}: expected exactly one {field}={expected}"));
        }
    }
    Ok(())
}

fn validate_inherited_pagination(body: &str) -> Result<(), String> {
    let document = scraper::Html::parse_document(body);
    for (label, page) in [("Previous result page", "1"), ("Try next result page", "3")] {
        let selector =
            scraper::Selector::parse(&format!(r#"nav.pagination a[aria-label="{label}"]"#,))
                .unwrap();
        let matches: Vec<_> = document.select(&selector).collect();
        let [link] = matches.as_slice() else {
            return Err(format!("{label}: expected exactly one pagination link"));
        };
        validate_pagination_href(
            link.attr("href"),
            label,
            &[
                ("q", "test"),
                ("categories", "general"),
                ("time_range", "month"),
                ("pageno", page),
            ],
        )?;
    }
    Ok(())
}

#[tokio::test]
async fn inherited_scope_and_date_journeys_cover_all_16_literal_assertions() {
    let mut p = Process::start("inherited", "contract");
    let (status, body) = p
        .get(
            "/search?q=test&categories=general&pageno=2&time_range=month",
            "inherited-scope",
        )
        .await;
    assert_eq!(status, 200);
    for literal in [
        "Scope and filters",
        "name=\"categories\"",
        "value=\"general\"",
        "Past month",
        "← Previous",
        "Try next page →",
        "Why this result appeared",
        "Cross-source presence",
        "it is not confidence",
        "unsupported for this result",
        "structurally eligible",
    ] {
        assert!(body.contains(literal), "missing source assertion {literal}");
    }
    validate_inherited_pagination(&body).expect("inherited page-one and page-three URLs");

    let wrong_previous = body.replacen("pageno=1", "pageno=4", 1);
    assert_eq!(
        validate_inherited_pagination(&wrong_previous).unwrap_err(),
        "Previous result page: expected exactly one pageno=1"
    );
    let wrong_next = body.replacen("pageno=3", "pageno=4", 1);
    assert_eq!(
        validate_inherited_pagination(&wrong_next).unwrap_err(),
        "Try next result page: expected exactly one pageno=3"
    );
    let duplicate_page = body.replacen("pageno=1", "pageno=1&amp;pageno=1", 1);
    assert_eq!(
        validate_inherited_pagination(&duplicate_page).unwrap_err(),
        "Previous result page: expected exactly one pageno=1"
    );
    let duplicate_link = body.replacen(
        "</nav>",
        r#"<a aria-label="Previous result page">Duplicate Previous</a></nav>"#,
        1,
    );
    assert_eq!(
        validate_inherited_pagination(&duplicate_link).unwrap_err(),
        "Previous result page: expected exactly one pagination link"
    );
    let (status, body) = p
        .get(
            "/search?q=climate&engines=openalex&date_from=2024-02-29",
            "inherited-date",
        )
        .await;
    assert_eq!(status, 200);
    for literal in [
        "name=\"date_from\" value=\"2024-02-29\"",
        "date_from=2024-02-29",
        "published from (2024-02-29): enforced",
    ] {
        assert!(body.contains(literal), "missing source assertion {literal}");
    }
    let source: Value = ssx_json::from_str(include_str!(
        "../../../docs/rust-rewrite/t02/original-bindings.json"
    ))
    .unwrap();
    let nodes = source["bindings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|b| b["owner"] == "T03")
        .collect::<Vec<_>>();
    assert_eq!(nodes.len(), 2);
    assert_eq!(
        nodes
            .iter()
            .map(|b| b["assertions"].as_array().unwrap().len())
            .sum::<usize>(),
        16
    );
    fs::write(
        p.out.join("source-assertions.json"),
        ssx_json::to_string(&nodes).unwrap(),
    )
    .unwrap();
    assert_eq!(p.calls(), 3);
    p.stop().await;
}

fn yaml_preserves_jev_routing_metadata() {
    let response = ssx_domain::SearchResponse {
        query: "query".into(),
        results: vec![ssx_domain::SearchResult {
            url: "https://example.com".into(),
            title: "A result".into(),
            ..Default::default()
        }],
        scope: ssx_domain::ScopeDecision {
            jev_added_engines: vec!["pubmed".into()],
            jev_scores: [("pubmed".into(), ssx_domain::FiniteF64::new(0.91).unwrap())].into(),
            ..Default::default()
        },
        ..Default::default()
    };
    let meta = ssx_http::formats::meta(&response, &[]);
    let body = ssx_http::formats::yaml_document(&response, &meta);
    // Preserve the original YAML metadata contract (F:L569).
    assert_eq!(
        yaml(&body)["meta"]["jev_routing"],
        json!({"added_engines": ["pubmed"], "scores": {"pubmed": 0.91}})
    );
}

#[tokio::test]
async fn browser_enforcement_uses_capture_without_changing_machine_contract() {
    yaml_preserves_jev_routing_metadata();
    let mut p = Process::start("metadata", "contract");
    let query = "q=climate&engines=openalex&date_from=2024-02-29&date_to=2024-03-01&language=fr&pageno=18446744073709551617&safesearch=1";
    let (status, html) = p.get(&format!("/search?{query}"), "metadata-html").await;
    assert_eq!(status, 200);
    let (_, body) = p
        .get(&format!("/search?{query}&format=json"), "metadata-json")
        .await;
    let json: Value = ssx_json::from_str(&body).unwrap();
    assert!(json["meta"].get("enforcement").is_none());
    let (_, body) = p
        .get(&format!("/search?{query}&format=yaml"), "metadata-yaml")
        .await;
    let yaml = yaml(&body);
    assert!(yaml["meta"].get("enforcement").is_none());
    for (field, status) in [
        ("language", "unsupported"),
        ("date_from", "enforced"),
        ("date_to", "enforced"),
    ] {
        assert!(html.contains(&format!("data-filter=\"{field}\" data-status=\"{status}\"")));
    }
    for literal in [
        "name=\"date_from\" value=\"2024-02-29\"",
        "name=\"date_to\" value=\"2024-03-01\"",
        "name=\"pageno\" value=\"1\"",
        "pageno=18446744073709551616",
        "pageno=18446744073709551618",
        "date_from=2024-02-29",
        "date_to=2024-03-01",
        "language=fr",
        "format=json",
        "format=yaml",
    ] {
        assert!(html.contains(literal), "missing state {literal}");
    }
    assert_eq!(p.calls(), 3);
    p.stop().await;
}

#[tokio::test]
async fn malicious_optional_empty_partial_and_unavailable_states_are_truthful() {
    let mut api_empty = ssx_domain::SearchResponse {
        query: "climate".into(),
        results: vec![ssx_domain::SearchResult {
            url: "https://example.com".into(),
            title: "A result".into(),
            engine: "example".into(),
            ..Default::default()
        }],
        scope: ssx_domain::ScopeDecision {
            selected_engines: vec!["google", "reddit", "duckduckgo", "example"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            ..Default::default()
        },
        partial: true,
        engine_outcomes: vec![
            ssx_domain::EngineOutcome {
                engine: "google".into(),
                status: "blocked".into(),
                result_count: 0,
                ..Default::default()
            },
            ssx_domain::EngineOutcome {
                engine: "reddit".into(),
                status: "rate_limited".into(),
                result_count: 0,
                ..Default::default()
            },
            ssx_domain::EngineOutcome {
                engine: "example".into(),
                status: "ok".into(),
                result_count: 1,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let request = ssx_domain::SearchRequest {
        query: api_empty.query.clone(),
        ..Default::default()
    };
    let renderer = PublicPortal::default();
    let api_zero_empty = ssx_domain::SearchResponse {
        query: "climate".into(),
        partial: true,
        engine_outcomes: vec![ssx_domain::EngineOutcome {
            engine: "duckduckgo".into(),
            status: "ok".into(),
            result_count: 0,
            ..Default::default()
        }],
        ..Default::default()
    };
    let api_zero_html = renderer.search(&api_zero_empty, &Value::Null, &request);
    assert!(!api_zero_html.contains("Duckduckgo (no results)"));
    assert!(!api_zero_html.contains("class=\"rail-source rail-source-empty\""));
    api_empty
        .empty_engines
        .push(vec!["duckduckgo".into(), "no results".into()]);
    let html = renderer.search(&api_empty, &Value::Null, &request);
    for literal in [
        "Some sources could not answer this search.",
        "Google (blocked)",
        "Reddit (rate limited)",
        "Duckduckgo (no results)",
        "Source status",
    ] {
        assert!(html.contains(literal), "missing formatter output {literal}");
    }
    assert!(html.matches("Google").count() >= 2);

    let mut p = Process::start("states", "contract");
    for (query, wanted) in [
        ("malicious", 200),
        ("local", 200),
        ("missing", 200),
        ("empty", 200),
        ("empty-source", 200),
        ("media", 200),
        ("partial", 200),
        ("all-failed", 503),
        ("long", 200),
        ("groups", 200),
        ("repository-identities", 200),
    ] {
        let (status, body) = p
            .get(
                &format!("/search?q={query}&categories=general"),
                &format!("state-{query}"),
            )
            .await;
        assert_eq!(status, wanted);
        assert_eq!(body.matches("<script>").count(), 1);
        assert!(
            !body.contains("href=\"javascript:")
                && !body.contains("<svg onload")
                && !body.contains("<img src=x")
        );
        match query {
            "malicious" => {
                assert!(body.contains("&lt;img src=x onerror=alert(1)&gt;"));
                assert!(body.contains("<strong>safe match</strong>"));
                assert!(!body.contains("class=\"result-link\""));
                assert_unlinked_result(&body, "<img src=x onerror=alert(1)> & source");
            }
            "local" => {
                let document = scraper::Html::parse_document(&body);
                let handoff = scraper::Selector::parse(
                    r#"#result-1 details.result-explanation [data-status="ineligible"]"#,
                )
                .unwrap();
                let status = document.select(&handoff).next().expect("local handoff");
                assert_eq!(status.text().collect::<String>(), "not eligible");
                let disclosure = scraper::ElementRef::wrap(status.parent().unwrap()).unwrap();
                assert!(
                    disclosure
                        .text()
                        .collect::<String>()
                        .contains("non-global literal IP address")
                );
            }
            "missing" => assert!(!body.contains("<time ")),
            "empty" => {
                assert!(body.contains("No results found") && body.contains("broader query"));
                assert!(!body.contains("Try next page →"));
            }
            "empty-source" => {
                assert!(body.contains("No results from some sources."));
                assert!(
                    body.contains("Beta &lt;source&gt; (successful scrape returned no results)")
                );
                assert!(!body.contains("Some sources could not answer this search."));
                assert!(body.contains("class=\"rail-source rail-source-empty\""));
                assert!(body.contains("<span class=\"rail-source-count\">no results</span>"));
            }
            "media" => {
                assert!(
                    body.contains("image result")
                        && body.contains("security / vulnerability")
                        && body.contains("src=\"https://cdn.example.com/thumb.jpg\"")
                        && body.contains("alt=\"Vulnerability result\"")
                );
                let card = body
                    .split("<article")
                    .find(|part| part.contains("Vulnerability result"))
                    .expect("mixed media and specialist result card");
                let card = card.split("</article>").next().unwrap();
                assert_eq!(card.matches("class=\"result-special\"").count(), 1);
                let badges = card
                    .split("<div class=\"result-special\">")
                    .nth(1)
                    .unwrap()
                    .split("</div>")
                    .next()
                    .unwrap();
                assert!(
                    badges.find("image result").unwrap()
                        < badges.find("security / vulnerability").unwrap()
                );
            }
            "partial" => {
                assert!(body.contains("Some sources could not answer"));
                assert!(body.contains("Beta &lt;source&gt;"));
                assert!(body.contains("class=\"rail-source rail-source-unavailable\""));
            }
            "all-failed" => {
                assert!(
                    body.contains("No configured source returned a result")
                        && body.contains("role=\"alert\"")
                );
                assert!(!body.contains("Try next page →"));
            }
            "groups" => {
                assert!(
                    body.contains("CVE-2026-12345")
                        && body.contains("Source-reported conflicts")
                        && body.contains("#result-2")
                );
                let page_two = assert_grouping_page(&body, 1).expect("next from grouped results");
                assert_grouping_next_link_controls(&page_two);
                let (status, next_body) = p.get(&page_two, "state-groups-page-2").await;
                assert_eq!(status, 200);
                let page_three =
                    assert_grouping_page(&next_body, 2).expect("next from mixed results");
                let (status, empty_body) = p.get(&page_three, "state-groups-page-3").await;
                assert_eq!(status, 200);
                assert!(assert_grouping_page(&empty_body, 3).is_none());
            }
            "repository-identities" => assert_repository_identities(&body),
            _ => {}
        }
    }
    p.stop().await;

    let mut p = Process::start("source-availability", "source-availability");
    compact_formatter_receipt(&p.out);
    let formatter_receipt = json!({
        "schema": "T03_DIRECT_FORMATTER_INPUT_RECEIPT_V1",
        "renderer": "PublicPortal::search",
        "source_assertion_ids": ["F:L599", "F:L600", "F:L601", "F:L602", "F:L603"],
        "input": {
            "response": {
                "query": &api_empty.query,
                "results": api_empty.results.iter().map(|result| json!({
                    "url": &result.url,
                    "title": &result.title,
                    "engine": &result.engine,
                })).collect::<Vec<_>>(),
                "selected_engines": &api_empty.scope.selected_engines,
                "engine_outcomes": api_empty.engine_outcomes.iter().map(|outcome| json!({
                    "engine": &outcome.engine,
                    "status": &outcome.status,
                    "result_count": outcome.result_count,
                })).collect::<Vec<_>>(),
                "partial": api_empty.partial,
                "empty_engines": &api_empty.empty_engines,
            },
            "meta": null,
            "request": {"query": &request.query},
            "responsive_engine_count": api_empty.engine_outcomes.iter().filter(|outcome| outcome.status == "ok").count(),
        },
        "output": {"html": &html},
    });
    let formatter_path = p.out.join("formatter-source-availability.json");
    let formatter_raw = ssx_json::to_string(&formatter_receipt)
        .unwrap()
        .into_bytes();
    fs::write(&formatter_path, &formatter_raw).unwrap();
    let formatter_sha256 = Sha256::digest(&formatter_raw)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let formatter_completion = json!({
        "path": formatter_path.canonicalize().unwrap().to_string_lossy(),
        "sha256": formatter_sha256,
    });
    println!(
        "T03_FORMATTER_RECEIPT {}",
        ssx_json::to_string(&formatter_completion).unwrap()
    );
    let (status, body) = p
        .get(
            "/search?q=source-availability&categories=general",
            "source-availability",
        )
        .await;
    assert_eq!(status, 200);
    assert!(body.contains("Some sources could not answer this search."));
    assert!(body.contains("Google (blocked)"));
    assert!(body.contains("Reddit (rate limited)"));
    assert!(body.contains("Duckduckgo (successful scrape returned no results)"));
    assert!(body.contains("Source status"));
    assert!(body.matches("Google").count() >= 2);
    assert!(body.contains("class=\"rail-source rail-source-unavailable\""));
    assert!(body.contains("class=\"rail-source rail-source-empty\""));
    assert!(body.contains(
        "<li class=\"rail-source rail-source-unavailable\"><span class=\"rail-source-name\">Google</span><span class=\"rail-source-count\">blocked</span></li>"
    ));
    assert!(body.contains(
        "<li class=\"rail-source rail-source-unavailable\"><span class=\"rail-source-name\">Reddit</span><span class=\"rail-source-count\">rate limited</span></li>"
    ));
    assert!(body.contains(
        "<li class=\"rail-source rail-source-empty\"><span class=\"rail-source-name\">Duckduckgo</span><span class=\"rail-source-count\">no results</span></li>"
    ));
    assert!(body.contains("Wikipedia"));
    assert_eq!(p.calls(), 4);
    p.stop().await;
}

fn assert_repository_identities(body: &str) {
    let document = scraper::Html::parse_document(body);
    let cards = scraper::Selector::parse("article[data-result-card]").unwrap();
    let explanation = scraper::Selector::parse("details.result-explanation").unwrap();
    let title = scraper::Selector::parse("h2").unwrap();
    let script = scraper::Selector::parse("script").unwrap();
    let mut labels = Vec::new();
    for card in document.select(&cards) {
        let label = card
            .select(&title)
            .next()
            .unwrap()
            .text()
            .collect::<String>();
        let details = card.select(&explanation).next().unwrap();
        let text = details.text().collect::<String>();
        match label.as_str() {
            "Valid repository result" => {
                assert!(text.contains("github_repository — repository: example-co/search"));
            }
            "Invalid repository result" => {
                assert!(text.contains(
                    "unsupported for this result (invalid inferred or conflicting identifier)"
                ));
                assert!(!text.contains("github_repository"));
            }
            _ => panic!("unexpected repository result {label}"),
        }
        assert!(card.select(&script).next().is_none());
        labels.push(label);
    }
    labels.sort();
    assert_eq!(
        labels,
        ["Invalid repository result", "Valid repository result"]
    );
    for rejected in [
        "repository<script>",
        "repository&lt;script&gt;",
        "example&co",
        "example&amp;co",
    ] {
        assert!(
            !body.contains(rejected),
            "unrecognized metadata leaked: {rejected}"
        );
    }
}

fn assert_grouping_page(body: &str, page: usize) -> Option<String> {
    let document = scraper::Html::parse_document(body);
    let count = |selector| {
        document
            .select(&scraper::Selector::parse(selector).unwrap())
            .count()
    };
    let text = |selector| {
        document
            .select(&scraper::Selector::parse(selector).unwrap())
            .map(|node| node.text().collect::<String>())
            .collect::<Vec<_>>()
    };
    let summaries = text("article[data-result-card] details.result-explanation > summary");
    let groups = text("details.result-explanation [data-status=available]");
    let explanations = text("details.result-explanation");
    let member_links = count("details.result-explanation a[href^='#result-']");
    let current = text("[aria-current=page]");
    assert_eq!(current.len(), 1);
    assert_eq!(
        current[0].trim_end_matches(" · more may be available"),
        format!("Page {page}")
    );
    match page {
        1 => {
            assert_eq!(summaries, ["Why this result appeared"; 2]);
            assert_eq!(groups.len(), 2);
            assert!(groups.iter().all(|group| group.contains("CVE-2026-12345")));
            assert_eq!(member_links, 4);
        }
        2 => {
            assert_eq!(summaries, ["Why this result appeared"; 2]);
            assert_eq!(groups.len(), 1);
            assert!(groups[0].contains("CVE-2026-12345"));
            assert_eq!(member_links, 0);
            assert_eq!(
                explanations
                    .iter()
                    .filter(|text| text
                        .contains("unsupported for this result (missing or unsupported payload)"))
                    .count(),
                1
            );
        }
        3 => {
            assert_eq!(text(".results-list .empty > h2"), ["No results found"]);
            assert_eq!(count("article[data-result-card]"), 0);
            assert!(summaries.is_empty() && groups.is_empty() && explanations.is_empty());
        }
        _ => unreachable!(),
    }
    assert!(!body.contains("expired with its source snapshot"));
    validate_grouping_next_link(&document, page).expect("grouping next-page link contract")
}

fn validate_grouping_next_link(
    document: &scraper::Html,
    page: usize,
) -> Result<Option<String>, String> {
    let next = scraper::Selector::parse(
        "a[aria-label='Next result page'], a[aria-label='Try next result page']",
    )
    .unwrap();
    let links: Vec<_> = document.select(&next).collect();
    if page == 3 {
        return if links.is_empty() {
            Ok(None)
        } else {
            Err("grouping page 3: expected no next-page link".into())
        };
    }
    let label = format!("grouping page {page}");
    let [link] = links.as_slice() else {
        return Err(format!("{label}: expected exactly one next-page link"));
    };
    let next_page = (page + 1).to_string();
    let href = link.attr("href");
    validate_pagination_href(
        href,
        &label,
        &[
            ("q", "groups"),
            ("pageno", &next_page),
            ("categories", "general"),
        ],
    )?;
    Ok(href.map(str::to_owned))
}

fn assert_grouping_next_link_controls(href: &str) {
    let anchor = |url: &str| {
        format!(
            r#"<a aria-label="Try next result page" href="{}">Next</a>"#,
            url.replace('&', "&amp;")
        )
    };
    let validate =
        |html: &str| validate_grouping_next_link(&scraper::Html::parse_fragment(html), 1);
    let original = anchor(href);
    assert_eq!(validate(&original).unwrap().as_deref(), Some(href));
    for invalid in [String::new(), format!("{original}{original}")] {
        assert_eq!(
            validate(&invalid).unwrap_err(),
            "grouping page 1: expected exactly one next-page link"
        );
    }
    assert_eq!(
        validate_grouping_next_link(&scraper::Html::parse_fragment(&original), 3).unwrap_err(),
        "grouping page 3: expected no next-page link"
    );

    let (path, query) = href.split_once('?').unwrap();
    for (field, value) in [("q", "groups"), ("pageno", "2"), ("categories", "general")] {
        let mut remaining = url::form_urlencoded::Serializer::new(String::new());
        remaining.extend_pairs(
            url::form_urlencoded::parse(query.as_bytes()).filter(|(key, _)| key != field),
        );
        let missing = format!("{path}?{}", remaining.finish());
        let duplicate = format!("{href}&{field}={value}");
        for invalid in [missing, duplicate] {
            assert_eq!(
                validate(&anchor(&invalid)).unwrap_err(),
                format!("grouping page 1: expected exactly one {field}={value}")
            );
        }
    }
    assert_eq!(
        validate(&anchor(&format!("{href}&categories=science"))).unwrap_err(),
        "grouping page 1: expected exactly one categories=general"
    );
}

#[tokio::test]
async fn unavailable_machine_format_keeps_the_legacy_unknown_scope_summary() {
    let mut p = Process::start("unavailable-format", "unavailable");
    let (status, html) = p
        .get(
            "/search?q=test&categories=general&format=html",
            "unavailable-html",
        )
        .await;
    assert_eq!(status, 503);
    assert!(html.contains("Scope and filters"));
    assert!(html.contains("0 of 2 sources answered"));
    assert_eq!(p.calls(), 0);

    let (status, body) = p
        .get(
            "/search?q=test&categories=general&format=yaml",
            "unavailable-yaml",
        )
        .await;
    assert_eq!(status, 503);
    let normalized = body
        .lines()
        .map(|line| {
            if line.starts_with("  query_id: ") {
                "  query_id: <opaque>"
            } else {
                line
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        normalized,
        concat!(
            "query: test\n",
            "meta:\n",
            "  response_time_ms: 0\n",
            "  cached: false\n",
            "  partial: false\n",
            "  deadline_exceeded: false\n",
            "  query_id: <opaque>\n",
            "  advisories: []\n",
            "  engine_count: 0\n",
            "  responsive: 0\n",
            "results: []\n",
            "---\n",
            "## Results Summary\n\n",
            "**? engines responded** of ? active. 0 results returned in 0.0s.\n\n",
            "For **test**, the top results cover:\n\n",
            "> all (no engines available)."
        )
    );
    assert_eq!(p.calls(), 0);
    p.stop().await;
}

fn compact_formatter_receipt(directory: &std::path::Path) {
    use ssx_domain::{FiniteF64, SearchRequest, SearchResponse, SearchResult};

    // The original compact fixture has one ordinary result and no supported
    // entity identifier. Native grouping derives its state from that result.
    let result = SearchResult {
        url: "https://example.com".into(),
        title: "A result".into(),
        content: "A compact explanation fixture".into(),
        engine: "brave".into(),
        score: FiniteF64::new(1.0).unwrap(),
        position: 1,
        ..Default::default()
    };
    let request = SearchRequest {
        query: "query".into(),
        ..Default::default()
    };
    let input = json!({
        "query": request.query,
        "results": [{
            "url": result.url,
            "title": result.title,
            "content": result.content,
            "engine": result.engine,
            "engines": result.engines,
            "score": result.score,
            "position": result.position,
            "category": result.category,
            "published_date": result.published_date,
            "thumbnail": result.thumbnail,
            "img_src": result.img_src,
            "tier": result.tier,
            "has_media": result.media.is_some(),
            "payload": result.payload,
            "work_group": result.work_group
        }],
        "meta": null
    });
    let response = SearchResponse {
        query: request.query.clone(),
        results: vec![result],
        ..Default::default()
    };
    let html = PublicPortal::default().search(&response, &Value::Null, &request);
    assert!(html.contains("A compact explanation fixture"));
    assert!(html.len() <= 50 * 1024);
    let receipt = json!({
        "schema": "T03_COMPACT_FORMATTER_RECEIPT_V1",
        "input": input,
        "html": html
    });
    let path = directory.join("formatter-compact-results.json");
    let raw = ssx_json::to_string(&receipt).unwrap();
    fs::write(&path, raw.as_bytes()).unwrap();
    let sha256 = Sha256::digest(raw.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    println!(
        "T03_COMPACT_FORMATTER_RECEIPT {}",
        json!({"path":path.canonicalize().unwrap().to_string_lossy(),"sha256":sha256})
    );
}

#[tokio::test]
async fn invalid_and_sensitive_submissions_keep_only_escaped_public_fields_without_dispatch() {
    let mut p = Process::start("denials", "contract");
    for (id, query, status, field) in [
        (
            "strict",
            params(&[
                ("q", "<query>"),
                ("safesearch", "2"),
                ("api_key", "never-echo-this-secret"),
            ]),
            400,
            "safesearch",
        ),
        (
            "date",
            params(&[("q", "repair"), ("date_from", "<img src=x>")]),
            400,
            "date_from",
        ),
        (
            "restricted",
            params(&[("q", "repair"), ("engines", "hibp")]),
            403,
            "engines",
        ),
        (
            "page",
            params(&[("q", "retained"), ("pageno", "1.5")]),
            400,
            "",
        ),
    ] {
        let (actual, body) = p
            .get(&format!("/search?{query}"), &format!("deny-{id}"))
            .await;
        assert_eq!(actual, status);
        assert!(body.contains("class=\"search-input\""));
        assert!(!body.contains("never-echo-this-secret"));
        if !field.is_empty() {
            assert!(body.contains(&format!("data-invalid-field=\"{field}\"")));
        }
        if id == "date" {
            assert!(body.contains("type=\"text\" value=\"&lt;img src=x&gt;\""));
            let document = scraper::Html::parse_document(&body);
            let repair = scraper::Selector::parse(
                r#"input[name="date_from"][aria-invalid="true"][aria-describedby="portal-error publication-date-note"]"#,
            )
            .unwrap();
            assert_eq!(document.select(&repair).count(), 1);
        }
        if id == "strict" {
            assert!(body.contains("value=\"&lt;query&gt;\""));
            let document = scraper::Html::parse_document(&body);
            let alert = scraper::Selector::parse("main #portal-error[role=alert]").unwrap();
            let mut alerts = document.select(&alert);
            let error = alerts.next().expect("error shell exposes an alert");
            assert!(alerts.next().is_none());
            assert!(
                error
                    .text()
                    .collect::<String>()
                    .contains("Field: safesearch")
            );
        }
    }
    assert_eq!(p.calls(), 0);
    p.stop().await;
}

#[tokio::test]
async fn cached_rate_limited_and_disabled_format_errors_retain_query_and_join() {
    for (scenario, wanted) in [
        ("cached-error", 503),
        ("rate-limited", 429),
        ("html-disabled", 403),
    ] {
        let mut p = Process::start(scenario, scenario);
        let (status, body) = p
            .get("/search?q=keep-me&categories=general", "error-recovery")
            .await;
        assert_eq!(status, wanted);
        assert!(
            body.contains("value=\"keep-me\"")
                && body.contains("value=\"general\"")
                && body.contains("role=\"alert\"")
        );
        assert_eq!(p.calls(), 0);
        p.stop().await;
    }
}

#[tokio::test]
async fn exact_page_limit_keeps_current_previous_and_disables_only_unadmitted_next() {
    let mut p = Process::start("page-limit", "contract");
    let page = "9".repeat(4300);
    let previous = format!("{}8", "9".repeat(4299));
    let (status, body) = p
        .get(
            &format!("/search?q=boundary&categories=general&pageno={page}"),
            "page-limit",
        )
        .await;
    assert_eq!(status, 200);
    assert!(body.contains(&format!("aria-current=\"page\">Page {page}")));
    assert!(body.contains(&format!("pageno={previous}")));
    assert!(body.contains("aria-disabled=\"true\">Next page unavailable (page number limit)"));
    assert!(!body.contains(&format!("pageno=1{}", "0".repeat(4300))));
    p.stop().await;
}

#[tokio::test]
async fn public_routes_ignore_opaque_cookie_bytes() {
    peer::public_cookie_equivalence("__Host-slopsearx_session=opaque-cookie-control").await;
}

#[tokio::test]
async fn blank_optional_html_bounds_are_absent_and_machine_blanks_stay_rejected() {
    let mut p = Process::start("blank-bounds", "contract");
    for method in ["GET", "POST"] {
        for format in ["html", "json", "yaml"] {
            for (case, from, to, selection, engines) in [
                ("both-empty", "", "", ("categories", "general"), 2),
                ("from-only", "2024-02-29", "", ("engines", "openalex"), 1),
                ("to-only", "", "2024-03-01", ("engines", "openalex"), 1),
            ] {
                let fields = params(&[
                    ("q", "blank-bounds"),
                    ("format", format),
                    selection,
                    ("date_from", from),
                    ("date_to", to),
                    ("time_range", ""),
                    ("safesearch", "0"),
                    ("pageno", "1"),
                ]);
                let target = if method == "GET" {
                    format!("/search?{fields}")
                } else {
                    "/search".into()
                };
                let before = p.calls();
                let (status, body) = p
                    .request(
                        method,
                        &target,
                        (method == "POST").then_some(fields.as_str()),
                        None,
                        &format!("blank-{method}-{format}-{case}"),
                    )
                    .await;
                if format == "html" {
                    assert_eq!(status, 200);
                    assert_eq!(p.calls() - before, engines);
                    let document = scraper::Html::parse_document(&body);
                    let hint = scraper::Selector::parse("#publication-date-note").unwrap();
                    let hint = document.select(&hint).next().unwrap();
                    assert!(
                        hint.text()
                            .any(|text| text.contains("Only dates you enter are applied."))
                    );
                    for (name, value) in [("date_from", from), ("date_to", to)] {
                        let selector = scraper::Selector::parse(&format!(
                            r#"input[type="date"][name="{name}"][aria-describedby="publication-date-note"]"#,
                        ))
                        .unwrap();
                        let control = document.select(&selector).next().unwrap();
                        assert_eq!(control.value().attr("value"), Some(value));
                    }
                    if case == "both-empty" {
                        assert!(
                            !body.contains("published from (")
                                && !body.contains("published through (")
                        );
                    }
                } else {
                    assert_eq!(status, 400);
                    assert_eq!(p.calls(), before);
                }
            }
        }
    }
    p.stop().await;
}

#[tokio::test]
async fn landing_native_form_submits_query_and_scope_together_from_both_buttons() {
    let mut process = Process::start_with_theme("landing-form", "contract", "darker");
    let (status, body) = process.get("/", "landing-form-source").await;
    assert_eq!(status, 200);
    let document = scraper::Html::parse_document(&body);
    let toggle =
        scraper::Selector::parse("main header button[data-theme-toggle][type=button]").unwrap();
    assert_eq!(document.select(&toggle).count(), 1);
    let forms = scraper::Selector::parse("form").unwrap();
    let form = document.select(&forms).next().unwrap();
    assert_eq!(document.select(&forms).count(), 1);
    assert_eq!(form.value().attr("action"), Some("/search"));
    let controls = scraper::Selector::parse("input[name], select[name]").unwrap();
    let mut fields = Vec::new();
    for control in form.select(&controls) {
        let name = control.value().attr("name").unwrap();
        let value = match name {
            "q" => "first scoped query".to_owned(),
            "categories" => "science".to_owned(),
            "time_range" => "month".to_owned(),
            _ if control.value().name() == "select" => {
                let options = scraper::Selector::parse("option").unwrap();
                let available: Vec<_> = control
                    .select(&options)
                    .filter(|o| o.value().attr("disabled").is_none())
                    .collect();
                let option = available
                    .iter()
                    .find(|o| o.value().attr("selected").is_some())
                    .unwrap_or(&available[0]);
                option.value().attr("value").unwrap_or("").to_owned()
            }
            _ => control.value().attr("value").unwrap_or("").to_owned(),
        };
        fields.push((name.to_owned(), value));
    }
    let buttons = scraper::Selector::parse("button[type=submit]").unwrap();
    assert_eq!(form.select(&buttons).count(), 2);
    for (index, _) in form.select(&buttons).enumerate() {
        let borrowed: Vec<_> = fields
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let target = format!("/search?{}", params(&borrowed));
        let before = process.calls();
        let (status, body) = process
            .get(&target, &format!("landing-submit-{index}"))
            .await;
        assert_eq!(status, 200);
        assert_eq!(
            process.calls() - before,
            1,
            "science scope dispatches only the fixture OpenAlex"
        );
        assert!(body.contains("first scoped query") && body.contains("Past month"));
    }
    process.stop().await;
}
