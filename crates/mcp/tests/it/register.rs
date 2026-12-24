use std::os::unix::fs::PermissionsExt;

use demo::DemoBackend;
use mcp::{Access, Loaded};
use model::Backend;
use serde_json::json;

use crate::support::{Agent, App, host, until};

#[tokio::test]
async fn cap_agents__register_nobody_comes_in_without_a_key() {
    let app = App::open().await;
    let (mut known, _) = app.add("Known", Access::default()).await;
    known.get("get_status", json!({})).await;

    for key in [None, Some(""), Some("shrike_0000"), Some("shrike_")] {
        let mut stranger = Agent::start(Some(app.socket()), key.map(str::to_owned));
        let why = stranger.fail("get_status", json!({})).await;
        assert!(why.contains("preferences of Shrike, under Agents"), "{why}");
        let why = stranger.fail("list_people", json!({})).await;
        assert!(!why.contains("Mara"), "{why}");
        // It gets the names of the tools, so that it can say what is wrong when it uses one.
        assert!(stranger.tools().await.contains(&"query_tasks".to_owned()));
    }
}

#[tokio::test]
async fn cap_agents__register_an_agent_that_was_removed_is_out_at_once() {
    let app = App::open().await;
    let (mut agent, id) = app.add("Agent", Access::default()).await;
    let (_other, _) = app.add("Other", Access::default()).await;
    agent.get("list_people", json!({})).await;

    app.host.remove(id).await.unwrap();
    let why = agent.fail("list_people", json!({})).await;
    assert!(why.contains("does not know this key"), "{why}");
}

#[tokio::test]
async fn cap_agents__register_a_new_key_ends_the_old_one() {
    let app = App::open().await;
    let (mut old, id) = app.add("Agent", Access::default()).await;
    old.get("list_people", json!({})).await;

    let key = app.host.renew(id).await.unwrap();
    assert!(old.fail("list_people", json!({})).await.contains("does not know this key"));
    let mut new = Agent::start(Some(app.socket()), Some(key.text().to_owned()));
    new.get("list_people", json!({})).await;
}

#[tokio::test]
async fn cap_agents__register_a_paused_agent_waits() {
    let app = App::open().await;
    let (mut agent, id) = app.add("Agent", Access::default()).await;
    let (_other, _) = app.add("Other", Access::default()).await;
    app.host.change(id, |client| client.is_paused = true).await.unwrap();
    assert!(agent.fail("list_people", json!({})).await.contains("paused"));
    app.host.change(id, |client| client.is_paused = false).await.unwrap();
    agent.get("list_people", json!({})).await;
}

#[tokio::test]
async fn cap_agents__register_the_key_itself_is_kept_nowhere() {
    let app = App::open().await;
    let (id, key) = app.host.add("Agent", Access::default()).await.unwrap();
    let kept = app.backend.load_local("agents/clients".to_owned()).await.unwrap().unwrap();
    assert!(kept.contains("Agent") && !kept.contains(key.text()));
    assert!(!format!("{:?} {:?}", app.host.clients(), key).contains(key.text()));

    // Another start of the application knows the agent.
    let again = host(&app.backend);
    assert_eq!(again.loaded(), Loaded::NotYet);
    again.load().await.unwrap();
    assert_eq!(again.clients()[0].id, id);
}

#[tokio::test]
async fn cap_agents__register_a_list_that_cannot_be_read_lets_nobody_in() {
    let backend = DemoBackend::new();
    backend.save_local("agents/clients".to_owned(), "{\"x\"".to_owned()).await.unwrap();
    let host = host(&backend);
    host.load().await.unwrap();
    assert_eq!(host.loaded(), Loaded::Unreadable);
    assert!(host.clients().is_empty());
    // It is kept until somebody begins a new one.
    let kept = backend.load_local("agents/clients".to_owned()).await.unwrap();
    assert_eq!(kept.as_deref(), Some("{\"x\""));
    host.add("New", Access::default()).await.unwrap();
    assert_eq!((host.loaded(), host.clients().len()), (Loaded::Yes, 1));
}

#[tokio::test]
async fn cap_agents__register_there_is_a_door_only_while_somebody_was_added() {
    let app = App::open().await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(!app.socket().exists());
    let (_agent, id) = app.add("Agent", Access::default()).await;
    let mode = |path: &std::path::Path| path.metadata().unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(app.socket().parent().unwrap()), 0o700);
    app.host.remove(id).await.unwrap();
    until(|| !app.socket().exists()).await;
}

#[tokio::test]
async fn an_agent_needs_a_name() {
    let app = App::open().await;
    assert!(app.host.add("  ", Access::default()).await.is_err());
    let early = host(&app.backend);
    assert!(early.add("Early", Access::default()).await.is_err());
}
