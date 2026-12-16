use super::http_get_with_content_type;
use serde_json::Value;
use std::{collections::BTreeMap, net::SocketAddr};

pub(super) fn assert_landing(
    address: SocketAddr,
    theme: &str,
    toggle: &str,
    public_sources: usize,
) {
    let (status, media, body) = http_get_with_content_type(address, "/");
    assert_eq!(status, 200);
    assert_eq!(media, "text/html; charset=utf-8");
    assert!(body.contains(&format!(
        r#"data-default-theme="{theme}" data-theme="{theme}""#
    )));
    assert!(body.contains(&format!(r#"data-theme-toggle aria-label="{toggle}""#)));
    assert!(body.contains(r#"id="portal-landing-search""#));
    assert!(body.contains(&format!(
        "<strong>{public_sources} configured public sources</strong>"
    )));
}

pub(super) fn assert_errors(address: SocketAddr) {
    let (status, media, body) = http_get_with_content_type(
        address,
        "/search?q=%3Cfixture%3E%26text&engines=wikipedia&safesearch=2&api_key=unreflected-fixture",
    );
    assert_eq!(status, 400);
    assert_eq!(media, "text/html; charset=utf-8");
    assert!(body.contains(r#"role="alert" id="portal-error""#));
    assert!(body.contains(r#"data-invalid-field="safesearch""#));
    assert!(body.contains(r#"aria-invalid="true" aria-describedby="portal-error""#));
    assert!(body.contains("Field: safesearch"));
    assert!(body.contains("&lt;fixture&gt;&amp;text"));
    assert!(!body.contains("<fixture>"));
    assert!(!body.contains("unreflected-fixture"));

    let (status, media, body) =
        http_get_with_content_type(address, "/search?q=fixture+article&engines=wikipedia,hibp");
    assert_eq!(status, 403);
    assert_eq!(media, "text/html; charset=utf-8");
    assert!(body.contains(r#"role="alert" id="portal-error""#));
    assert!(!body.contains(r#"<article class="result""#));
}

pub(super) fn assert_search_views(address: SocketAddr) {
    const SCOPED: &str =
        "/search?engines=wikipedia&language=en&pageno=1&q=fixture+article&safesearch=0";
    const TITLE: &str = "Fixture article";
    const URL: &str = "https://en.wikipedia.org/wiki/Fixture_article";
    const CONTENT: &str = "O04 private upstream content <fixture-data> & text";

    let (status, media, html) = http_get_with_content_type(address, SCOPED);
    assert_eq!(status, 200);
    assert_eq!(media, "text/html; charset=utf-8");
    assert!(html.contains(r#"data-default-theme="darker" data-theme="darker""#));
    assert!(html.contains(r#"data-result-card"#));
    assert!(html.contains(r#"class="rail-source-name">Wikipedia</span>"#));
    assert!(html.contains(&format!(
        r#"href="{URL}" target="_blank" rel="noopener noreferrer">{TITLE}</a>"#
    )));
    assert!(html.contains("O04 private upstream content &lt;fixture-data&gt; &amp; text"));
    assert!(!html.contains("<fixture-data>"));
    scoped_link(&html, r#"aria-label="Try next result page""#, "2", None);
    let json_link = scoped_link(&html, "Open JSON view", "1", Some("json"));
    let yaml_link = scoped_link(&html, "Open YAML view", "1", Some("yaml"));
    let (status, media, body) = http_get_with_content_type(address, &json_link);
    assert_eq!(status, 200);
    assert_eq!(media, "application/json");
    let json: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(json["meta"]["cached"], true);
    let results = json["results"].as_array().unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["title"], TITLE);
    assert_eq!(results[0]["url"], URL);
    assert_eq!(results[0]["content"], CONTENT);

    let (status, media, yaml) = http_get_with_content_type(address, &yaml_link);
    assert_eq!(status, 200);
    assert_eq!(media, "text/vnd.yaml+markdown; charset=utf-8");
    assert!(yaml.contains(TITLE));
    assert!(yaml.contains(URL));
    assert!(yaml.contains(CONTENT));
}

fn scoped_link(html: &str, marker: &str, page: &str, format: Option<&str>) -> String {
    let link = html
        .split("<a ")
        .filter_map(|fragment| fragment.split_once("</a>").map(|(link, _)| link))
        .find(|link| link.contains(marker))
        .expect("scoped portal link");
    let href = link
        .split_once(r#"href=""#)
        .and_then(|(_, after)| after.split_once('"'))
        .expect("link href")
        .0
        .replace("&amp;", "&");
    let (path, query) = href.split_once('?').expect("link query");
    assert_eq!(path, "/search");
    let parameters = query
        .split('&')
        .filter_map(|p| p.split_once('='))
        .collect::<BTreeMap<_, _>>();
    let mut expected = BTreeMap::from([
        ("engines", "wikipedia"),
        ("language", "en"),
        ("pageno", page),
        ("q", "fixture+article"),
        ("safesearch", "0"),
    ]);
    if let Some(format) = format {
        expected.insert("format", format);
    }
    assert_eq!(parameters, expected);
    href
}
