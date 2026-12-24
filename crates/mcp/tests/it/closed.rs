use mcp::{Access, Kind};
use serde_json::json;

use crate::support::{Agent, App, allowed, host};

#[tokio::test]
async fn cap_agents__closed_an_agent_goes_on_once_the_application_is_open() {
    let mut app = App::open().await;
    let (_, key) = app.host.add("Agent", Access::default()).await.unwrap();
    app.wait_for_socket().await;
    let mut agent = Agent::start(Some(app.socket()), Some(key.text().to_owned()));
    agent.get("list_people", json!({})).await;

    app.host.end().await;
    assert!(!app.socket().exists());
    let why = agent.fail("list_people", json!({})).await;
    assert!(why.contains("Shrike is not open"), "{why}");
    // It can still say which tools there would be.
    assert!(agent.tools().await.len() > 20);

    app.host = host(&app.backend);
    app.host.load().await.unwrap();
    app.host.listen(app.socket()).unwrap();
    app.wait_for_socket().await;
    agent.get("list_people", json!({})).await;
    // Those it was told about while nobody knew what it may do were too many.
    assert!(!agent.tools().await.contains(&"create_tasks".to_owned()));
}

#[tokio::test]
async fn cap_agents__closed_an_agent_can_start_first() {
    let dir = tempfile::tempdir().unwrap();
    let mut agent = Agent::start(Some(dir.path().join("none")), Some("shrike_1".to_owned()));
    agent
        .send(&json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": { "protocolVersion": "2025-06-18", "capabilities": {},
                        "clientInfo": { "name": "x", "version": "1" } } }))
        .await;
    let greeting = agent.hear().await;
    assert_eq!(greeting["result"]["protocolVersion"], "2025-06-18");
    agent.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })).await;
    agent.send(&json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" })).await;
    assert_eq!(agent.hear().await["id"], 2);
    assert!(agent.fail("get_status", json!({})).await.contains("open Shrike"));
}

fn listen_to_tools() -> serde_json::Value {
    json!({ "notifications": { "toolsListChanged": true } })
}

#[tokio::test]
async fn an_agent_hears_when_the_user_changes_what_it_may_do() {
    let app = App::open().await;
    let (mut agent, id) = app.add("Agent", Access::default()).await;
    let listen = agent.ask("subscriptions/listen", listen_to_tools()).await;
    let told = agent.hear().await;
    assert_eq!(told["method"], "notifications/subscriptions/acknowledged");
    assert!(!agent.tools().await.contains(&"create_tasks".to_owned()));

    let access = allowed(&[Kind::Create]);
    app.host.change(id, |client| client.access = access).await.unwrap();
    let told = agent.hear().await;
    assert_eq!(told["method"], "notifications/tools/list_changed");
    let about = &told["params"]["_meta"]["io.modelcontextprotocol/subscriptionId"];
    assert_eq!(*about, json!(listen));
    assert!(agent.tools().await.contains(&"create_tasks".to_owned()));
    // Another name is no other tool, and neither is the time it was here last.
    app.host.change(id, |client| client.name = "Other".to_owned()).await.unwrap();
    agent.get("get_status", json!({})).await;
    assert_eq!(agent.notes, Vec::<serde_json::Value>::new());
}

#[tokio::test]
async fn what_was_sent_at_once_is_answered_before_the_end() {
    let app = App::open().await;
    let (_, key) = app.host.add("Agent", Access::default()).await.unwrap();
    app.wait_for_socket().await;
    let input = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{}}\n\
                 {\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\
                 \"params\":{\"name\":\"get_status\"}}\n";
    let mut output = Vec::new();
    let key = Some(key.text().to_owned());
    mcp::bridge::serve(Some(app.socket()), key, input.as_bytes(), &mut output).await.unwrap();
    let output = String::from_utf8(output).unwrap();
    assert_eq!(output.lines().count(), 2, "{output}");
    assert!(output.contains("Ravi"), "{output}");
}

#[tokio::test]
async fn an_agent_that_waits_hears_of_other_tools_after_a_restart() {
    let mut app = App::open().await;
    let (mut agent, id) = app.add("Agent", Access::default()).await;
    agent.ask("subscriptions/listen", listen_to_tools()).await;
    agent.hear().await;
    agent.tools().await;
    app.host.end().await;
    app.host = host(&app.backend);
    app.host.load().await.unwrap();
    app.host.change(id, |client| client.access = allowed(&[Kind::Create])).await.unwrap();
    app.host.listen(app.socket()).unwrap();
    // It asks for nothing meanwhile.
    assert_eq!(agent.hear().await["method"], "notifications/tools/list_changed");
    assert!(agent.tools().await.contains(&"create_tasks".to_owned()));
    // One that is paused can still use a tool, to hear why nothing works.
    app.host.change(id, |client| client.is_paused = true).await.unwrap();
    let (_other, _) = app.add("Other", Access::default()).await;
    assert!(agent.tools().await.len() > 20);
    assert!(agent.fail("get_status", json!({})).await.contains("paused"));
}

#[tokio::test]
async fn a_message_that_is_no_text_does_not_end_the_program() {
    let input: &[u8] = b"\xff\n{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}";
    let mut output = Vec::new();
    mcp::bridge::serve(None, None, input, &mut output).await.unwrap();
    let output = String::from_utf8(output).unwrap();
    assert!(output.contains("-32700"), "{output}");
    // The last line has no end, and is a message all the same.
    assert!(output.lines().last().unwrap().contains("\"id\":2"), "{output}");
}
