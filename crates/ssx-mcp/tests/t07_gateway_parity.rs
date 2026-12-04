//! Direct-versus-shipping-gateway parity against the same real search surface.
#[path = "t06_support/fixture.rs"]
mod fixture;
#[path = "t06_support/server.rs"]
mod private_valkey;

use rmcp::{
    ServiceExt,
    model::{
        CallToolRequestParams, ClientConfig, GetPromptRequestParams, ProtocolVersion,
        ReadResourceRequestParams,
    },
    service::{RoleClient, RunningService, ServiceError},
    transport::{
        StreamableHttpClientTransport, streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use serde_json::{Value, json};
use ssx_mcp::{
    Result,
    harness::{Host, http_router_for},
    opaque::RawGateway,
    search_surface::SearchSurface,
};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

type Client = RunningService<RoleClient, ClientConfig>;

fn client_config() -> ClientConfig {
    ClientConfig::default().with_protocol_version(ProtocolVersion::V_2025_11_25)
}

async fn http_client(url: String) -> Result<Client> {
    let transport = StreamableHttpClientTransport::with_client(
        reqwest::Client::builder().no_proxy().build()?,
        StreamableHttpClientTransportConfig::with_uri(url),
    );
    Ok(client_config().serve(transport).await?)
}

fn resource_for_comparison(uri: &str, mut resource: Value) -> Value {
    if uri != "slopsearx://health/summary" {
        return resource;
    }
    let contents = resource["contents"]
        .as_array_mut()
        .expect("health contents");
    assert_eq!(contents.len(), 1, "one health summary");
    let text = contents[0]["text"].as_str().expect("health summary text");
    const PREFIX: &str = "- freshness: ";
    let mut values = text.lines().filter_map(|line| line.strip_prefix(PREFIX));
    let timestamp = values.next().expect("health freshness timestamp");
    assert!(values.next().is_none(), "one health freshness timestamp");
    let bytes = timestamp.as_bytes();
    assert!(
        bytes.len() >= 20
            && [0..4, 5..7, 8..10, 11..13, 14..16, 17..19]
                .into_iter()
                .all(|range| bytes[range].iter().all(u8::is_ascii_digit))
            && [bytes[4], bytes[7], bytes[10], bytes[13], bytes[16]] == *b"--T::"
            && (timestamp.ends_with('Z') || timestamp.ends_with("+00:00")),
        "health freshness must be an ISO UTC timestamp: {timestamp}"
    );
    contents[0]["text"] = json!(text.replacen(
        &format!("{PREFIX}{timestamp}"),
        "- freshness: <freshness>",
        1
    ));
    resource
}

#[tokio::test]
async fn direct_and_gateway_clients_preserve_search_surface_contracts() -> Result<()> {
    let valkey = private_valkey::Server::start();
    let fixture = fixture::Fixture::frozen(valkey.url(), false).await;
    let cancel = CancellationToken::new();
    let host = Host::start(
        http_router_for(
            fixture.surface.clone(),
            SearchSurface::catalogs(),
            cancel.clone(),
        ),
        cancel,
    )
    .await?;
    let url = format!("http://{}/mcp", host.address);

    let direct = http_client(url.clone()).await?;
    let gateway = RawGateway::connect(url, None, Duration::from_secs(5)).await?;
    let (server_io, client_io) = tokio::io::duplex(65536);
    let (gateway_input, gateway_output) = tokio::io::split(server_io);
    // Run the same raw stdio forwarder as the ssx-gateway executable.
    let gateway_stop = CancellationToken::new();
    let _stop_on_drop = gateway_stop.clone().drop_guard();
    let server =
        tokio::spawn(gateway.stdio_with_io(gateway_input, gateway_output, gateway_stop.clone()));
    let forwarded = client_config().serve(client_io).await?;

    assert_eq!(
        serde_json::to_value(direct.list_tools(None).await?.tools)?,
        serde_json::to_value(forwarded.list_tools(None).await?.tools)?,
        "tool descriptors"
    );
    let direct_resources = direct.list_resources(None).await?.resources;
    let forwarded_resources = forwarded.list_resources(None).await?.resources;
    assert_eq!(
        serde_json::to_value(&direct_resources)?,
        serde_json::to_value(&forwarded_resources)?,
        "resource descriptors"
    );
    assert_eq!(
        serde_json::to_value(
            direct
                .list_resource_templates(None)
                .await?
                .resource_templates
        )?,
        serde_json::to_value(
            forwarded
                .list_resource_templates(None)
                .await?
                .resource_templates
        )?,
        "resource-template descriptors"
    );
    assert_eq!(
        serde_json::to_value(direct.list_prompts(None).await?.prompts)?,
        serde_json::to_value(forwarded.list_prompts(None).await?.prompts)?,
        "prompt descriptors"
    );

    for resource in direct_resources {
        let uri = resource.uri.clone();
        let params = ReadResourceRequestParams::new(uri.clone());
        let direct_result = serde_json::to_value(direct.read_resource(params.clone()).await?)?;
        let forwarded_result = serde_json::to_value(forwarded.read_resource(params).await?)?;
        assert_eq!(
            resource_for_comparison(&uri, direct_result),
            resource_for_comparison(&uri, forwarded_result),
            "resource result for {uri}"
        );
    }

    let source: Value =
        serde_json::from_str(include_str!("../../../docs/rust-rewrite/t06/source.json"))?;
    for (name, call) in source["prompt_calls"]
        .as_object()
        .ok_or("missing prompt calls")?
    {
        let argument = call["argument"].as_str().ok_or("missing prompt argument")?;
        let mut arguments = serde_json::Map::new();
        arguments.insert(argument.to_owned(), json!("<CALLER_DATA>"));
        let params = GetPromptRequestParams::new(name.clone()).with_arguments(arguments);
        assert_eq!(
            serde_json::to_value(direct.get_prompt(params.clone()).await?)?,
            serde_json::to_value(forwarded.get_prompt(params).await?)?,
            "prompt result for {name}"
        );
    }

    let preview = CallToolRequestParams::new("slopsearx_explain_search_scope").with_arguments(
        serde_json::from_value(json!({"query":"gateway parity fixture"}))?,
    );
    assert_eq!(
        serde_json::to_value(direct.call_tool(preview.clone()).await?)?,
        serde_json::to_value(forwarded.call_tool(preview).await?)?,
        "successful search preview"
    );

    let invalid = CallToolRequestParams::new("slopsearx_explain_search_scope").with_arguments(
        serde_json::from_value(json!({"query":"gateway parity fixture","safesearch":"invalid"}))?,
    );
    assert_eq!(
        serde_json::to_value(direct.call_tool(invalid.clone()).await?)?,
        serde_json::to_value(forwarded.call_tool(invalid).await?)?,
        "structured tool error"
    );

    let unknown = CallToolRequestParams::new("not-a-real-search-tool");
    let direct_error = direct.call_tool(unknown.clone()).await?;
    let forwarded_error = forwarded.call_tool(unknown).await?;
    assert_eq!(
        direct_error.is_error,
        Some(true),
        "unknown tool is an error"
    );
    assert_eq!(
        serde_json::to_value(direct_error)?,
        serde_json::to_value(forwarded_error)?,
        "unknown tool error result"
    );

    let missing_uri = "slopsearx://not-a-real-resource";
    let missing = ReadResourceRequestParams::new(missing_uri);
    let expected = json!({
        "code": -32602,
        "message": format!("Resource not found: '{missing_uri}'"),
        "data": {"uri": missing_uri},
    });
    for error in [
        direct.read_resource(missing.clone()).await.unwrap_err(),
        forwarded.read_resource(missing).await.unwrap_err(),
    ] {
        let ServiceError::McpError(error) = error else {
            panic!("expected an MCP protocol error, got {error:?}");
        };
        assert_eq!(serde_json::to_value(error)?, expected, "MCP error envelope");
    }

    direct.cancel().await?;
    forwarded.cancel().await?;
    gateway_stop.cancel();
    tokio::time::timeout(Duration::from_secs(5), server).await???;
    host.shutdown().await?;
    fixture.service.shutdown().await;
    Ok(())
}
