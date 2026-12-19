//! Browser recovery and bounded denial receipts using real TLS and private Valkey.
use super::{
    FIRST, Fixture, OBJECT_DENIAL_BOUND, definition, events, form_controls, form_fields, index,
};
use ssx_domain::TenantId;
use ssx_infra::valkey::{browser_identity::BrowserStore, keys, research::ResearchStore};
use ssx_json::{Value, json};
use std::{
    process::Stdio,
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader},
    process::Command,
    time::timeout,
};

const EXPIRE_SESSION: &str = "W10_CONTROL expire-active-session";

async fn expire_session(fixture: &Fixture) {
    let sessions = fixture.session_records();
    assert_eq!(sessions.len(), 1);
    let (key, raw) = &sessions[0];
    let mut record: Value = ssx_json::from_str(raw).unwrap();
    let now = BrowserStore::new(Arc::new(fixture.valkey.store()))
        .now()
        .await
        .unwrap();
    assert_eq!(record["active_tenant"].as_str(), Some("a"));
    assert!(record["idle_expires_ms"].as_u64().unwrap() > now);
    record["idle_expires_ms"] = json!(now - 1);
    // Keep the live key and its TTL so real authentication reads logical expiry.
    redis::cmd("SET")
        .arg(key)
        .arg(ssx_json::to_vec(&record).unwrap())
        .arg("KEEPTTL")
        .query::<()>(&mut fixture.valkey.connection())
        .unwrap();
    assert_eq!(fixture.session_records().len(), 1);
}

#[tokio::test]
#[ignore = "run the explicit W10 gate with real browser recovery and private Valkey"]
async fn w10_browser_recovery_and_stale_form() {
    let playwright = std::env::var("SLOPSEARX_W10_PLAYWRIGHT_MODULE").unwrap();
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/w10-browser.mjs");
    for width in [320, 1280] {
        let fixture = Fixture::with_saved(true, true).await;
        let mut phase = "launch";
        let recovery = timeout(Duration::from_secs(90), async {
            let mut child = Command::new("node")
                .arg(&script)
                .arg(&fixture.portal.url)
                .arg(&fixture.idp.issuer)
                .arg(&playwright)
                .arg("recovery")
                .arg(width.to_string())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let mut controls = child.stdin.take().unwrap();
            let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();
            phase = "expiry-request";
            assert!(
                stdout.next_line().await.unwrap().as_deref() == Some(EXPIRE_SESSION),
                "browser must open its form before the fixture expires the session at {width} CSS px",
            );
            phase = "fixture-expiry";
            let before = definition(&fixture).await;
            assert_eq!(before.revision, 2);
            assert!(before.paused);
            assert_eq!(events(&fixture), 1);
            expire_session(&fixture).await;
            controls.write_all(b"expired\n").await.unwrap();
            drop(controls);
            phase = "browser-receipt";
            let line =
                stdout.next_line().await.unwrap().unwrap_or_else(|| {
                    panic!("missing browser recovery receipt for {width} CSS px")
                });
            let receipt: Value =
                ssx_json::from_str(line.strip_prefix("W10_RECOVERY ").unwrap()).unwrap();
            assert_eq!(receipt["viewport"]["width"].as_u64(), Some(width));
            assert_eq!(receipt["browser_keyboard_submission"], true);
            assert_eq!(receipt["duplicate"], 303);
            assert_eq!(receipt["forbidden"], 403);
            assert_eq!(receipt["expired"], 303);
            assert_eq!(receipt["logout"], 303);
            phase = "child-exit-and-stdout";
            let (status, extra_output) = tokio::try_join!(child.wait(), stdout.next_line()).unwrap();
            assert!(
                status.success() && extra_output.is_none(),
                "browser must exit successfully with no extra stdout at {width} CSS px",
            );
            phase = "retained-state";
            assert_eq!(fixture.idp.token_calls.load(Ordering::SeqCst), 3);
            let after = definition(&fixture).await;
            assert_eq!(after.revision, before.revision);
            assert_eq!(after.paused, before.paused);
            assert_eq!(events(&fixture), 1);
            println!("W10_RECOVERY_RECEIPT {receipt}");
        })
        .await;
        assert!(
            recovery.is_ok(),
            "bounded browser recovery journey exceeded 90 seconds at {width} CSS px during {phase}",
        );
    }
}

async fn negotiated_get(fixture: &Fixture, path: &str, accept: &str) -> reqwest::Response {
    fixture
        .client
        .get(format!("{}{path}", fixture.portal.url))
        .header("accept", accept)
        .send()
        .await
        .unwrap()
}

async fn assert_problem(response: reqwest::Response, status: u16, title: &str) {
    assert_eq!(response.status(), status);
    assert!(!response.headers().contains_key("location"));
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert_eq!(response.headers()["content-type"], "application/json");
    if status == 401 {
        assert_eq!(
            response.headers()["www-authenticate"],
            "Session realm=\"SlopSearX workflows\"",
        );
    }
    let body: serde_json::Value = response.json().await.unwrap();
    assert_eq!(
        body,
        serde_json::json!({"type":"about:blank","title":title,"status":status})
    );
}

#[tokio::test]
#[ignore = "run the explicit W10 gate with loopback TLS denial and timing receipts"]
async fn w10_machine_session_and_object_denial_matrix() {
    let fixture = Fixture::with_saved(true, true).await;
    index::seed(&fixture).await;
    let backend = Arc::new(fixture.valkey.store());
    let a = TenantId::new("a").unwrap();
    let b = TenantId::new("b").unwrap();
    let now = BrowserStore::new(backend.clone()).now().await.unwrap() as f64 / 1000.0;
    let foreign = index::job(&b, "foreign-research", "Other workspace research", now);
    assert!(
        ResearchStore::new(backend, b)
            .create(&foreign)
            .await
            .unwrap()
            .1
    );
    redis::cmd("SETEX")
        .arg(keys::research("job", &a, "malformed-retained").unwrap())
        .arg(120)
        .arg("{")
        .query::<()>(&mut fixture.valkey.connection())
        .unwrap();

    assert_problem(
        negotiated_get(&fixture, "/workflows", "application/json").await,
        401,
        "Authentication required",
    )
    .await;
    assert_eq!(fixture.login().await.status(), 303);
    assert_problem(
        negotiated_get(&fixture, "/workflows", "application/json").await,
        409,
        "Workspace selection required",
    )
    .await;
    index::choose(&fixture, "a").await;
    let html = fixture.get("/workflows").await.text().await.unwrap();
    let links = index::links(&html, "a[href^='/workflows?cursor=']");
    let [cursor] = links.as_slice() else {
        panic!("expected one signed workspace continuation")
    };

    let classes = [
        ("unknown", "unknown-research"),
        ("foreign", "foreign-research"),
        ("expired", "expired"),
        ("current-policy-denied", "disabled-engine"),
        ("credential-unavailable", "missing-credential"),
        ("malformed-retained-record", "malformed-retained"),
    ];
    let mut samples = Vec::new();
    for accept in ["text/html", "application/json"] {
        let mut reference = None;
        for rotation in 0..3 {
            for (class, id) in classes.iter().cycle().skip(rotation).take(classes.len()) {
                let path = format!("/workflows/research/{id}");
                let began = Instant::now();
                let (status, content_type, bytes) = timeout(OBJECT_DENIAL_BOUND, async {
                    let response = negotiated_get(&fixture, &path, accept).await;
                    assert_eq!(response.headers()["cache-control"], "no-store");
                    assert!(!response.headers().contains_key("location"));
                    let status = response.status().as_u16();
                    let content_type = response.headers()["content-type"].clone();
                    (status, content_type, response.bytes().await.unwrap())
                })
                .await
                .expect("shared object denial fixture bound");
                let elapsed = began.elapsed();
                assert!(elapsed < OBJECT_DENIAL_BOUND);
                assert_eq!(status, 404);
                if accept == "application/json" {
                    assert_eq!(content_type, "application/json");
                    let value: Value = ssx_json::from_slice(&bytes).unwrap();
                    assert_eq!(
                        value,
                        json!({"type":"about:blank","title":"Not found or unavailable","status":404})
                    );
                } else {
                    assert_eq!(content_type, "text/html; charset=utf-8");
                }
                let current = (status, content_type, bytes);
                assert_eq!(reference.get_or_insert(current.clone()), &current);
                samples.push(json!({"class":class,"accept":accept,"round":rotation + 1,"elapsed_us":elapsed.as_micros() as u64}));
            }
        }
    }

    index::choose(&fixture, "b").await;
    for path in [cursor.as_str(), FIRST] {
        assert_problem(
            negotiated_get(&fixture, path, "application/json").await,
            404,
            "Not found or unavailable",
        )
        .await;
    }
    index::choose(&fixture, "a").await;
    let body = fixture.get(FIRST).await.text().await.unwrap();
    let fields = form_controls(&body);
    assert_eq!(fields.len(), 3);
    expire_session(&fixture).await;
    let response = fixture
        .client
        .post(format!("{}{FIRST}/pause", fixture.portal.url))
        .header("origin", &fixture.portal.url)
        .header("accept", "application/json")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(
            url::form_urlencoded::Serializer::new(String::new())
                .extend_pairs(form_fields(&fields))
                .finish(),
        )
        .send()
        .await
        .unwrap();
    assert_problem(response, 401, "Authentication required").await;
    let html = fixture
        .post(
            "/workflows/research/shared-tie/cancel",
            &form_fields(&fields),
            &fixture.portal.url,
        )
        .await;
    assert_eq!(html.status(), 303);
    assert_eq!(
        html.headers()["location"],
        "/auth/login?return_to=%2Fworkflows&recover=1"
    );
    assert_eq!(definition(&fixture).await.revision, 1);
    assert_eq!(events(&fixture), 0);
    println!(
        "W10_DENIAL_RECEIPT {}",
        json!({
            "fixture_bound_ms": OBJECT_DENIAL_BOUND.as_millis() as u64,
            "identical_per_accept": true,
            "machine_recovery": {"unauthenticated":401,"workspace_required":409,"after_switch":404,"expired_form":401},
            "expired_html_redirect": 303,
        "samples": samples,
        })
    );
}
