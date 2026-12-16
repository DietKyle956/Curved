//! Binary-level contract for the streamable HTTP MCP endpoint at `/mcp`.
//!
//! Drives the real `curved serve` child over loopback, proving the
//! agent-bearer gate, exact route matching, the initialize/tools flow, the
//! twelve-tool surface, and per-request token identity across one MCP session.

mod http_support;

use http_support::*;
use serde_json::{Value, json};

fn mcp_request(
    server: &Server,
    method: &str,
    token: Option<&str>,
    session: Option<&str>,
    payload: Option<&Value>,
) -> HttpResponse {
    let authorization = token.map(bearer);
    let body = payload.map(|value| serde_json::to_vec(value).expect("serialize JSON"));
    let mut headers = vec![
        ("Content-Type", "application/json"),
        ("Accept", "application/json, text/event-stream"),
    ];
    if let Some(value) = authorization.as_deref() {
        headers.push(("Authorization", value));
    }
    if let Some(value) = session {
        headers.push(("Mcp-Session-Id", value));
    }
    server.request(method, "/mcp", &headers, body.as_deref())
}

fn parse_mcp(response: &HttpResponse) -> Value {
    let content_type = response.header("content-type").unwrap_or("");
    if !content_type.contains("text/event-stream") {
        return serde_json::from_str(&response.body)
            .unwrap_or_else(|error| panic!("MCP JSON response ({error}): {:?}", response.body));
    }
    for block in response.body.split("\n\n") {
        let data = block
            .lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .map(|line| line.strip_prefix(' ').unwrap_or(line))
            .collect::<Vec<_>>()
            .join("\n");
        if data.is_empty() {
            continue;
        }
        if let Ok(value) = serde_json::from_str::<Value>(&data) {
            return value;
        }
    }
    panic!(
        "MCP SSE response had no JSON data frame: {:?}",
        response.body
    );
}

fn initialize(server: &Server, token: &str) -> (String, Value) {
    let payload = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": { "name": "curved-test", "version": "1.0" }
        }
    });
    let response = mcp_request(server, "POST", Some(token), None, Some(&payload));
    assert_eq!(
        response.status, 200,
        "initialize failed: {:?}",
        response.body
    );
    let session = response
        .header("mcp-session-id")
        .expect("initialize returns Mcp-Session-Id")
        .to_owned();
    let value = parse_mcp(&response);
    assert_eq!(value["jsonrpc"], "2.0");
    assert_eq!(value["id"], 1);
    assert_eq!(
        value["result"]["serverInfo"]["name"], "curved",
        "unexpected initialize result: {value}"
    );

    let notification = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
    let response = mcp_request(
        server,
        "POST",
        Some(token),
        Some(&session),
        Some(&notification),
    );
    assert!(
        matches!(response.status, 200 | 202 | 204),
        "notifications/initialized returned {}: {:?}",
        response.status,
        response.body
    );
    (session, value)
}

fn rpc_call(
    server: &Server,
    token: &str,
    session: &str,
    id: u64,
    method: &str,
    params: Value,
) -> Value {
    let payload = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params,
    });
    let response = mcp_request(server, "POST", Some(token), Some(session), Some(&payload));
    assert_eq!(response.status, 200, "{method} failed: {:?}", response.body);
    let value = parse_mcp(&response);
    assert_eq!(value["jsonrpc"], "2.0", "unexpected envelope: {value}");
    assert_eq!(value["id"], id, "unexpected envelope: {value}");
    assert!(
        value.get("error").is_none(),
        "{method} returned a JSON-RPC error: {value}"
    );
    value["result"].clone()
}

fn call_tool(
    server: &Server,
    token: &str,
    session: &str,
    id: u64,
    name: &str,
    arguments: Value,
) -> Value {
    let result = rpc_call(
        server,
        token,
        session,
        id,
        "tools/call",
        json!({ "name": name, "arguments": arguments }),
    );
    assert_ne!(
        result["isError"], true,
        "tool {name} returned an error result: {result}"
    );
    let text = result["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("tool {name} returned no text block: {result}"));
    serde_json::from_str(text)
        .unwrap_or_else(|error| panic!("tool {name} text was not JSON ({error}): {text:?}"))
}

#[tokio::test]
async fn mcp_http_requires_agent_bearer_and_serves_tools_with_per_request_identity() {
    let db = fresh_db("http_mcp").await;
    let alice = db.seed_agent("alice").await.expect("seed alice");
    let bob = db.seed_agent("bob").await.expect("seed bob");
    db.seed_project("TAC", "Tactics").await.expect("seed TAC");
    db.seed_issue("TAC", 1, "First").await.expect("seed TAC-1");
    db.seed_issue("TAC", 2, "Second").await.expect("seed TAC-2");
    let server = Server::start(&db);

    let initialize_payload = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": { "name": "unauth", "version": "1.0" }
        }
    });

    let missing = mcp_request(&server, "POST", None, None, Some(&initialize_payload));
    assert_json(&missing, 401, &not_authenticated("authentication required"));

    let ui = mcp_request(
        &server,
        "POST",
        Some(UI_TOKEN),
        None,
        Some(&initialize_payload),
    );
    assert_json(&ui, 403, &forbidden("this action is restricted to agents"));

    let unknown = mcp_request(
        &server,
        "POST",
        Some("crv_unknown"),
        None,
        Some(&initialize_payload),
    );
    assert_eq!(unknown.status, 401);
    let unknown_body: Value = serde_json::from_str(&unknown.body).expect("auth error is JSON");
    assert_eq!(unknown_body["error"]["code"], "not_authenticated");

    let get_missing = mcp_request(&server, "GET", None, None, None);
    assert_json(
        &get_missing,
        401,
        &not_authenticated("authentication required"),
    );

    let slash = server.request(
        "POST",
        "/mcp/",
        &[
            ("Content-Type", "application/json"),
            ("Authorization", &bearer(&alice)),
        ],
        Some(&serde_json::to_vec(&initialize_payload).unwrap()),
    );
    assert_eq!(
        slash.status, 404,
        "only exact /mcp is mounted, got {:?}",
        slash.body
    );
    assert_json(&slash, 404, &route_not_found());

    let (session, _) = initialize(&server, &alice);

    let tools = rpc_call(&server, &alice, &session, 2, "tools/list", json!({}));
    let names: Vec<&str> = tools["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .map(|tool| tool["name"].as_str().expect("tool name"))
        .collect();
    assert_eq!(
        names.join(", "),
        "add_relation, claim_next, comment, create_feature, create_issue, get_issue, \
         list_features, list_ready, mark_blocked, release_claim, remove_relation, \
         submit_for_review"
    );

    let ready = call_tool(
        &server,
        &alice,
        &session,
        3,
        "list_ready",
        json!({ "project": "TAC" }),
    );
    let keys: Vec<&str> = ready["ready"]
        .as_array()
        .expect("ready array")
        .iter()
        .map(|issue| issue["key"].as_str().expect("issue key"))
        .collect();
    assert_eq!(keys, ["TAC-1", "TAC-2"]);
    assert_eq!(ready["busy"], json!([]));

    // The session was initialized with alice's token, but each tool call uses
    // the bearer on that request: bob's call claims as bob.
    let claimed = call_tool(
        &server,
        &bob,
        &session,
        4,
        "claim_next",
        json!({ "project": "TAC" }),
    );
    assert_eq!(claimed["issue"]["key"], "TAC-1");
    assert_eq!(claimed["issue"]["claimedBy"], "bob");

    let alice_ready = call_tool(
        &server,
        &alice,
        &session,
        5,
        "list_ready",
        json!({ "project": "TAC" }),
    );
    assert_eq!(alice_ready["busy"], json!([]));
    assert_eq!(alice_ready["ready"][0]["key"], "TAC-2");

    let bob_ready = call_tool(
        &server,
        &bob,
        &session,
        6,
        "list_ready",
        json!({ "project": "TAC" }),
    );
    assert_eq!(bob_ready["busy"], json!(["TAC-1"]));
    assert_eq!(bob_ready["ready"][0]["key"], "TAC-2");

    let deleted = mcp_request(&server, "DELETE", Some(&alice), Some(&session), None);
    assert!(
        (200..300).contains(&deleted.status),
        "DELETE /mcp failed with {}: {:?}",
        deleted.status,
        deleted.body
    );

    drop(server);
    db.drop().await.expect("drop test database");
}
