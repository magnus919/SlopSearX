//! T04 private real-Valkey qualification; no live providers or shared state.
use ssx_domain::oauth::*;
use ssx_infra::valkey::{
    Failure, Valkey,
    oauth::{LegacyOAuthKind, LegacyOAuthValueStatus, OAuthStore},
};
use std::{
    fs,
    io::{BufRead, BufReader, Read as _, Write},
    net::{TcpListener, TcpStream},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
struct Server {
    child: Child,
    dir: PathBuf,
    url: String,
}
impl Server {
    fn start() -> Self {
        let mut bytes = [0; 16];
        fs::File::open("/dev/urandom")
            .unwrap()
            .read_exact(&mut bytes)
            .unwrap();
        bytes[6] = (bytes[6] & 15) | 64;
        bytes[8] = (bytes[8] & 63) | 128;
        let id: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let dir = std::env::temp_dir().join(format!("ssx-t04-{id}"));
        fs::create_dir(&dir).unwrap();
        let url = format!("unix://{}", dir.join("s.sock").display());
        let mut s = Self {
            child: Self::spawn(&dir),
            dir,
            url,
        };
        s.wait_ready();
        s
    }
    fn spawn(dir: &std::path::Path) -> Child {
        Command::new(
            std::env::var("SLOPSEARX_TEST_VALKEY_SERVER")
                .unwrap_or_else(|_| "valkey-server".into()),
        )
        .args([
            "--port",
            "0",
            "--bind",
            "127.0.0.1",
            "--save",
            "",
            "--appendonly",
            "no",
            "--daemonize",
            "no",
            "--unixsocketperm",
            "700",
            "--dir",
        ])
        .arg(dir)
        .arg("--unixsocket")
        .arg(dir.join("s.sock"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("disposable valkey-server required")
    }
    fn wait_ready(&mut self) {
        let until = Instant::now() + Duration::from_secs(4);
        loop {
            assert!(
                self.child.try_wait().unwrap().is_none(),
                "Valkey startup failed"
            );
            if redis::Client::open(self.url.as_str())
                .unwrap()
                .get_connection()
                .is_ok()
            {
                break;
            }
            assert!(Instant::now() < until, "Valkey startup deadline");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    fn connection(&self) -> redis::Connection {
        redis::Client::open(self.url.as_str())
            .unwrap()
            .get_connection()
            .unwrap()
    }
    fn store(&self) -> Valkey {
        Valkey::new(&self.url, Duration::from_millis(300)).unwrap()
    }
    fn stop(&mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }
    fn restart(&mut self) {
        self.child = Self::spawn(&self.dir);
        self.wait_ready();
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn client(id: &str) -> ClientRegistration {
    ClientRegistration{client_id:id.into(),metadata:serde_json::json!({"redirect_uris":["http://localhost/cb"],"token_endpoint_auth_method":"none","grant_types":["authorization_code","refresh_token"],"response_types":["code"]}).as_object().unwrap().clone(),client_secret:Some(Secret::new("client-secret-fixture".into()).unwrap())}
}

fn grant() -> CodeGrant {
    CodeGrant {
        client_id: "c".into(),
        scopes: vec!["read".into(), "write".into()],
        code_challenge: "pkce-challenge".into(),
        redirect_uri: "http://localhost/cb".into(),
        redirect_uri_provided_explicitly: true,
        resource: Some("https://example.com/mcp".into()),
        subject: Some("operator".into()),
    }
}
fn oauth(s: &Server, t: OAuthTtls) -> OAuthStore {
    OAuthStore::new(Arc::new(s.store()), "test-authority", t).unwrap()
}
async fn pair(s: &OAuthStore) -> TokenPair {
    let code = s.create_code(grant()).await.unwrap();
    s.redeem_code(&code.code, &code.grant).await.unwrap()
}
fn key(kind: &str, token: &Secret) -> String {
    format!(
        "mcp:oauth:v1:{{{}}}:{kind}:{}",
        fingerprint(b"test-authority"),
        token.fingerprint()
    )
}
fn get(s: &Server, key: &str) -> String {
    redis::cmd("GET")
        .arg(key)
        .query(&mut s.connection())
        .unwrap()
}
fn sha256(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
fn set(s: &Server, key: &str, value: &str) {
    redis::cmd("SET")
        .arg(key)
        .arg(value)
        .query::<()>(&mut s.connection())
        .unwrap();
}

fn read_resp_command(reader: &mut BufReader<TcpStream>) -> std::io::Result<Vec<Vec<u8>>> {
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        return Ok(Vec::new());
    }
    let count = line
        .strip_prefix('*')
        .and_then(|value| value.trim_end().parse::<usize>().ok())
        .ok_or_else(|| std::io::Error::other("invalid RESP array"))?;
    let mut args = Vec::with_capacity(count);
    for _ in 0..count {
        line.clear();
        reader.read_line(&mut line)?;
        let size = line
            .strip_prefix('$')
            .and_then(|value| value.trim_end().parse::<usize>().ok())
            .ok_or_else(|| std::io::Error::other("invalid RESP bulk length"))?;
        let mut bytes = vec![0; size + 2];
        reader.read_exact(&mut bytes)?;
        args.push(bytes[..size].to_vec());
    }
    Ok(args)
}

fn write_bulk(output: &mut impl Write, bytes: &[u8]) -> std::io::Result<()> {
    write!(output, "${}\r\n", bytes.len())?;
    output.write_all(bytes)?;
    output.write_all(b"\r\n")
}

fn scan_mock(keys: Vec<String>) -> (String, Arc<AtomicUsize>, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let scan_count = Arc::new(AtomicUsize::new(0));
    let thread_count = Arc::clone(&scan_count);
    let worker = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut reader = BufReader::new(stream);
        loop {
            let args = match read_resp_command(&mut reader) {
                Ok(args) if !args.is_empty() => args,
                _ => break,
            };
            let command = String::from_utf8_lossy(&args[0]).to_ascii_uppercase();
            let output = reader.get_mut();
            match command.as_str() {
                "CLIENT" => output.write_all(b"+OK\r\n").unwrap(),
                "PING" => output.write_all(b"+PONG\r\n").unwrap(),
                "SCAN" => {
                    let cursor = String::from_utf8_lossy(&args[1]);
                    thread_count.fetch_add(1, Ordering::SeqCst);
                    if cursor == "0" {
                        write!(output, "*2\r\n$2\r\n41\r\n*{}\r\n", keys.len()).unwrap();
                        for key in &keys {
                            write_bulk(output, key.as_bytes()).unwrap();
                        }
                    } else {
                        output.write_all(b"*2\r\n$1\r\n0\r\n*0\r\n").unwrap();
                    }
                }
                "TIME" => output
                    .write_all(b"*2\r\n$4\r\n1000\r\n$1\r\n0\r\n")
                    .unwrap(),
                "PTTL" => output.write_all(b":-1\r\n").unwrap(),
                "TYPE" => output.write_all(b"+string\r\n").unwrap(),
                "GETRANGE" => {
                    let key = String::from_utf8_lossy(&args[1]);
                    let id = key.rsplit(':').next().unwrap_or_default();
                    write_bulk(output, format!(r#"{{"code":"{id}"}}"#).as_bytes()).unwrap();
                }
                other => panic!("unexpected private RESP command: {other}"),
            }
            output.flush().unwrap();
        }
    });
    (format!("redis://{address}/0"), scan_count, worker)
}

async fn legacy_rows(
    store: &OAuthStore,
    kind: LegacyOAuthKind,
) -> Vec<ssx_infra::valkey::oauth::LegacyOAuthCensusRecord> {
    let mut continuation = store.legacy_census_continuation(kind);
    let mut records = Vec::new();
    for _ in 0..4096 {
        let page = store.legacy_census_page(&mut continuation).await.unwrap();
        assert_eq!(page.kind, kind);
        assert!(page.records.len() <= 128);
        assert_eq!(page.consistency, "sequential_read_only_not_transactional");
        records.extend(page.records);
        if !page.has_more {
            return records;
        }
    }
    panic!("legacy OAuth census exceeded the test page bound");
}

#[tokio::test]
async fn legacy_oauth_census_is_bounded_redacted_and_read_only() {
    let server = Server::start();
    let store = oauth(&server, OAuthTtls::default());
    let client_id = "private-client-identifier";
    let code = "private-authorization-code";
    let access = "private-access-token";
    let refresh = "private-refresh-token";
    let client_key = format!("mcp:oauth:client:{client_id}");
    let code_key = format!("mcp:oauth:code:{code}");
    let access_key = format!("mcp:oauth:access:{access}");
    let refresh_key = format!("mcp:oauth:refresh:{refresh}");
    let source: serde_json::Value =
        serde_json::from_str(include_str!("../../xtask/fixtures/t04/source.json")).unwrap();
    let client_source = source["clients"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["input"]["client_id"] == "complete")
        .unwrap();
    let mut client_payload = client_source["expected"].clone();
    client_payload["client_id"] = client_id.into();
    client_payload["client_secret"] = "private-client-secret".into();
    let client_value = client_payload.to_string();
    let now_seconds = server.store().quota_time().await.unwrap().milliseconds() / 1000;
    let mut code_payload = source["flow"]["code"].clone();
    code_payload["code"] = code.into();
    code_payload["client_id"] = client_id.into();
    code_payload["expires_at"] = ((now_seconds + 600) as f64).into();
    let code_value = code_payload.to_string();
    let mut access_payload = source["flow"]["access"].clone();
    access_payload["token"] = access.into();
    access_payload["client_id"] = client_id.into();
    access_payload["expires_at"] = (now_seconds + 3600).into();
    access_payload["refresh_token"] = refresh.into();
    let access_value = access_payload.to_string();
    let mut refresh_payload = source["flow"]["refresh"].clone();
    refresh_payload["token"] = refresh.into();
    refresh_payload["client_id"] = client_id.into();
    refresh_payload["expires_at"] = (now_seconds + 2_592_000).into();
    refresh_payload["access_token"] = access.into();
    let refresh_value = refresh_payload.to_string();
    for (key, value, ttl) in [
        (&client_key, &client_value, 2_592_000),
        (&code_key, &code_value, 600),
        (&access_key, &access_value, 3600),
        (&refresh_key, &refresh_value, 2_592_000),
    ] {
        redis::cmd("SETEX")
            .arg(key)
            .arg(ttl)
            .arg(value)
            .query::<()>(&mut server.connection())
            .unwrap();
    }
    let expired_code = serde_json::json!({
        "code": "expired-private-code",
        "client_id": client_id,
        "scopes": [],
        "expires_at": now_seconds.saturating_sub(10),
        "code_challenge": "synthetic-expired-challenge",
        "redirect_uri": "http://localhost/callback",
        "redirect_uri_provided_explicitly": true,
        "resource": null,
        "subject": null
    })
    .to_string();
    set(
        &server,
        "mcp:oauth:code:expired-private-code",
        &expired_code,
    );
    let mismatched_client = serde_json::json!({
        "client_id": "different-private-client",
        "client_secret": "private-mismatch-secret",
        "redirect_uris": ["http://localhost/callback"]
    })
    .to_string();
    set(
        &server,
        "mcp:oauth:client:wrong-binding-client",
        &mismatched_client,
    );
    set(&server, "mcp:oauth:client:", r#"{"client_id":""}"#);
    set(&server, "mcp:oauth:client:empty-value", "");
    set(&server, "mcp:oauth:code:malformed", "not-json");
    let oversized_value = format!(
        r#"{{"code":"oversized","padding":"{}"}}"#,
        "x".repeat(65_537)
    );
    set(&server, "mcp:oauth:code:oversized", &oversized_value);
    set(
        &server,
        "mcp:oauth:code:missing-expiry",
        r#"{"code":"missing-expiry"}"#,
    );
    for index in 0..129 {
        let page_code = format!("synthetic-page-code-{index:03}");
        let page_value = serde_json::json!({"code": page_code}).to_string();
        set(&server, &format!("mcp:oauth:code:{page_code}"), &page_value);
    }
    redis::cmd("SADD")
        .arg("mcp:oauth:refresh:wrong-type")
        .arg("fixture")
        .query::<()>(&mut server.connection())
        .unwrap();

    let clients = legacy_rows(&store, LegacyOAuthKind::Client).await;
    let codes = legacy_rows(&store, LegacyOAuthKind::Code).await;
    let accesses = legacy_rows(&store, LegacyOAuthKind::Access).await;
    let refreshes = legacy_rows(&store, LegacyOAuthKind::Refresh).await;
    assert_eq!(codes.len(), 134);
    let client_row = clients
        .iter()
        .find(|v| v.identity_matches_key == Some(true))
        .unwrap();
    let code_row = codes
        .iter()
        .find(|v| {
            v.identity_matches_key == Some(true)
                && v.client_id_sha256 == client_row.identity_id_sha256
                && v.logically_expired == Some(false)
        })
        .unwrap();
    let access_row = accesses
        .iter()
        .find(|v| v.identity_matches_key == Some(true))
        .unwrap();
    let refresh_row = refreshes
        .iter()
        .find(|v| v.identity_matches_key == Some(true))
        .unwrap();
    assert_eq!(
        client_row.value_status,
        LegacyOAuthValueStatus::IdentityMatchesKey
    );
    assert_eq!(
        code_row.value_status,
        LegacyOAuthValueStatus::IdentityMatchesKey
    );
    assert_eq!(
        access_row.value_status,
        LegacyOAuthValueStatus::IdentityMatchesKey
    );
    assert_eq!(
        refresh_row.value_status,
        LegacyOAuthValueStatus::IdentityMatchesKey
    );
    assert_eq!(
        access_row.counterpart_id_sha256,
        refresh_row.identity_id_sha256
    );
    assert_eq!(
        refresh_row.counterpart_id_sha256,
        access_row.identity_id_sha256
    );
    assert_eq!(access_row.client_id_sha256, client_row.identity_id_sha256);
    assert_eq!(code_row.client_id_sha256, client_row.identity_id_sha256);
    let client_digest = sha256(client_value.as_bytes());
    assert_eq!(
        client_row.content_sha256.as_deref(),
        Some(client_digest.as_str())
    );
    assert_eq!(client_row.record_id, sha256(client_key.as_bytes()));
    assert!(code_row.logical_expiry_seconds.is_some());
    assert_eq!(code_row.logically_expired, Some(false));
    assert!(matches!(
        code_row.record_ttl,
        ssx_infra::valkey::oauth::TtlObservation::ExpiresInMs(_)
    ));
    let expired = codes
        .iter()
        .find(|v| v.logically_expired == Some(true))
        .unwrap();
    assert_eq!(
        expired.record_ttl,
        ssx_infra::valkey::oauth::TtlObservation::Persistent
    );
    let missing_expiry = codes
        .iter()
        .find(|v| v.identity_matches_key == Some(true) && v.logical_expiry_seconds.is_none())
        .unwrap();
    assert_eq!(missing_expiry.logically_expired, None);
    assert!(clients.iter().any(|v| {
        v.value_status == LegacyOAuthValueStatus::MalformedRecord
            && v.identity_id_sha256.is_none()
            && v.identity_matches_key.is_none()
    }));
    let empty_value = clients
        .iter()
        .find(|v| v.value_status == LegacyOAuthValueStatus::MalformedJson)
        .unwrap();
    assert_eq!(
        empty_value.content_sha256.as_deref(),
        Some(sha256(b"").as_str())
    );
    assert!(
        clients
            .iter()
            .any(|v| v.value_status == LegacyOAuthValueStatus::IdentityMismatch)
    );
    assert!(
        codes
            .iter()
            .any(|v| v.value_status == LegacyOAuthValueStatus::MalformedJson)
    );
    let oversized = codes
        .iter()
        .find(|v| v.value_status == LegacyOAuthValueStatus::Oversized)
        .unwrap();
    assert!(oversized.content_sha256.is_none());
    assert!(
        refreshes
            .iter()
            .any(|v| v.value_status == LegacyOAuthValueStatus::WrongType)
    );
    let output = serde_json::to_string(&(&clients, &codes, &accesses, &refreshes)).unwrap();
    for secret in [
        client_id,
        code,
        access,
        refresh,
        "private-client-secret",
        "operator",
        "expired-private-code",
        "different-private-client",
        "wrong-binding-client",
        "private-mismatch-secret",
    ] {
        assert!(
            !output.contains(secret),
            "census exposed a private fixture value"
        );
    }
    for index in 0..129 {
        assert!(!output.contains(&format!("synthetic-page-code-{index:03}")));
    }
    assert_eq!(get(&server, &client_key), client_value);
    assert_eq!(get(&server, &code_key), code_value);
    assert_eq!(get(&server, &access_key), access_value);
    assert_eq!(get(&server, &refresh_key), refresh_value);
    let wrong_type: String = redis::cmd("TYPE")
        .arg("mcp:oauth:refresh:wrong-type")
        .query(&mut server.connection())
        .unwrap();
    assert_eq!(wrong_type, "set");
    assert_eq!(
        store.get_client(client_id).await,
        Err(OAuthError::Denied(Denial::Missing))
    );
    assert_eq!(
        store
            .load_code(&Secret::new(code.to_owned()).unwrap())
            .await,
        Err(OAuthError::Denied(Denial::Missing))
    );
    assert_eq!(
        store
            .load_token(TokenKind::Access, &Secret::new(access.to_owned()).unwrap())
            .await,
        Err(OAuthError::Denied(Denial::Missing))
    );
    assert_eq!(
        store
            .load_token(
                TokenKind::Refresh,
                &Secret::new(refresh.to_owned()).unwrap()
            )
            .await,
        Err(OAuthError::Denied(Denial::Missing))
    );

    let key_server = Server::start();
    set(
        &key_server,
        &format!("mcp:oauth:code:{}", "k".repeat(8_193)),
        r#"{"code":"oversized-key"}"#,
    );
    let key_store = oauth(&key_server, OAuthTtls::default());
    let mut continuation = key_store.legacy_census_continuation(LegacyOAuthKind::Code);
    let mut rejected_oversized_key = false;
    for _ in 0..4096 {
        match key_store.legacy_census_page(&mut continuation).await {
            Err(_) => {
                rejected_oversized_key = true;
                break;
            }
            Ok(page) if !page.has_more => break,
            Ok(_) => {}
        }
    }
    assert!(rejected_oversized_key);
}

#[tokio::test]
async fn legacy_oauth_census_public_api_drains_and_rejects_scan_replies() {
    let prefix = "mcp:oauth:code:";
    let keys = (0..129)
        .map(|index| format!("{prefix}synthetic-spill-{index:03}"))
        .collect::<Vec<_>>();
    let expected_ids = keys
        .iter()
        .map(|key| sha256(key.as_bytes()))
        .collect::<Vec<_>>();
    let (url, scan_count, worker) = scan_mock(keys);
    let shared = Arc::new(Valkey::new(&url, Duration::from_millis(500)).unwrap());
    let store = OAuthStore::new(
        Arc::clone(&shared),
        "synthetic-spill-authority",
        OAuthTtls::default(),
    )
    .unwrap();
    let different_authority = OAuthStore::new(
        Arc::clone(&shared),
        "other-synthetic-authority",
        OAuthTtls::default(),
    )
    .unwrap();
    let different_store = OAuthStore::new(
        Arc::new(Valkey::new(&url, Duration::from_millis(500)).unwrap()),
        "synthetic-spill-authority",
        OAuthTtls::default(),
    )
    .unwrap();
    let mut continuation = store.legacy_census_continuation(LegacyOAuthKind::Code);
    assert_eq!(
        different_authority
            .legacy_census_page(&mut continuation)
            .await,
        Err(Failure::InvalidInput)
    );
    assert_eq!(
        different_store.legacy_census_page(&mut continuation).await,
        Err(Failure::InvalidInput)
    );

    let first = store.legacy_census_page(&mut continuation).await.unwrap();
    assert_eq!(first.records.len(), 128);
    assert!(first.has_more);
    assert_eq!(scan_count.load(Ordering::SeqCst), 1);
    let second = store.legacy_census_page(&mut continuation).await.unwrap();
    assert_eq!(second.records.len(), 1);
    assert!(second.has_more);
    assert_eq!(scan_count.load(Ordering::SeqCst), 1);
    let terminal = store.legacy_census_page(&mut continuation).await.unwrap();
    assert!(terminal.records.is_empty());
    assert!(!terminal.has_more);
    assert_eq!(scan_count.load(Ordering::SeqCst), 2);
    let returned_ids = first
        .records
        .iter()
        .chain(&second.records)
        .map(|record| record.record_id.clone())
        .collect::<Vec<_>>();
    assert_eq!(returned_ids, expected_ids);
    assert!(
        first
            .records
            .iter()
            .chain(&second.records)
            .all(|record| record.value_status == LegacyOAuthValueStatus::IdentityMatchesKey)
    );
    shared.close().await;
    worker.join().unwrap();

    let too_many = (0..4097)
        .map(|index| format!("{prefix}overflow-{index:04}"))
        .collect::<Vec<_>>();
    let too_many_bytes = (0..129)
        .map(|_| format!("{prefix}{}", "x".repeat(8192 - prefix.len())))
        .collect::<Vec<_>>();
    let malformed_cases = [
        too_many,
        too_many_bytes,
        vec!["mcp:oauth:refresh:wrong-family".to_owned()],
    ];
    for keys in malformed_cases {
        let (url, _, worker) = scan_mock(keys);
        let valkey = Arc::new(Valkey::new(&url, Duration::from_millis(500)).unwrap());
        let malformed_store = OAuthStore::new(
            Arc::clone(&valkey),
            "synthetic-malformed-authority",
            OAuthTtls::default(),
        )
        .unwrap();
        let mut continuation = malformed_store.legacy_census_continuation(LegacyOAuthKind::Code);
        assert_eq!(
            malformed_store.legacy_census_page(&mut continuation).await,
            Err(Failure::Malformed)
        );
        assert_eq!(
            malformed_store.legacy_census_page(&mut continuation).await,
            Err(Failure::InvalidInput)
        );
        valkey.close().await;
        worker.join().unwrap();
    }
}

#[test]
fn oauth_census_command_is_explicit_redacted_and_read_only() {
    let secret = "do-not-print-this-credential";
    let run = |args: &[&str], url: &str| {
        Command::new(env!("CARGO_BIN_EXE_ssx-oauth-census"))
            .args(args)
            .env_clear()
            .env("VALKEY_URL", url)
            .output()
            .unwrap()
    };
    for args in [&[][..], &["--help"][..], &["inspect", "--help"][..]] {
        let output = run(args, &format!("invalid://{secret}"));
        assert!(output.status.success());
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(text.contains("Usage: ssx-oauth-census inspect"));
        assert!(!text.contains(secret));
    }
    let invalid = run(&["inspect", "--unknown"], &format!("invalid://{secret}"));
    assert_eq!(invalid.status.code(), Some(2));
    assert!(!String::from_utf8(invalid.stderr).unwrap().contains(secret));
    let unavailable = run(&["inspect"], &format!("invalid://{secret}"));
    assert_eq!(unavailable.status.code(), Some(1));
    let unavailable_text = String::from_utf8(unavailable.stdout).unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&unavailable_text).unwrap(),
        serde_json::json!({"status":"inconclusive","reason":"store_unavailable"})
    );
    assert!(!unavailable_text.contains(secret));

    let server = Server::start();
    let fixtures = [
        (
            "mcp:oauth:client:synthetic-client-secret",
            "{malformed-client",
        ),
        ("mcp:oauth:code:synthetic-code-secret", "{malformed-code"),
        (
            "mcp:oauth:access:synthetic-access-secret",
            "{malformed-access",
        ),
        (
            "mcp:oauth:refresh:synthetic-refresh-secret",
            "{malformed-refresh",
        ),
    ];
    for (key, value) in fixtures {
        set(&server, key, value);
    }
    let before = fixtures.map(|(key, _)| get(&server, key));
    let output = run(&["inspect"], &server.url);
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    let summary: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(summary["status"], "observations_returned");
    assert_eq!(summary["point_in_time_complete"], false);
    assert_eq!(summary["authority_attribution"], "none");
    assert_eq!(summary["compatibility_evaluated"], false);
    assert_eq!(summary["unique_rows"], 4);
    assert_eq!(summary["row_observations"], 4);
    for (index, family) in ["client", "code", "access", "refresh"].iter().enumerate() {
        assert_eq!(summary["families"][family]["malformed_json"], 1);
        assert_eq!(get(&server, fixtures[index].0), before[index]);
        assert!(!text.contains(fixtures[index].0));
        assert!(!text.contains(fixtures[index].1));
    }
    assert!(!text.contains(&server.url));
}

#[tokio::test]
async fn empty_existing_records_are_collisions_and_preflight_is_nonmutating() {
    let server = Server::start();
    let a = oauth(&server, OAuthTtls::default());
    let client_key = format!(
        "mcp:oauth:v1:{{{}}}:client:{}",
        fingerprint(b"test-authority"),
        fingerprint(b"c")
    );
    set(&server, &client_key, "");
    assert_eq!(
        a.register_client(client("c")).await,
        Err(OAuthError::Denied(Denial::Conflict))
    );
    assert_eq!(get(&server, &client_key), "");
    assert_eq!(a.get_client("c").await, Err(OAuthError::Malformed));

    // A collision on a later key must prevent every write in the transition.
    let new_key = "t04-empty-collision:new";
    let result: i64 = redis::cmd("EVAL")
        .arg(include_str!("../src/valkey/oauth/transition.lua"))
        .arg(2)
        .arg(new_key)
        .arg(&client_key)
        .arg(r#"["", ""]"#)
        .arg(r#"["new-record", "replacement"]"#)
        .arg("[4102444800000,4102444800000]")
        .arg("[0,0]")
        .query(&mut server.connection())
        .unwrap();
    assert_eq!(result, -1);
    let absent: Option<String> = redis::cmd("GET")
        .arg(new_key)
        .query(&mut server.connection())
        .unwrap();
    assert_eq!(absent, None);
    assert_eq!(get(&server, &client_key), "");

    redis::cmd("DEL")
        .arg(&client_key)
        .query::<()>(&mut server.connection())
        .unwrap();
    a.register_client(client("c")).await.unwrap();
    let original = get(&server, &client_key);
    assert_eq!(
        a.register_client(client("c")).await,
        Err(OAuthError::Denied(Denial::Conflict))
    );
    assert_eq!(get(&server, &client_key), original);
}
#[tokio::test]
async fn independent_instances_single_use_and_exact_binding() {
    let server = Server::start();
    let a = oauth(&server, OAuthTtls::default());
    let b = oauth(&server, OAuthTtls::default());
    a.register_client(client("c")).await.unwrap();
    assert_eq!(
        a.register_client(client("c")).await,
        Err(OAuthError::Denied(Denial::Conflict))
    );
    let code = a.create_code(grant()).await.unwrap();
    let mut bad = code.grant.clone();
    bad.resource = None;
    assert_eq!(
        b.redeem_code(&code.code, &bad).await,
        Err(OAuthError::Denied(Denial::Binding))
    );
    let (x, y) = tokio::join!(
        a.redeem_code(&code.code, &code.grant),
        b.redeem_code(&code.code, &code.grant)
    );
    assert_eq!(usize::from(x.is_ok()) + usize::from(y.is_ok()), 1);
    let tokens = x.or(y).unwrap();
    assert_eq!(
        a.load_token(TokenKind::Access, &tokens.access_token)
            .await
            .unwrap()
            .grant,
        TokenGrant::from(&code.grant)
    );
    assert!(a.redeem_code(&code.code, &code.grant).await.is_err());
    let before = get(&server, &key("refresh", &tokens.refresh_token));
    let too_wide = vec!["admin".into()];
    assert_eq!(
        a.rotate_refresh(&tokens.refresh_token, &tokens.grant, &too_wide)
            .await,
        Err(OAuthError::Denied(Denial::Scope))
    );
    assert_eq!(get(&server, &key("refresh", &tokens.refresh_token)), before);
    let (x, y) = tokio::join!(
        a.rotate_refresh(&tokens.refresh_token, &tokens.grant, &[]),
        b.rotate_refresh(&tokens.refresh_token, &tokens.grant, &[])
    );
    assert_eq!(usize::from(x.is_ok()) + usize::from(y.is_ok()), 1);
    let next = x.or(y).unwrap();
    assert!(
        a.load_token(TokenKind::Access, &tokens.access_token)
            .await
            .is_err()
    );
    b.revoke(TokenKind::Access, &next.access_token, "c")
        .await
        .unwrap();
    assert!(
        a.load_token(TokenKind::Refresh, &next.refresh_token)
            .await
            .is_err()
    );
}
#[tokio::test]
async fn revoke_rotate_race_never_revives_revoked_or_old_pair() {
    let server = Server::start();
    let a = oauth(&server, OAuthTtls::default());
    let b = oauth(&server, OAuthTtls::default());
    a.register_client(client("c")).await.unwrap();
    for _ in 0..16 {
        let old = pair(&a).await;
        let (rotated, revoked) = tokio::join!(
            a.rotate_refresh(&old.refresh_token, &old.grant, &[]),
            b.revoke(TokenKind::Access, &old.access_token, "c")
        );
        assert!(rotated.is_ok() || revoked.is_ok());
        assert!(!(rotated.is_ok() && revoked.is_ok()));
        assert!(
            a.load_token(TokenKind::Access, &old.access_token)
                .await
                .is_err()
        );
        assert!(
            a.load_token(TokenKind::Refresh, &old.refresh_token)
                .await
                .is_err()
        );
        if let Ok(new) = rotated {
            b.revoke(TokenKind::Refresh, &new.refresh_token, "c")
                .await
                .unwrap();
        }
    }
}
#[tokio::test]
async fn natural_asymmetric_expiry_preserves_refresh_and_reverse_revocation() {
    let server = Server::start();
    let short = OAuthTtls {
        access: 1,
        refresh: 20,
        ..Default::default()
    };
    let a = oauth(&server, short);
    a.register_client(client("c")).await.unwrap();
    let p = pair(&a).await;
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert!(
        a.load_token(TokenKind::Access, &p.access_token)
            .await
            .is_err()
    );
    let rotated = a
        .rotate_refresh(&p.refresh_token, &p.grant, &[])
        .await
        .unwrap();
    a.revoke(TokenKind::Refresh, &rotated.refresh_token, "c")
        .await
        .unwrap();
    let b = oauth(
        &server,
        OAuthTtls {
            access: 20,
            refresh: 1,
            ..Default::default()
        },
    );
    let p = pair(&b).await;
    tokio::time::sleep(Duration::from_millis(1100)).await;
    b.revoke(TokenKind::Access, &p.access_token, "c")
        .await
        .unwrap();
}
#[tokio::test]
async fn malformed_asymmetric_links_never_delete_unrelated_pair() {
    let server = Server::start();
    let a = oauth(&server, OAuthTtls::default());
    a.register_client(client("c")).await.unwrap();
    let first = pair(&a).await;
    let second = pair(&a).await;
    let fk = key("refresh", &first.refresh_token);
    let before = get(&server, &fk);
    let second_access = get(&server, &key("access", &second.access_token));
    let mut record: serde_json::Value = serde_json::from_str(&before).unwrap();
    record["data"]["counterpart"] = second.access_token.fingerprint().into();
    set(&server, &fk, &record.to_string());
    assert_eq!(
        a.revoke(TokenKind::Refresh, &first.refresh_token, "c")
            .await,
        Err(OAuthError::Malformed)
    );
    assert_eq!(
        a.rotate_refresh(&first.refresh_token, &first.grant, &[])
            .await,
        Err(OAuthError::Malformed)
    );
    assert_eq!(
        get(&server, &key("access", &second.access_token)),
        second_access
    );
    assert!(
        a.load_token(TokenKind::Access, &second.access_token)
            .await
            .is_ok()
    );
}
#[tokio::test]
async fn expiry_is_valkey_authoritative_and_outage_never_falls_back() {
    let mut server = Server::start();
    let a = oauth(&server, OAuthTtls::default());
    a.register_client(client("c")).await.unwrap();
    let code = a.create_code(grant()).await.unwrap();
    let k = key("code", &code.code);
    let mut record: serde_json::Value = serde_json::from_str(&get(&server, &k)).unwrap();
    record["expires_at"] = 1.into();
    set(&server, &k, &record.to_string());
    assert_eq!(
        a.redeem_code(&code.code, &code.grant).await,
        Err(OAuthError::Denied(Denial::Expired))
    );
    server.stop();
    assert_eq!(a.create_code(grant()).await, Err(OAuthError::Unavailable));
    server.restart();
    assert_eq!(
        a.get_client("c").await,
        Err(OAuthError::Denied(Denial::Missing))
    );
    let vk = Arc::new(server.store());
    let closed = OAuthStore::new(vk.clone(), "test-authority", OAuthTtls::default()).unwrap();
    vk.close().await;
    assert_eq!(
        closed.register_client(client("c")).await,
        Err(OAuthError::Closed)
    );
}
#[tokio::test]
async fn credentials_debug_and_durable_grants_do_not_expose_tokens() {
    let server = Server::start();
    let a = oauth(&server, OAuthTtls::default());
    let c = client("c");
    assert!(!format!("{c:?}").contains("client-secret-fixture"));
    a.register_client(c.clone()).await.unwrap();
    assert_eq!(a.get_client("c").await.unwrap(), c);
    let p = pair(&a).await;
    let debug = format!("{p:?}");
    assert!(!debug.contains(p.access_token.expose()));
    assert!(!debug.contains(p.refresh_token.expose()));
    let durable = get(&server, &key("access", &p.access_token));
    assert!(!durable.contains(p.access_token.expose()));
    assert!(!durable.contains(p.refresh_token.expose()));
}
#[tokio::test]
async fn source_registration_model_dump_roundtrips_complete_nullable_metadata() {
    let server = Server::start();
    let a = oauth(&server, OAuthTtls::default());
    let corpus: serde_json::Value =
        serde_json::from_str(include_str!("../../xtask/fixtures/t04/source.json")).unwrap();
    for case in corpus["clients"].as_array().unwrap() {
        let mut metadata = case["expected"].as_object().unwrap().clone();
        let id = metadata
            .remove("client_id")
            .unwrap()
            .as_str()
            .unwrap()
            .to_owned();
        let raw_secret = metadata.remove("client_secret").unwrap();
        let secret = raw_secret.as_str().map(|v| Secret::new(v.into()).unwrap());
        let record = ClientRegistration {
            client_id: id.clone(),
            client_secret: secret,
            metadata,
        };
        a.register_client(record.clone()).await.unwrap();
        assert_eq!(a.get_client(&id).await.unwrap(), record);
    }
}
#[tokio::test]
async fn lost_write_response_is_unknown_and_never_retried() {
    let server = Server::start();
    let vk = Arc::new(Valkey::new(&server.url, Duration::from_millis(50)).unwrap());
    vk.ping().await.unwrap();
    let a = OAuthStore::new(vk, "test-authority", OAuthTtls::default()).unwrap();
    redis::cmd("CLIENT")
        .arg("PAUSE")
        .arg(300)
        .arg("WRITE")
        .query::<()>(&mut server.connection())
        .unwrap();
    assert_eq!(
        a.register_client(client("unknown")).await,
        Err(OAuthError::CompletionUnknown)
    );
    tokio::time::sleep(Duration::from_millis(400)).await;
    let b = oauth(&server, OAuthTtls::default());
    assert!(b.get_client("unknown").await.is_ok());
    assert_eq!(
        b.register_client(client("unknown")).await,
        Err(OAuthError::Denied(Denial::Conflict))
    );
}
#[tokio::test]
async fn wrong_type_and_invalid_binding_are_nonmutating_and_authorities_isolate() {
    let server = Server::start();
    let a = oauth(&server, OAuthTtls::default());
    a.register_client(client("c")).await.unwrap();
    let code = a.create_code(grant()).await.unwrap();
    let before = get(&server, &key("code", &code.code));
    let mut wrong = code.grant.clone();
    wrong.redirect_uri_provided_explicitly = false;
    assert_eq!(
        a.redeem_code(&code.code, &wrong).await,
        Err(OAuthError::Denied(Denial::Binding))
    );
    wrong = code.grant.clone();
    wrong.subject = None;
    assert_eq!(
        a.redeem_code(&code.code, &wrong).await,
        Err(OAuthError::Denied(Denial::Binding))
    );
    assert_eq!(get(&server, &key("code", &code.code)), before);
    let b = OAuthStore::new(
        Arc::new(server.store()),
        "other-authority",
        OAuthTtls::default(),
    )
    .unwrap();
    assert_eq!(
        b.load_code(&code.code).await,
        Err(OAuthError::Denied(Denial::Missing))
    );
    let tokens = a.redeem_code(&code.code, &code.grant).await.unwrap();
    let access_key = key("access", &tokens.access_token);
    redis::cmd("DEL")
        .arg(&access_key)
        .query::<()>(&mut server.connection())
        .unwrap();
    redis::cmd("LPUSH")
        .arg(&access_key)
        .arg("wrong-type")
        .query::<()>(&mut server.connection())
        .unwrap();
    let refresh = get(&server, &key("refresh", &tokens.refresh_token));
    assert_eq!(
        a.revoke(TokenKind::Refresh, &tokens.refresh_token, "c")
            .await,
        Err(OAuthError::Malformed)
    );
    assert_eq!(
        get(&server, &key("refresh", &tokens.refresh_token)),
        refresh
    );
}
#[tokio::test]
async fn optional_empty_subject_resource_and_scope_narrowing_remain_exact() {
    let server = Server::start();
    let a = oauth(&server, OAuthTtls::default());
    a.register_client(client("c")).await.unwrap();
    let mut binding = grant();
    binding.subject = Some(String::new());
    binding.resource = None;
    let code = a.create_code(binding.clone()).await.unwrap();
    let old = a.redeem_code(&code.code, &binding).await.unwrap();
    assert_eq!(old.grant.subject, Some(String::new()));
    assert_eq!(old.grant.resource, None);
    let next = a
        .rotate_refresh(&old.refresh_token, &old.grant, &["read".into()])
        .await
        .unwrap();
    assert_eq!(next.grant.scopes, vec!["read"]);
    assert_eq!(next.grant.subject, old.grant.subject);
    assert_eq!(next.grant.resource, old.grant.resource);
}
#[tokio::test]
async fn malformed_schema_and_oversize_records_fail_without_writes() {
    let server = Server::start();
    let a = oauth(&server, OAuthTtls::default());
    a.register_client(client("c")).await.unwrap();
    let code = a.create_code(grant()).await.unwrap();
    let k = key("code", &code.code);
    let valid = get(&server, &k);
    for bad in [
        "not-json".to_owned(),
        "x".repeat(65537),
        valid.replace("\"schema\":1", "\"schema\":2"),
        valid.replace("\"kind\":\"code\"", "\"kind\":\"access\""),
    ] {
        set(&server, &k, &bad);
        assert_eq!(
            a.redeem_code(&code.code, &code.grant).await,
            Err(OAuthError::Malformed)
        );
        assert_eq!(get(&server, &k), bad);
    }
    set(&server, &k, &valid);
    assert!(a.redeem_code(&code.code, &code.grant).await.is_ok());
    let client_key = format!(
        "mcp:oauth:v1:{{{}}}:client:{}",
        fingerprint(b"test-authority"),
        fingerprint(b"c")
    );
    let original = get(&server, &client_key);
    for field in ["client_id", "client_secret", "too-many", "wrong-id"] {
        let mut bad: serde_json::Value = serde_json::from_str(&original).unwrap();
        if field == "wrong-id" {
            bad["data"]["client_id"] = "other".into();
        } else if field == "too-many" {
            for i in 0..65 {
                bad["data"]["metadata"][format!("field{i}")] = serde_json::Value::Null;
            }
        } else {
            bad["data"]["metadata"][field] = "synthetic-corruption".into();
        }
        let raw = bad.to_string();
        set(&server, &client_key, &raw);
        assert_eq!(a.get_client("c").await, Err(OAuthError::Malformed));
        assert_eq!(get(&server, &client_key), raw);
    }
    set(&server, &client_key, &original);
}
#[tokio::test]
async fn captured_source_flow_replays_binding_lifetimes_rotation_and_revocation() {
    let corpus: serde_json::Value =
        serde_json::from_str(include_str!("../../xtask/fixtures/t04/source.json")).unwrap();
    for case in corpus["settings"].as_array().unwrap() {
        for static_bearer in [false, true] {
            let result = OAuthMode::configured(
                case["enabled"].as_bool().unwrap(),
                case["issuer"].as_str().unwrap(),
                static_bearer,
                OAuthTtls::default(),
            );
            if case["expected"]["error"] == true {
                assert!(result.is_err());
            } else if case["expected"].is_null() {
                assert_eq!(
                    result.unwrap(),
                    if static_bearer {
                        OAuthMode::StaticBearer
                    } else {
                        OAuthMode::Disabled
                    }
                );
            } else {
                let settings = match result.unwrap() {
                    OAuthMode::OAuth(s) | OAuthMode::Both(s) => s,
                    _ => panic!("OAuth enabled"),
                };
                assert_eq!(
                    serde_json::json!({"issuer_url":settings.issuer_url,"resource_server_url":settings.resource_server_url}),
                    case["expected"]
                );
            }
        }
    }
    let flow = &corpus["flow"];
    let mut code = flow["code"].as_object().unwrap().clone();
    let source_code = code.remove("code").unwrap();
    let expiry = code.remove("expires_at").unwrap().as_f64().unwrap();
    let binding: CodeGrant = serde_json::from_value(code.into()).unwrap();
    assert_eq!(source_code, "source-code");
    assert_eq!(expiry - 1000., OAuthTtls::default().code as f64);
    let server = Server::start();
    let vk = Arc::new(server.store());
    let a = OAuthStore::new(vk.clone(), "test-authority", OAuthTtls::default()).unwrap();
    a.register_client(client("flow")).await.unwrap();
    let before = vk.quota_time().await.unwrap().milliseconds();
    let code = a.create_code(binding.clone()).await.unwrap();
    let after = vk.quota_time().await.unwrap().milliseconds();
    assert!(code.expires_at >= before + 600000 && code.expires_at <= after + 600000);
    assert_eq!(a.load_code(&code.code).await.unwrap().grant, binding);
    let pair = a.redeem_code(&code.code, &binding).await.unwrap();
    let issued_after = vk.quota_time().await.unwrap().milliseconds();
    assert_eq!(
        pair.expires_in,
        flow["token_response"]["expires_in"].as_u64().unwrap()
    );
    for (kind, name, token) in [
        (TokenKind::Access, "access", &pair.access_token),
        (TokenKind::Refresh, "refresh", &pair.refresh_token),
    ] {
        let mut payload = flow[name].as_object().unwrap().clone();
        payload.remove("token").unwrap();
        let source_expiry = payload.remove("expires_at").unwrap().as_u64().unwrap();
        if name == "access" {
            assert_eq!(payload.remove("claims").unwrap(), serde_json::json!({}));
        }
        assert_eq!(payload["resource"], serde_json::Value::Null);
        payload.insert(
            "resource".into(),
            serde_json::to_value(&binding.resource).unwrap(),
        );
        let expected: TokenGrant = serde_json::from_value(payload.into()).unwrap();
        let loaded = a.load_token(kind, token).await.unwrap();
        assert_eq!(loaded.grant, expected);
        let ttl = source_expiry - 1000;
        assert!(
            loaded.expires_at >= before + ttl * 1000
                && loaded.expires_at <= issued_after + ttl * 1000
        );
    }
    let next = a
        .rotate_refresh(&pair.refresh_token, &pair.grant, &["read".into()])
        .await
        .unwrap();
    assert!(
        a.load_token(TokenKind::Access, &pair.access_token)
            .await
            .is_err()
    );
    assert_eq!(flow["rotation_old_access_missing"], true);
    a.revoke(TokenKind::Access, &next.access_token, "flow")
        .await
        .unwrap();
    assert!(
        a.load_token(TokenKind::Refresh, &next.refresh_token)
            .await
            .is_err()
    );
    assert_eq!(flow["revoked_refresh_missing"], true);
}
#[tokio::test]
async fn narrowed_scope_bound_rejects_without_consuming_live_pair() {
    let server = Server::start();
    let a = oauth(&server, OAuthTtls::default());
    a.register_client(client("c")).await.unwrap();
    let old = pair(&a).await;
    let access_key = key("access", &old.access_token);
    let refresh_key = key("refresh", &old.refresh_token);
    let access_before = get(&server, &access_key);
    let refresh_before = get(&server, &refresh_key);
    let oversized = vec!["read".to_owned(); 129];
    let result = a
        .rotate_refresh(&old.refresh_token, &old.grant, &oversized)
        .await;

    assert_eq!(result, Err(OAuthError::InvalidInput));
    assert_eq!(get(&server, &access_key), access_before);
    assert_eq!(get(&server, &refresh_key), refresh_before);
    let valid = vec!["read".to_owned(); 128];
    let next = a
        .rotate_refresh(&old.refresh_token, &old.grant, &valid)
        .await
        .unwrap();
    assert_eq!(
        a.load_token(TokenKind::Refresh, &next.refresh_token)
            .await
            .unwrap()
            .grant
            .scopes,
        valid
    );
}
