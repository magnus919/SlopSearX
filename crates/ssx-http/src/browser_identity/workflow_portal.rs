use super::{escape, problem, request_id};
use axum::{
    http::{HeaderMap, header},
    response::{Html, IntoResponse, Response},
};
use ssx_application::browser_identity::{BrowserSavedSearch, BrowserWorkflowPage};
use ssx_domain::browser_identity::BrowserContext;
use std::{collections::BTreeSet, fmt::Write};

pub(super) async fn stylesheet() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        "body{color:#171714;background:#faf9f5;font:1rem/1.5 system-ui,sans-serif;margin:0 auto;max-width:52rem;padding:1rem;overflow-wrap:anywhere}a{color:#164c81}button{font:inherit;padding:.35rem .7rem}a:focus-visible,button:focus-visible{outline:3px solid #164c81;outline-offset:3px}article{border-top:1px solid #706d63;padding:.6rem 0}pre{white-space:pre-wrap}",
    )
}

fn location(id: &str) -> String {
    let mut output = String::from("/workflows/saved_search/");
    for byte in id.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'~') {
            output.push(char::from(byte));
        } else {
            let _ = write!(output, "%{byte:02X}");
        }
    }
    output
}

fn state(item: &BrowserSavedSearch) -> &'static str {
    if item.paused { "Paused" } else { "Active" }
}

pub(super) fn render(
    page: BrowserWorkflowPage,
    context: &BrowserContext,
    mutations: &BTreeSet<String>,
) -> Response {
    let mut html = format!(
        r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>Workflows | SlopSearX</title><link rel="stylesheet" href="/workflows/console.css"></head><body><main><h1>Workflows</h1><p>Workspace: {}</p>"#,
        escape(&context.tenant_label),
    );
    match page {
        BrowserWorkflowPage::Summary(text) => {
            let _ = write!(html, "<pre>{}</pre>", escape(&text));
        }
        BrowserWorkflowPage::SavedSearches(items) => {
            html.push_str("<h2>Saved searches</h2>");
            if items.is_empty() {
                html.push_str("<p role=\"status\">No retained saved searches are available.</p>");
            }
            for item in items {
                let _ = write!(
                    html,
                    "<article><h3><a href=\"{}\">{}</a></h3><p>{}</p></article>",
                    location(&item.id),
                    escape(&item.query),
                    state(&item),
                );
            }
        }
        BrowserWorkflowPage::SavedSearch(item) => {
            let _ = write!(
                html,
                "<h2>{}</h2><p role=\"status\">{}</p><p>Revision {}</p>",
                escape(&item.query),
                state(&item),
                item.revision
            );
            if context.grants.contains("workflow.saved.control")
                && mutations.contains("workflow.saved.control")
            {
                let (action, label) = if item.paused {
                    ("resume", "Resume saved search")
                } else {
                    ("pause", "Pause saved search")
                };
                let Ok(idempotency) = request_id(&HeaderMap::new()) else {
                    return problem(503, "Workflow access temporarily unavailable");
                };
                let _ = write!(
                    html,
                    r#"<form method="post" action="{}/{action}"><p>This changes future runs and resets the comparison baseline.</p><input type="hidden" name="csrf" value="{}"><input type="hidden" name="expected_revision" value="{}"><input type="hidden" name="idempotency_key" value="{idempotency}"><button>{label}</button></form>"#,
                    location(&item.id),
                    escape(context.csrf.expose()),
                    item.revision,
                );
            }
            html.push_str("<p><a href=\"/workflows\">Return to workflows</a></p>");
        }
    }
    let _ = write!(
        html,
        r#"<nav aria-label="Session"><a href="/auth/tenant">Change workspace</a><form method="post" action="/auth/logout"><input type="hidden" name="csrf" value="{}"><button>Sign out</button></form></nav></main></body></html>"#,
        escape(context.csrf.expose())
    );
    Html(html).into_response()
}
