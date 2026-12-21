//! Verify an app-server transcript against independently pinned invocation inputs.

use super::{Result, canonical_document, decode, digest};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub(super) const TRANSCRIPT_CAP: usize = 12_000_000;
pub(super) const PACKET_CAP: usize = 384_000;
pub(super) const RESPONSE_CAP: usize = 2_000_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Expected {
    pub stage_uuid: String,
    pub phase: String,
    pub packet_id: String,
    pub model: String,
    pub model_catalog_row_sha256: Option<String>,
    pub model_catalog_response_sha256: String,
    pub tool_policy: Value,
    pub cli_executable_sha256: String,
    pub cli_version: String,
    pub output_schema: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Transcript {
    schema: String,
    stage_uuid: String,
    phase: String,
    packet_id: String,
    packet_sha256: String,
    packet_byte_count: usize,
    model: String,
    model_catalog_row_sha256: Option<String>,
    model_catalog_response_sha256: String,
    tool_policy: Value,
    cli_executable_sha256: String,
    cli_version: String,
    events: Vec<Event>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Event {
    direction: Direction,
    message: Value,
}

#[derive(Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Direction {
    Client,
    Server,
}

fn require(condition: bool, diagnostic: &'static str) -> Result<()> {
    condition.then_some(()).ok_or_else(|| diagnostic.into())
}

pub(super) fn is_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn valid_tool_policy(value: &Value) -> bool {
    let disabled_features = [
        "apps",
        "browser_use",
        "browser_use_external",
        "browser_use_full_cdp_access",
        "code_mode",
        "code_mode_host",
        "computer_use",
        "goals",
        "hooks",
        "image_generation",
        "in_app_browser",
        "memories",
        "multi_agent",
        "plugins",
        "remote_plugin",
        "shell_snapshot",
        "shell_tool",
        "skill_mcp_dependency_install",
        "skill_search",
        "tool_call_mcp_elicitation",
        "tool_suggest",
        "unified_exec",
        "workspace_dependencies",
    ];
    let Some(mcp_ids) = super::string_set(&value["disabled_mcp_server_ids"]) else {
        return false;
    };
    mcp_ids.iter().all(|id| {
        !id.is_empty()
            && id.len() <= 128
            && id.as_bytes()[0].is_ascii_alphanumeric()
            && id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    }) && *value
        == json!({
            "schema":"coverage-native-tool-policy/1","dynamic_tools":[],
            "disabled_features":disabled_features,"disabled_mcp_server_ids":value["disabled_mcp_server_ids"],
            "config_tool_controls":{"web_search":"disabled","tools.view_image":false}
        })
}

fn id(value: &Value) -> Result<&str> {
    value
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "missing host identity".into())
}

fn exact_fields(value: &Value, fields: &[&str]) -> bool {
    value.as_object().is_some_and(|map| {
        map.len() == fields.len() && fields.iter().all(|field| map.contains_key(*field))
    })
}

fn one<'a>(rows: &'a [(usize, &Value)], method: &str) -> Result<(usize, &'a Value)> {
    let mut matches = rows.iter().filter(|(_, row)| row["method"] == method);
    let first = matches
        .next()
        .copied()
        .ok_or("required host event missing")?;
    require(matches.next().is_none(), "duplicate host event")?;
    Ok(first)
}

pub(super) fn valid_uuid(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, byte)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
            }
        })
}

struct Item<'a> {
    at: usize,
    timestamp: u64,
    value: &'a Value,
}

fn verify_items<'a>(
    notifications: &[(usize, &'a Value)],
    thread: &str,
    turn: &str,
    started: usize,
    completed: usize,
    completion: &Value,
    input: &Value,
) -> Result<&'a str> {
    let (mut starts, mut finishes) = (BTreeMap::new(), BTreeMap::new());
    for &(at, event) in notifications {
        let (rows, timestamp) = match event["method"].as_str() {
            Some("item/started") => (&mut starts, "startedAtMs"),
            Some("item/completed") => (&mut finishes, "completedAtMs"),
            _ => continue,
        };
        let params = &event["params"];
        let item = &params["item"];
        require(
            params["threadId"] == thread && params["turnId"] == turn,
            "host item belongs to another turn",
        )?;
        require(
            matches!(
                item["type"].as_str(),
                Some("userMessage" | "agentMessage" | "reasoning")
            ),
            "host tool or unsupported item present",
        )?;
        let timestamp = params[timestamp]
            .as_u64()
            .ok_or("host item timestamp invalid")?;
        require(
            rows.insert(
                id(&item["id"])?,
                Item {
                    at,
                    timestamp,
                    value: item,
                },
            )
            .is_none(),
            "duplicate host item",
        )?;
    }
    require(
        !starts.is_empty() && starts.keys().eq(finishes.keys()),
        "incomplete host item inventory",
    )?;
    for (key, start) in &starts {
        let end = &finishes[key];
        require(
            started < start.at
                && start.at < end.at
                && end.at < completed
                && end.timestamp >= start.timestamp
                && start.value["type"] == end.value["type"],
            "host item lifecycle invalid",
        )?;
    }
    let mut ordered = finishes.values().collect::<Vec<_>>();
    ordered.sort_by_key(|entry| entry.at);
    let items = ordered.iter().map(|entry| entry.value).collect::<Vec<_>>();
    let reported = completion["items"]
        .as_array()
        .ok_or("host completion missing items")?;
    match completion.get("itemsView").map(Value::as_str) {
        None | Some(Some("full")) => {
            require(
                reported.iter().eq(items.iter().copied()),
                "host completion items mismatch",
            )?;
        }
        Some(Some("notLoaded")) => {
            require(reported.is_empty(), "unexpected host completion items")?
        }
        Some(Some("summary")) => {
            let mut seen = BTreeSet::new();
            for summary in reported {
                let key = id(&summary["id"])?;
                let item = finishes
                    .get(key)
                    .ok_or("unexpected host summary item")?
                    .value;
                require(
                    seen.insert(key)
                        && summary["type"] == item["type"]
                        && summary.as_object().is_some_and(|fields| {
                            fields
                                .iter()
                                .all(|(key, value)| item.get(key) == Some(value))
                        }),
                    "host completion summary mismatch",
                )?;
            }
        }
        _ => return Err("unknown host completion item view".into()),
    }
    let user = items
        .iter()
        .copied()
        .filter(|item| item["type"] == "userMessage")
        .collect::<Vec<_>>();
    let assistant = items
        .iter()
        .copied()
        .filter(|item| item["type"] == "agentMessage")
        .collect::<Vec<_>>();
    let ([user], [assistant]) = (user.as_slice(), assistant.as_slice()) else {
        return Err("host must record one user and one assistant item".into());
    };
    require(
        user["content"] == *input && starts[id(&user["id"])?].value["content"] == *input,
        "host persisted input differs from the packet",
    )?;
    id(&assistant["text"])
}

pub(super) fn eligible_packet(packet_document: &Value, expected: &Expected) -> bool {
    let packet_kind = match expected.phase.as_str() {
        "references" => {
            packet_document["schema"] == "coverage-assessment-model-packet/1"
                && matches!(packet_document["role"].as_str(), Some("card" | "source"))
                && packet_document["model_input"]["model_call_required"] == true
        }
        "answers" => {
            packet_document["schema"] == "coverage-answer-assessment-packet/1"
                && packet_document["packet_kind"] == "answer"
        }
        _ => false,
    };
    packet_kind
        && packet_document["packet_id"] == expected.packet_id
        && packet_document["output_schema"].is_object()
        && expected.output_schema.is_object()
}

pub(super) fn verify(
    raw: &[u8],
    packet: &[u8],
    response: &[u8],
    expected: &Expected,
) -> Result<Value> {
    require(
        !raw.is_empty()
            && raw.len() <= TRANSCRIPT_CAP
            && !packet.is_empty()
            && packet.len() <= PACKET_CAP
            && !response.is_empty()
            && response.len() <= RESPONSE_CAP,
        "host evidence exceeds input bounds",
    )?;
    let packet_document = canonical_document(packet)?;
    require(
        eligible_packet(&packet_document, expected),
        "host assessment packet identity or dispatch eligibility invalid",
    )?;
    let record: Transcript =
        serde_json::from_value(decode(raw)?).map_err(|_| "host transcript schema invalid")?;
    require(
        record.schema == "coverage-native-host-transcript/3"
            && valid_uuid(&expected.stage_uuid)
            && matches!(expected.phase.as_str(), "references" | "answers")
            && record.stage_uuid == expected.stage_uuid
            && record.phase == expected.phase
            && record.packet_id == expected.packet_id
            && record.packet_sha256 == digest(packet)
            && record.packet_byte_count == packet.len()
            && !expected.model.is_empty()
            && record.model == expected.model
            && !expected.cli_version.is_empty()
            && valid_tool_policy(&expected.tool_policy)
            && is_sha256(&expected.cli_executable_sha256)
            && is_sha256(&expected.model_catalog_response_sha256)
            && expected
                .model_catalog_row_sha256
                .as_deref()
                .is_none_or(is_sha256)
            && record.cli_version == expected.cli_version
            && record.cli_executable_sha256 == expected.cli_executable_sha256
            && record.model_catalog_row_sha256 == expected.model_catalog_row_sha256
            && record.model_catalog_response_sha256 == expected.model_catalog_response_sha256
            && record.tool_policy == expected.tool_policy,
        "host transcript invocation binding mismatch",
    )?;
    let mut client = Vec::new();
    let mut responses = BTreeMap::new();
    let mut notifications = Vec::new();
    for (at, event) in record.events.iter().enumerate() {
        let message = &event.message;
        require(
            message.is_object()
                && message
                    .get("jsonrpc")
                    .is_none_or(|version| version == "2.0"),
            "host event is not a JSON-RPC object",
        )?;
        match event.direction {
            Direction::Client => client.push((at, message)),
            Direction::Server if message.get("id").is_some() => {
                require(
                    message.get("method").is_none()
                        && message.get("error").is_none()
                        && message["result"].is_object(),
                    "host request failed or invalid",
                )?;
                let key = message["id"].as_u64().ok_or("host response ID invalid")?;
                require(
                    responses.insert(key, (at, &message["result"])).is_none(),
                    "duplicate host response",
                )?;
            }
            Direction::Server => {
                require(
                    message["method"].is_string() && message["method"] != "model/rerouted",
                    "host reroute or malformed notification",
                )?;
                notifications.push((at, message));
            }
        }
    }
    let [
        (init_at, init),
        (ack_at, ack),
        (thread_at, thread),
        (turn_at, turn),
    ] = client.as_slice()
    else {
        return Err("host client request inventory invalid".into());
    };
    require(
        init["method"] == "initialize"
            && init["id"] == 1
            && init["params"]
                == json!({"clientInfo":{"name":"coverage-native-grader","version":"1"},
            "capabilities":{"experimentalApi":true}})
            && **ack == json!({"jsonrpc":"2.0","method":"initialized","params":{}})
            && thread["method"] == "thread/start"
            && thread["id"] == 2
            && turn["method"] == "turn/start"
            && turn["id"] == 3,
        "host client request sequence invalid",
    )?;
    let thread_policy = &thread["params"];
    require(
        exact_fields(
            thread_policy,
            &[
                "model",
                "allowProviderModelFallback",
                "approvalPolicy",
                "sandbox",
                "ephemeral",
                "environments",
                "dynamicTools",
                "cwd",
            ],
        ) && thread_policy["model"] == expected.model
            && thread_policy["allowProviderModelFallback"] == false
            && thread_policy["approvalPolicy"] == "never"
            && thread_policy["sandbox"] == "read-only"
            && thread_policy["ephemeral"] == true
            && thread_policy["environments"] == json!([])
            && thread_policy["dynamicTools"] == json!([])
            && thread_policy["cwd"]
                .as_str()
                .is_some_and(|cwd| cwd.starts_with('/')),
        "host thread policy invalid",
    )?;
    require(
        responses.keys().copied().eq([1, 2, 3]),
        "host response inventory invalid",
    )?;
    let (init_response, _) = responses[&1];
    let (thread_response, thread_result) = responses[&2];
    let (turn_response, turn_result) = responses[&3];
    require(
        *init_at < init_response
            && init_response < *ack_at
            && *ack_at < *thread_at
            && *thread_at < thread_response
            && thread_response < *turn_at
            && *turn_at < turn_response,
        "host request and response ordering invalid",
    )?;
    let thread_id = id(&thread_result["thread"]["id"])?;
    let provider = id(&thread_result["modelProvider"])?;
    let turn_id = id(&turn_result["turn"]["id"])?;
    require(
        thread_result["model"] == expected.model && valid_uuid(turn_id),
        "host model or turn invalid",
    )?;
    let packet_text = std::str::from_utf8(packet).map_err(|_| "host packet is not UTF-8")?;
    let input = json!([{"type": "text", "text": packet_text}]);
    require(
        turn["params"]
            == json!({"threadId":thread_id,"model":expected.model,
        "input":input,"outputSchema":expected.output_schema}),
        "host turn request differs from frozen input",
    )?;
    let (started, start) = one(&notifications, "turn/started")?;
    let (completed, complete) = one(&notifications, "turn/completed")?;
    let completion = &complete["params"]["turn"];
    require(
        *turn_at < started
            && started < completed
            && turn_response < completed
            && start["params"]["threadId"] == thread_id
            && start["params"]["turn"]["id"] == turn_id
            && complete["params"]["threadId"] == thread_id
            && completion["id"] == turn_id
            && completion["status"] == "completed",
        "host turn terminal chain invalid",
    )?;
    let text = verify_items(
        &notifications,
        thread_id,
        turn_id,
        started,
        completed,
        completion,
        &input,
    )?;
    require(
        text.as_bytes() == response,
        "host response bytes differ from transcript",
    )?;
    super::assessment_schema::verify(&decode(response)?, &packet_document["output_schema"])?;

    Ok(
        json!({"schema":"slopsearx-o08-host-transcript-verification/1",
        "stage_uuid":expected.stage_uuid,"phase":expected.phase,"packet_id":expected.packet_id,
        "host_thread_id":thread_id,"host_turn_id":turn_id,"host_reported_provider":provider,
        "packet_sha256":record.packet_sha256,"transcript_sha256":digest(raw),"response_sha256":digest(response)}),
    )
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::evaluation::canonical;

    pub(in crate::evaluation) fn fixture() -> (Expected, Vec<u8>, Vec<u8>, Value) {
        let stage = "00000000-0000-0000-0000-000000000001";
        let turn = "00000000-0000-0000-0000-000000000002";
        let thread = "fixture-thread";
        let model = "gpt-6.1-sol";
        let packet_id = &digest(b"fixture-packet");
        let schema = json!({"type":"object","additionalProperties":false});
        let policy = json!({"schema":"coverage-native-tool-policy/1","dynamic_tools":[],
            "disabled_features":[
                "apps","browser_use","browser_use_external","browser_use_full_cdp_access","code_mode",
                "code_mode_host","computer_use","goals","hooks","image_generation","in_app_browser","memories",
                "multi_agent","plugins","remote_plugin","shell_snapshot","shell_tool","skill_mcp_dependency_install",
                "skill_search","tool_call_mcp_elicitation","tool_suggest","unified_exec","workspace_dependencies"
            ],"disabled_mcp_server_ids":[],
            "config_tool_controls":{"web_search":"disabled","tools.view_image":false}});
        let packet = canonical(&json!({"schema":"coverage-assessment-model-packet/1",
            "packet_id":packet_id,"task_id":"D1","assessor_id":"R1","role":"source","model_input":{"model_call_required":true},"output_schema":schema}))
        .unwrap();
        let response = b"{ }".to_vec();
        let input = json!([{"type":"text","text":std::str::from_utf8(&packet).unwrap()}]);
        let user = json!({"id":"u","type":"userMessage","content":input});
        let assistant = json!({"id":"a","type":"agentMessage","text":"{ }"});
        let client = |message| json!({"direction":"client","message":message});
        let server = |message| json!({"direction":"server","message":message});
        let result = |id, result| server(json!({"id":id,"result":result}));
        let event = |method, params| server(json!({"method":method,"params":params}));
        let transcript = json!({
            "schema":"coverage-native-host-transcript/3","stage_uuid":stage,"phase":"references",
            "packet_id":packet_id,"packet_sha256":digest(&packet),"packet_byte_count":packet.len(),
            "model":model,"model_catalog_row_sha256":null,"model_catalog_response_sha256":"1".repeat(64),
            "cli_executable_sha256":"2".repeat(64),"cli_version":"fake","tool_policy":policy,
            "events":[
                client(json!({"id":1,"method":"initialize","params":{
                    "clientInfo":{"name":"coverage-native-grader","version":"1"},
                    "capabilities":{"experimentalApi":true}}})),
                result(1,json!({})),
                client(json!({"jsonrpc":"2.0","method":"initialized","params":{}})),
                client(json!({"id":2,"method":"thread/start","params":{
                    "model":model,"allowProviderModelFallback":false,"approvalPolicy":"never",
                    "sandbox":"read-only","ephemeral":true,"environments":[],"dynamicTools":[],"cwd":"/fixture"}})),
                result(2,json!({"thread":{"id":thread},"model":model,"modelProvider":"synthetic-host"})),
                client(json!({"id":3,"method":"turn/start","params":{
                    "threadId":thread,"model":model,"input":input,"outputSchema":schema}})),
                result(3,json!({"turn":{"id":turn}})),
                event("turn/started",json!({"threadId":thread,"turn":{"id":turn}})),
                event("item/started",json!({"threadId":thread,"turnId":turn,"startedAtMs":1,"item":user})),
                event("item/completed",json!({"threadId":thread,"turnId":turn,"completedAtMs":2,"item":user})),
                event("item/started",json!({"threadId":thread,"turnId":turn,"startedAtMs":3,"item":assistant})),
                event("item/completed",json!({"threadId":thread,"turnId":turn,"completedAtMs":4,"item":assistant})),
                event("turn/completed",json!({"threadId":thread,"turn":{
                    "id":turn,"status":"completed","items":[user,assistant]}}))
            ]
        });
        let expected = Expected {
            stage_uuid: stage.into(),
            phase: "references".into(),
            packet_id: packet_id.to_owned(),
            model: model.into(),
            model_catalog_row_sha256: None,
            model_catalog_response_sha256: "1".repeat(64),
            tool_policy: policy,
            cli_executable_sha256: "2".repeat(64),
            cli_version: "fake".into(),
            output_schema: schema,
        };
        (expected, packet, response, transcript)
    }

    #[test]
    fn binds_exact_packet_and_response_bytes() {
        let (expected, packet, response, record) = fixture();
        let raw = canonical(&record).unwrap();
        let verified = verify(&raw, &packet, &response, &expected).unwrap();
        assert_eq!(verified["response_sha256"], digest(&response));
        assert!(verify(&raw, &packet, b"{}", &expected).is_err());
        let mut noncanonical_packet = packet.clone();
        noncanonical_packet.insert(1, b' ');
        assert!(verify(&raw, &noncanonical_packet, &response, &expected).is_err());
    }

    #[test]
    fn refuses_transcript_with_response_outside_packet_schema() {
        let (expected, packet, _, mut record) = fixture();
        let text = r#"{"unexpected":true}"#;
        record["events"][11]["message"]["params"]["item"]["text"] = json!(text);
        record["events"][12]["message"]["params"]["turn"]["items"][1]["text"] = json!(text);
        assert!(
            verify(
                &canonical(&record).unwrap(),
                &packet,
                text.as_bytes(),
                &expected
            )
            .is_err()
        );
    }

    #[test]
    fn refuses_no_call_interruption_duplicates_and_tampering() {
        let (expected, packet, response, record) = fixture();
        for changes in [
            json!([]),
            json!([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]),
            json!([0, 1, 2, 3, 4, 5, 6, 7, 8, 8, 9, 10, 11, 12]),
            json!([0, 1, 2, 3, 4, 5, 6, 7, 9, 8, 10, 11, 12]),
        ] {
            let mut modified = record.clone();
            modified["events"] = Value::Array(
                changes
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|index| record["events"][index.as_u64().unwrap() as usize].clone())
                    .collect(),
            );
            assert!(
                verify(
                    &canonical(&modified).unwrap(),
                    &packet,
                    &response,
                    &expected
                )
                .is_err()
            );
        }
        let mut modified = record;
        modified["events"][5]["message"]["params"]["outputSchema"] = json!({});
        assert!(
            verify(
                &canonical(&modified).unwrap(),
                &packet,
                &response,
                &expected
            )
            .is_err()
        );
    }
}
