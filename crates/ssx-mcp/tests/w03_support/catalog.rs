//! Exact public descriptor fields over installed HTTP and gateway stdio.
use serde_json::{Value, json};
use ssx_mcp::{Result, opaque::RawGateway};
use std::{collections::BTreeMap, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};
use tokio_util::sync::CancellationToken;

fn index<'a>(rows: &'a Value, key: &str) -> BTreeMap<&'a str, &'a Value> {
    let rows = rows.as_array().expect("catalog entries");
    let indexed = rows
        .iter()
        .map(|row| (row[key].as_str().expect("descriptor identity"), row))
        .collect::<BTreeMap<_, _>>();
    assert_eq!(indexed.len(), rows.len(), "duplicate descriptor");
    indexed
}

async fn rpc(
    wire: &mut BufReader<DuplexStream>,
    id: u64,
    method: &str,
    params: Value,
) -> Result<Value> {
    let mut request =
        serde_json::to_vec(&json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))?;
    request.push(b'\n');
    wire.get_mut().write_all(&request).await?;
    let mut line = String::new();
    let n = tokio::time::timeout(Duration::from_secs(8), wire.read_line(&mut line)).await??;
    assert!(n > 0, "gateway ended while handling {method}");
    let response: Value = serde_json::from_str(&line)?;
    assert_eq!(response["id"], id, "{method}");
    assert!(response.get("error").is_none(), "{method}: {response}");
    Ok(response["result"].clone())
}

pub async fn verify(gateway: RawGateway) -> Result<()> {
    let frozen: Value = serde_json::from_str(include_str!("../../fixtures/python-sse.json"))?;
    let t06: Value = serde_json::from_str(include_str!(
        "../../../../docs/rust-rewrite/t06/source.json"
    ))?;
    let inventory: Value = serde_json::from_str(include_str!(
        "../../../../docs/rust-rewrite/inventory/surfaces.json"
    ))?;
    let public = &frozen["observations"];
    let inventoried = &inventory["mcp"];
    let expected_resources = index(&inventoried["resources"], "uri");
    let (gateway_side, client_side) = tokio::io::duplex(64 * 1024);
    let (input, output) = tokio::io::split(gateway_side);
    let stop = CancellationToken::new();
    let _stop_on_drop = stop.clone().drop_guard();
    let direct = gateway.catalogs.clone();
    let server = tokio::spawn(gateway.stdio_with_io(input, output, stop.clone()));
    let mut wire = BufReader::new(client_side);
    rpc(
        &mut wire,
        1,
        "initialize",
        json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"native-catalog-test","version":"1"}}),
    )
    .await?;
    wire.get_mut()
        .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n")
        .await?;

    let mut resource_ids = Vec::new();
    for (position, (method, key, identity, expected)) in [
        ("tools/list", "tools", "name", &public["public_tools"]),
        ("prompts/list", "prompts", "name", &public["public_prompts"]),
        (
            "resources/list",
            "resources",
            "uri",
            &public["public_resources"],
        ),
        (
            "resources/templates/list",
            "resourceTemplates",
            "uriTemplate",
            &t06["catalog"]["resourceTemplates"],
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let from_http: Value =
            serde_json::from_str(direct.get(method).expect("installed HTTP catalog").get())?;
        let from_stdio = rpc(&mut wire, position as u64 + 2, method, json!({})).await?;
        assert_eq!(from_stdio, from_http, "{method} gateway forwarding");
        let actual = index(&from_http[key], identity);
        let expected = index(expected, identity);
        assert_eq!(
            actual.keys().collect::<Vec<_>>(),
            expected.keys().collect::<Vec<_>>(),
            "{method} descriptor identities"
        );
        for (id, descriptor) in &actual {
            assert_eq!(*descriptor, expected[id], "{method} descriptor {id}");
        }
        match key {
            "tools" | "prompts" => {
                assert_eq!(
                    actual.keys().collect::<Vec<_>>(),
                    index(&inventoried[key], identity)
                        .keys()
                        .collect::<Vec<_>>(),
                    "{method} F01 inventory"
                );
            }
            _ => resource_ids.extend(actual.keys().map(|id| (*id).to_owned())),
        }
    }
    resource_ids.sort_unstable();
    assert_eq!(
        resource_ids,
        expected_resources.keys().copied().collect::<Vec<_>>()
    );
    wire.get_mut().shutdown().await?;
    tokio::time::timeout(Duration::from_secs(8), server).await???;
    println!("W09_INSTALLED_PUBLIC_CATALOG_COMPLETE");
    Ok(())
}
