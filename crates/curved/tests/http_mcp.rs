//! Binary-level contract for the streamable HTTP MCP endpoint at `/mcp`.
//!
//! Drives the real `curved serve` child over loopback, proving the human-or-
//! agent bearer gate, exact route matching, the initialize/tools flow, the
//! twenty-four-tool surface, and per-request token identity across one MCP
//! session.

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

fn call_tool_result(
    server: &Server,
    token: &str,
    session: &str,
    id: u64,
    name: &str,
    arguments: Value,
) -> Value {
    rpc_call(
        server,
        token,
        session,
        id,
        "tools/call",
        json!({ "name": name, "arguments": arguments }),
    )
}

fn call_tool(
    server: &Server,
    token: &str,
    session: &str,
    id: u64,
    name: &str,
    arguments: Value,
) -> Value {
    let result = call_tool_result(server, token, session, id, name, arguments);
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

fn call_tool_error(
    server: &Server,
    token: &str,
    session: &str,
    id: u64,
    name: &str,
    arguments: Value,
) -> String {
    let result = call_tool_result(server, token, session, id, name, arguments);
    assert_eq!(
        result["isError"], true,
        "tool {name} was expected to fail but returned: {result}"
    );
    result["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("tool {name} returned no error text: {result}"))
        .to_owned()
}

#[tokio::test]
async fn mcp_http_accepts_human_or_agent_bearer_and_serves_tools_with_per_request_identity() {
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
    assert_eq!(
        unknown_body["error"]["message"], "agent token is not valid",
        "unexpected invalid-token body: {unknown_body}"
    );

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

    let (human_session, _) = initialize(&server, UI_TOKEN);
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
         submit_for_review, create_project, delete_project, get_me, get_project, \
         list_issues, list_projects, move_feature, move_issue, set_issue_labels, \
         unblock_issue, update_issue, update_project"
    );
    assert_eq!(names.len(), 24, "tools/list must return all 24 tools");

    // A UI bearer authenticates as the human operator: get_me has no name, the
    // human-only writes succeed, and agent-only tools are rejected.
    let human_me = call_tool(&server, UI_TOKEN, &human_session, 2, "get_me", json!({}));
    assert_eq!(human_me, json!({"actor": {"type": "human", "name": null}}));

    let created_project = call_tool(
        &server,
        UI_TOKEN,
        &human_session,
        3,
        "create_project",
        json!({ "key": "NEW", "name": "New Project" }),
    );
    assert_eq!(created_project["key"], "NEW");
    assert_eq!(created_project["name"], "New Project");
    assert_eq!(created_project["status"], "planned");
    assert_eq!(created_project["priority"], Value::Null);
    assert_eq!(created_project["progress"]["total"], 0);

    let updated_issue = call_tool(
        &server,
        UI_TOKEN,
        &human_session,
        4,
        "update_issue",
        json!({ "key": "TAC-1", "title": "First updated by human", "priority": 2 }),
    );
    assert_eq!(updated_issue["key"], "TAC-1");
    assert_eq!(updated_issue["title"], "First updated by human");
    assert_eq!(updated_issue["priority"], 2);
    assert_eq!(updated_issue["status"], "todo");

    let human_claim = call_tool_error(
        &server,
        UI_TOKEN,
        &human_session,
        5,
        "claim_next",
        json!({ "project": "TAC" }),
    );
    assert_eq!(
        human_claim,
        "forbidden_transition: this action is restricted to agents"
    );

    // The agent session still carries its own identity on every request:
    // get_me names the agent, human-only writes are rejected, and the shared
    // project and issue reads return the current payloads.
    let agent_me = call_tool(&server, &alice, &session, 7, "get_me", json!({}));
    assert_eq!(
        agent_me,
        json!({"actor": {"type": "agent", "name": "alice"}})
    );

    let agent_create_project = call_tool_error(
        &server,
        &alice,
        &session,
        8,
        "create_project",
        json!({ "key": "AGENT", "name": "Agent Project" }),
    );
    assert_eq!(
        agent_create_project,
        "forbidden_transition: this action is restricted to humans"
    );

    let agent_update_issue = call_tool_error(
        &server,
        &alice,
        &session,
        12,
        "update_issue",
        json!({ "key": "TAC-1", "parent": "TAC-2" }),
    );
    assert_eq!(
        agent_update_issue,
        "forbidden_transition: this action is restricted to humans"
    );

    let projects = call_tool(&server, &alice, &session, 9, "list_projects", json!({}));
    let project_keys: Vec<&str> = projects["projects"]
        .as_array()
        .expect("projects array")
        .iter()
        .map(|project| project["key"].as_str().expect("project key"))
        .collect();
    assert_eq!(project_keys, ["NEW", "TAC"]);
    assert_eq!(projects["projects"][0]["name"], "New Project");
    assert_eq!(projects["projects"][0]["progress"]["total"], 0);
    assert_eq!(projects["projects"][1]["name"], "Tactics");
    assert_eq!(projects["projects"][1]["progress"]["total"], 2);

    let project = call_tool(
        &server,
        &alice,
        &session,
        10,
        "get_project",
        json!({ "key": "TAC" }),
    );
    assert_eq!(project["project"]["key"], "TAC");
    assert_eq!(project["project"]["name"], "Tactics");
    assert_eq!(project["project"]["progress"]["total"], 2);
    assert_eq!(project["project"]["progress"]["done"], 0);
    assert_eq!(project["project"]["progress"]["byStatus"]["todo"], 2);

    let issues = call_tool(
        &server,
        &alice,
        &session,
        11,
        "list_issues",
        json!({ "project": "TAC" }),
    );
    let issue_keys: Vec<&str> = issues["issues"]
        .as_array()
        .expect("issues array")
        .iter()
        .map(|issue| issue["key"].as_str().expect("issue key"))
        .collect();
    assert_eq!(issue_keys, ["TAC-1", "TAC-2"]);
    assert_eq!(issues["issues"][0]["title"], "First updated by human");
    assert_eq!(issues["issues"][0]["status"], "todo");
    assert_eq!(issues["issues"][0]["parentKey"], Value::Null);
    assert_eq!(
        issues["issues"][0]["allowedTransitions"],
        json!(["in_progress"])
    );
    assert_eq!(issues["issues"][1]["title"], "Second");
    assert_eq!(issues["issues"][1]["status"], "todo");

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
