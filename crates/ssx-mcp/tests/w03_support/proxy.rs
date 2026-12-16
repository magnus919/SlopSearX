use super::{
    Result, initialize_stateful, installed_initialize, start_installed, stop_installed,
    verify_legacy_tool_catalog,
};
use reqwest::{Client, Method, RequestBuilder, Response, header};
use serde_json::json;
use std::{
    ffi::OsStr,
    net::{IpAddr, SocketAddr, TcpListener},
    path::Path,
    time::Duration,
};
use tokio::{net::TcpStream, process::Command, time};

const REPLICA: &str = "x-ssx-fixture-replica";
const CLIENT: &str = "x-ssx-fixture-client";
const METADATA: &str = "/.well-known/oauth-protected-resource/mcp";

pub(super) async fn verify(
    command: &mut Command,
    executable: &OsStr,
    config: &Path,
    owner_token: &str,
) -> Result<()> {
    command
        .env("MCP_NATIVE_HTTP_SESSION_MODE", "stateful")
        .env("MCP_NATIVE_LEGACY_SSE", "1");
    let first = start_installed(command).await?;
    let second = start_installed(command).await?;

    let port = TcpListener::bind("127.0.0.1:0")?;
    let listen = port.local_addr()?;
    let proxy_config = format!(
        r"defaults
    mode http
    timeout connect 1s
    timeout client 30s
    timeout server 30s

frontend mcp
    bind {listen}
    default_backend native_mcp

backend native_mcp
    balance roundrobin
    option redispatch
    stick-table type ip size 32 expire 1m
    stick on src
    option httpchk GET {METADATA}
    http-check expect status 200
    http-response set-header X-SSX-Fixture-Replica %[srv_name]
    server first {} check inter 100ms fall 1 rise 1
    server second {} check inter 100ms fall 1 rise 1
",
        first.1, second.1,
    );
    std::fs::write(config, proxy_config)?;
    let mut proxy = Command::new(executable);
    proxy.args(["-db", "-f"]).arg(config).kill_on_drop(true);
    drop(port);
    let mut proxy = proxy.spawn()?;
    time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(status) = proxy.try_wait()? {
                return Err(format!("HAProxy exited during startup: {status}").into());
            }
            if TcpStream::connect(listen).await.is_ok() {
                return Ok::<(), ssx_mcp::Error>(());
            }
            time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await??;

    let base = format!("http://{listen}");
    let metadata = format!("{base}{METADATA}");
    let http = client(1)?;
    let (mut stream, mut pending, legacy_path) = open_legacy(&http, &base, owner_token).await?;
    let owner = replica(&stream)?.to_owned();
    let (issuer, survivor, survivor_name) = match owner.as_str() {
        "first" => (first, second, "second"),
        "second" => (second, first, "first"),
        _ => return Err("unexpected proxy backend".into()),
    };
    let other = client(2)?.get(&metadata).send().await?;
    assert_eq!(other.status(), 200);
    assert_eq!(replica(&other)?, survivor_name);

    let legacy_post = format!("{base}{legacy_path}");
    verify_legacy_tool_catalog(&http, &legacy_post, owner_token, &mut stream, &mut pending).await?;
    let stateful_url = format!("{base}/mcp");
    let session = initialize_stateful(&http, &stateful_url, owner_token).await?;
    let response = notify(&http, &stateful_url, owner_token, &session).await?;
    assert_eq!(response.status(), 202);
    assert_eq!(replica(&response)?, owner);
    let mut stateful_stream =
        stateful_exchange(&http, &stateful_url, owner_token, &session, &owner).await?;

    stop_installed(issuer.0, issuer.1).await?;
    time::timeout(Duration::from_secs(6), async {
        for stream in [&mut stream, &mut stateful_stream] {
            while stream.chunk().await?.is_some() {}
        }
        Ok::<(), reqwest::Error>(())
    })
    .await??;
    wait_for_survivor(&http, listen, &metadata, survivor_name).await?;

    let response = notify(&http, &stateful_url, owner_token, &session).await?;
    assert_eq!(response.status(), 404);
    assert_eq!(replica(&response)?, survivor_name);
    let response = http
        .post(&legacy_post)
        .bearer_auth(owner_token)
        .json(&installed_initialize("proxy-retired-legacy-session"))
        .send()
        .await?;
    assert_eq!(response.status(), 404);
    assert_eq!(replica(&response)?, survivor_name);

    let replacement = initialize_stateful(&http, &stateful_url, owner_token).await?;
    assert_ne!(replacement, session);
    let response = notify(&http, &stateful_url, owner_token, &replacement).await?;
    assert_eq!(response.status(), 202);
    assert_eq!(replica(&response)?, survivor_name);
    let _replacement_stream = stateful_exchange(
        &http,
        &stateful_url,
        owner_token,
        &replacement,
        survivor_name,
    )
    .await?;
    let (mut stream, mut pending, replacement_path) =
        open_legacy(&http, &base, owner_token).await?;
    assert_eq!(replica(&stream)?, survivor_name);
    assert_ne!(replacement_path, legacy_path);
    verify_legacy_tool_catalog(
        &http,
        &format!("{base}{replacement_path}"),
        owner_token,
        &mut stream,
        &mut pending,
    )
    .await?;

    stop_installed(survivor.0, survivor.1).await?;
    proxy.kill().await?;
    println!("W09_INSTALLED_MCP_PROXY_STATEFUL_EXCHANGE_COMPLETE");
    println!("W09_INSTALLED_MCP_PROXY_AFFINITY_COMPLETE");
    Ok(())
}

fn client(host: u8) -> Result<Client> {
    let client = Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_secs(2));
    let client = if std::env::var_os("SLOPSEARX_TEST_MCP_PROXY_HEADER_AFFINITY").is_some() {
        // An isolated loopback fixture can distinguish clients on hosts without
        // 127.0.0.2. The hosted HAProxy rehearsal still uses source addresses.
        let mut headers = header::HeaderMap::new();
        headers.insert(CLIENT, host.to_string().parse()?);
        client.default_headers(headers)
    } else {
        client.local_address(IpAddr::from([127, 0, 0, host]))
    };
    Ok(client.build()?)
}

fn replica(response: &Response) -> Result<&str> {
    Ok(response
        .headers()
        .get(REPLICA)
        .ok_or("missing proxy replica")?
        .to_str()?)
}

async fn open_legacy(
    client: &Client,
    base: &str,
    token: &str,
) -> Result<(Response, Vec<u8>, String)> {
    let mut stream = client
        .get(format!("{base}/sse"))
        .bearer_auth(token)
        .send()
        .await?;
    assert_eq!(stream.status(), 200);
    let mut pending = Vec::new();
    let (kind, path) = super::super::legacy_event(&mut stream, &mut pending).await?;
    assert_eq!(kind, "endpoint");
    assert!(path.starts_with("/messages/?session_id="));
    Ok((stream, pending, path))
}

fn stateful_request(
    client: &Client,
    method: Method,
    url: &str,
    token: &str,
    session: &str,
) -> RequestBuilder {
    client
        .request(method, url)
        .bearer_auth(token)
        .header("mcp-session-id", session)
        .header("mcp-protocol-version", "2025-11-25")
}

async fn notify(client: &Client, url: &str, token: &str, session: &str) -> Result<Response> {
    Ok(stateful_request(client, Method::POST, url, token, session)
        .header("accept", "application/json, text/event-stream")
        .json(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
        .send()
        .await?)
}

async fn stateful_exchange(
    client: &Client,
    url: &str,
    token: &str,
    session: &str,
    owner: &str,
) -> Result<Response> {
    let stream = time::timeout(
        Duration::from_secs(4),
        stateful_request(client, Method::GET, url, token, session)
            .header(header::ACCEPT, "text/event-stream")
            .send(),
    )
    .await??;
    assert_eq!(stream.status(), 200);
    assert_eq!(replica(&stream)?, owner);
    assert!(
        stream.headers()[header::CONTENT_TYPE]
            .to_str()?
            .starts_with("text/event-stream")
    );

    let mut listed = stateful_request(client, Method::POST, url, token, session)
        .header(header::ACCEPT, "application/json, text/event-stream")
        .timeout(Duration::from_secs(4))
        .json(&json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))
        .send()
        .await?;
    assert_eq!(listed.status(), 200);
    assert_eq!(replica(&listed)?, owner);
    assert!(
        listed.headers()[header::CONTENT_TYPE]
            .to_str()?
            .starts_with("text/event-stream")
    );
    let (kind, payload) = super::super::legacy_event(&mut listed, &mut Vec::new()).await?;
    assert_eq!(kind, "message");
    let result: serde_json::Value = serde_json::from_str(&payload)?;
    assert_eq!(result["id"], 2);
    assert!(
        result["result"]["tools"]
            .as_array()
            .is_some_and(|tools| !tools.is_empty())
    );
    Ok(stream)
}

async fn wait_for_survivor(
    client: &Client,
    listen: SocketAddr,
    metadata: &str,
    expected: &str,
) -> Result<()> {
    time::timeout(Duration::from_secs(6), async {
        loop {
            let response = client
                .get(metadata)
                .timeout(Duration::from_secs(1))
                .send()
                .await;
            if let Ok(response) = response
                && response.status() == 200
                && replica(&response)? == expected
            {
                return Ok::<(), ssx_mcp::Error>(());
            }
            time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .map_err(|_| format!("proxy at {listen} did not route to {expected}"))??;
    Ok(())
}
