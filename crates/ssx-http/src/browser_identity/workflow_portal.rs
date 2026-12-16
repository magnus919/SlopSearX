use super::{escape, problem, request_id};
use axum::{
    http::{HeaderMap, header},
    response::{Html, IntoResponse, Response},
};
use ssx_application::browser_identity::{
    BrowserEvidenceSection, BrowserStagedCompose, BrowserWorkflowKind, BrowserWorkflowPage,
};
use ssx_domain::browser_identity::BrowserContext;
use std::{collections::BTreeSet, fmt::Write};

pub(super) async fn stylesheet() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        "body{color:#171714;background:#faf9f5;font:1rem/1.5 system-ui,sans-serif;margin:0 auto;max-width:52rem;padding:1rem;overflow-wrap:anywhere}a{color:#164c81}button,input,select{font:inherit;padding:.35rem .7rem}label{display:block;margin:.75rem 0}input,select{box-sizing:border-box;max-width:100%}a:focus-visible,button:focus-visible,input:focus-visible,select:focus-visible{outline:3px solid #164c81;outline-offset:3px}article{border-top:1px solid #706d63;padding:.6rem 0}pre{white-space:break-spaces;overflow-wrap:anywhere}",
    )
}

fn document(heading: &str) -> String {
    let heading = escape(heading);
    format!(
        r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>{heading} | SlopSearX</title><link rel="stylesheet" href="/workflows/console.css"></head><body><main><h1>{heading}</h1>"#
    )
}

pub(super) fn message_page(heading: &str, content: &str) -> Response {
    Html(format!(
        "{0}{content}</main></body></html>",
        document(heading)
    ))
    .into_response()
}

pub(super) fn location(kind: BrowserWorkflowKind, id: &str) -> String {
    let mut output = format!("/workflows/{}/", kind.path());
    for byte in id.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'~') {
            output.push(char::from(byte));
        } else {
            let _ = write!(output, "%{byte:02X}");
        }
    }
    output
}

fn render_json(html: &mut String, value: &ssx_json::Value, budget: usize) {
    let Ok(value) = serde_json::to_string_pretty(value) else {
        html.push_str("<p>Evidence unavailable.</p>");
        return;
    };
    let end = value.floor_char_boundary(budget.min(value.len()));
    let _ = write!(html, "<pre>{}</pre>", escape(&value[..end]));
    if end < value.len() {
        html.push_str("<p>Evidence display truncated.</p>");
    }
}

fn evidence(html: &mut String, sections: Vec<BrowserEvidenceSection>) {
    let budget = 32_768 / sections.len().max(1);
    for section in sections {
        let _ = write!(html, "<h3>{}</h3>", escape(section.title));
        render_json(html, &section.value, budget);
    }
}

enum ActionFields<'a> {
    None,
    Inbox(&'a str),
    Compose(&'a BrowserStagedCompose),
}

fn action_form(
    html: &mut String,
    context: &BrowserContext,
    destination: &str,
    revision: u64,
    consequence: &str,
    label: &str,
    fields: ActionFields<'_>,
) -> Result<(), ()> {
    let idempotency = request_id(&HeaderMap::new()).map_err(|_| ())?;
    let _ = write!(
        html,
        r#"<form method="post" action="{}"><p>{}</p><input type="hidden" name="csrf" value="{}"><input type="hidden" name="expected_revision" value="{revision}"><input type="hidden" name="idempotency_key" value="{}">"#,
        escape(destination),
        escape(consequence),
        escape(context.csrf.expose()),
        escape(&idempotency),
    );
    match fields {
        ActionFields::None => (),
        ActionFields::Inbox(cursor) => {
            let _ = write!(
                html,
                r#"<input type="hidden" name="cursor" value="{}">"#,
                escape(cursor)
            );
        }
        ActionFields::Compose(control) => {
            let _ = write!(
                html,
                r#"<label>Research question <input name="question" required maxlength="{}"></label>
<label>Strategy <select name="strategy">
<option value="triangulate">Triangulate</option><option value="broad">Broad</option>
<option value="fresh">Fresh</option><option value="counterevidence">Counterevidence</option>
</select></label>"#,
                control.max_question_length,
            );
        }
    }
    let _ = write!(html, "<button>{}</button></form>", escape(label));
    Ok(())
}

pub(super) fn render(
    page: BrowserWorkflowPage,
    context: &BrowserContext,
    mutations: &BTreeSet<String>,
) -> Response {
    let mut html = document("Workflows");
    let _ = write!(html, "<p>Workspace: {}</p>", escape(&context.tenant_label));
    match page {
        BrowserWorkflowPage::Summary(text) => {
            let _ = write!(html, "<pre>{}</pre>", escape(&text));
        }
        BrowserWorkflowPage::Index { items, next_cursor } => {
            html.push_str("<h2>Retained workflows</h2>");
            if items.is_empty() {
                html.push_str("<p role=\"status\">No retained workflows are available.</p>");
            }
            for item in items {
                let _ = write!(
                    html,
                    "<article><h3><a href=\"{}\">{}</a></h3><p>{} · {}</p><p>{}</p></article>",
                    location(item.kind, &item.id),
                    escape(&item.title),
                    item.kind.label(),
                    escape(&item.state),
                    escape(&item.summary),
                );
            }
            if let Some(cursor) = next_cursor {
                let query = url::form_urlencoded::Serializer::new(String::new())
                    .append_pair("cursor", &cursor)
                    .finish();
                let _ = write!(
                    html,
                    "<p><a href=\"/workflows?{}\">Next page</a></p>",
                    escape(&query)
                );
            }
        }
        BrowserWorkflowPage::Detail(detail) => {
            let item = detail.item;
            let _ = write!(
                html,
                "<h2>{}</h2><p>{}</p><p role=\"status\">{}</p><p>{}</p>",
                escape(&item.title),
                item.kind.label(),
                escape(&item.state),
                escape(&item.summary),
            );
            if let Some(control) = &detail.research_control {
                if control.cancellation_requested {
                    html.push_str("<p role=\"status\">Cancellation requested. The worker will stop outstanding work and keep completed evidence.</p>");
                }
                for (eligible, action, grant, consequence, label) in [
                    (
                        control.can_cancel,
                        "cancel",
                        "workflow.research.cancel",
                        "Ask the worker to stop outstanding work and keep completed evidence.",
                        "Cancel research",
                    ),
                    (
                        control.can_retry,
                        "retry",
                        "workflow.research.retry",
                        "Queue failed or empty searches for the worker using the remaining budget.",
                        "Retry research",
                    ),
                ] {
                    if eligible
                        && context.grants.contains(grant)
                        && mutations.contains(grant)
                        && action_form(
                            &mut html,
                            context,
                            &format!("{}/{action}", location(item.kind, &item.id)),
                            control.revision,
                            consequence,
                            label,
                            ActionFields::None,
                        )
                        .is_err()
                    {
                        return problem(503, "Workflow access temporarily unavailable");
                    }
                }
            }
            if let Some(control) = &detail.saved_control {
                let _ = write!(html, "<p>Revision {}</p>", control.revision);
            }
            if let Some(control) = &detail.saved_control
                && context.grants.contains("workflow.saved.control")
                && mutations.contains("workflow.saved.control")
            {
                let (action, label) = if control.paused {
                    ("resume", "Resume saved search")
                } else {
                    ("pause", "Pause saved search")
                };
                if action_form(
                    &mut html,
                    context,
                    &format!("{}/{action}", location(item.kind, &item.id)),
                    control.revision,
                    "This changes future runs and resets the comparison baseline.",
                    label,
                    ActionFields::None,
                )
                .is_err()
                {
                    return problem(503, "Workflow access temporarily unavailable");
                }
            }
            if let Some(control) = &detail.staged_compose
                && context.grants.contains("workflow.compose")
                && mutations.contains("workflow.compose")
                && action_form(
                    &mut html,
                    context,
                    &format!("{}/compose", location(item.kind, &item.id)),
                    control.revision,
                    "Queue a research job using this staged search as its source.",
                    "Start research from this evidence",
                    ActionFields::Compose(control),
                )
                .is_err()
            {
                return problem(503, "Workflow access temporarily unavailable");
            }
            evidence(&mut html, detail.evidence);
            if let Some(inbox) = detail.saved_inbox {
                html.push_str("<section aria-labelledby=\"workspace-inbox\"><h3 id=\"workspace-inbox\">Workspace event inbox</h3>");
                if inbox.events.is_empty() {
                    html.push_str("<p>No retained events on this page.</p>");
                } else {
                    html.push_str("<ol>");
                    for event in &inbox.events {
                        html.push_str("<li>");
                        render_json(&mut html, event, 1_024);
                        html.push_str("</li>");
                    }
                    html.push_str("</ol>");
                }
                if let (Some(control), Some(cursor)) =
                    (&detail.saved_control, &inbox.acknowledgement)
                    && context.grants.contains("workflow.saved.ack")
                    && mutations.contains("workflow.saved.ack")
                    && action_form(
                        &mut html,
                        context,
                        &format!("{}/ack", location(item.kind, &item.id)),
                        control.revision,
                        "Advance your workspace inbox through the last displayed event.",
                        "Acknowledge displayed events",
                        ActionFields::Inbox(cursor),
                    )
                    .is_err()
                {
                    return problem(503, "Workflow access temporarily unavailable");
                }
                if let Some(cursor) = inbox.next_cursor {
                    let query = url::form_urlencoded::Serializer::new(String::new())
                        .append_pair("event_cursor", &cursor)
                        .finish();
                    let _ = write!(
                        html,
                        "<p><a href=\"{}?{}\">Next event page</a></p>",
                        location(item.kind, &item.id),
                        escape(&query)
                    );
                }
                html.push_str("</section>");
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
