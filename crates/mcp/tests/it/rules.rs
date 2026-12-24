//! What an agent may change, and what the user is asked.

use std::time::Duration;

use demo::known::{folders, people, statuses, tasks};
use mcp::{Access, Kind, Rule};
use model::{Backend, Edit, TaskId};
use serde_json::{Value, json};

use crate::support::{App, allowed, free, until};

/// One call for each kind of change.
fn calls() -> Vec<(Kind, &'static str, Value)> {
    let id = tasks::BARE.0;
    let update = |part: Value| {
        let mut task = part;
        task["id"] = json!(id);
        json!({ "tasks": [task] })
    };
    vec![
        (Kind::Create, "create_tasks", json!({ "tasks": [{ "title": "New", "folder": 11 }] })),
        (Kind::Text, "update_tasks", update(json!({ "title": "Other" }))),
        (Kind::Text, "update_tasks", update(json!({ "description": "Other" }))),
        (Kind::Status, "update_tasks", update(json!({ "status": 4 }))),
        (Kind::Dates, "update_tasks", update(json!({ "due": "2027-03-01" }))),
        (Kind::People, "update_tasks", update(json!({ "assign": ["me"] }))),
        (Kind::Fields, "update_tasks", update(json!({ "importance": "high" }))),
        (Kind::Fields, "update_tasks", update(json!({ "fields": { "Budget": 12.5 } }))),
        (Kind::Places, "update_tasks", update(json!({ "add_to_folders": ["Harbor Drone"] }))),
        (Kind::Links, "change_links", json!({ "add": [{ "first": 101, "then": 111 }] })),
        (Kind::Comments, "add_comment", json!({ "task": id, "text": "Hello" })),
        (Kind::Files, "attach_file", json!({ "task": id, "path": "/etc/hostname" })),
        (Kind::Folders, "create_folder", json!({ "title": "New", "parent": "Platform" })),
        (Kind::Delete, "delete_tasks", json!({ "ids": [id] })),
        (Kind::Delete, "delete_folder", json!({ "folder": folders::EMPTY.0 })),
    ]
}

#[tokio::test]
async fn cap_agents__rules_each_kind_needs_its_own_permission() {
    for (kind, tool, arguments) in calls() {
        let app = App::open().await;
        let others: Vec<Kind> = Kind::ALL.into_iter().filter(|other| *other != kind).collect();
        let before = app.detail(tasks::BARE).await;
        let folders = app.backend.catalog().folders.len();
        let mut agent = app.agent(allowed(&others)).await;
        let why = agent.fail(tool, arguments.clone()).await;
        assert!(why.contains("not allow"), "{kind:?}: {why}");
        assert_eq!(app.detail(tasks::BARE).await, before, "{kind:?}");
        assert_eq!(app.backend.catalog().folders.len(), folders);
        assert!(app.host.changes().is_empty());

        // With it, and with nothing else, it works.
        let mut agent = app.agent(allowed(&[kind])).await;
        let done = agent.get(tool, arguments).await;
        assert!(done["change"].is_number(), "{kind:?}: {done}");
    }
}

#[tokio::test]
async fn cap_agents__rules_an_agent_that_only_reads_has_no_tools_for_changes() {
    let app = App::open().await;
    let mut agent = app.agent(Access::default()).await;
    let tools = agent.tools().await;
    for (_, tool, arguments) in calls() {
        assert!(!tools.iter().any(|name| name == tool), "{tool}");
        agent.fail(tool, arguments).await;
    }
    assert!(!tools.contains(&"undo_change".to_owned()));
}

#[tokio::test]
async fn cap_agents__rules_to_mention_somebody_is_a_kind_of_its_own() {
    let app = App::open().await;
    let mention = demo::mention(people::MARA, "Mara");
    let no_mentions: Vec<Kind> =
        Kind::ALL.into_iter().filter(|kind| *kind != Kind::Mentions).collect();
    let mut agent = app.agent(allowed(&no_mentions)).await;
    let id = tasks::BARE.0;
    for (tool, arguments) in [
        ("add_comment", json!({ "task": id, "text": "Look", "mention": ["Mara Lindqvist"] })),
        ("add_comment", json!({ "task": id, "text": mention })),
        ("update_tasks", json!({ "tasks": [{ "id": id, "description": mention }] })),
        ("update_tasks", json!({ "tasks": [{ "id": id, "append_to_description": mention }] })),
        (
            "create_tasks",
            json!({ "tasks": [{ "title": "x", "folder": 11, "description": mention }] }),
        ),
    ] {
        agent.fail(tool, arguments).await;
    }
    assert!(app.host.changes().is_empty());
}

#[tokio::test]
async fn cap_agents__rules_a_new_task_for_somebody_needs_both_permissions() {
    let app = App::open().await;
    let mut agent = app.agent(allowed(&[Kind::Create])).await;
    let new = |who: Value| json!({ "tasks": [{ "title": "x", "folder": 11, "assignees": who }] });
    agent.fail("create_tasks", new(json!([people::MARA.0]))).await;
    agent.get("create_tasks", new(json!(["me"]))).await;
}

#[tokio::test]
async fn cap_agents__rules_changes_stay_in_the_chosen_folders() {
    let app = App::open().await;
    let access = Access { change_folders: Some(vec![folders::HARBOR_DRONE]), ..free() };
    let mut agent = app.agent(access).await;
    let (inside, outside) = (tasks::AIRFRAME.0, tasks::BARE.0);
    // It sees both.
    assert_eq!(
        agent.get("get_tasks", json!({ "ids": [inside, outside] })).await["not_found"],
        Value::Null
    );
    let rename = |id: i64| json!({ "tasks": [{ "id": id, "title": "x" }] });
    agent.get("update_tasks", rename(inside)).await;
    for (tool, arguments) in [
        ("update_tasks", rename(outside)),
        // Neither half of it happens.
        (
            "update_tasks",
            json!({ "tasks": [{ "id": inside, "title": "y" },
                                            { "id": outside, "title": "y" }] }),
        ),
        ("delete_tasks", json!({ "ids": [outside] })),
        ("update_tasks", json!({ "tasks": [{ "id": inside, "add_to_folders": ["Archive"] }] })),
        ("update_tasks", json!({ "tasks": [{ "id": inside, "add_parents": [outside] }] })),
        ("change_links", json!({ "add": [{ "first": inside, "then": outside }] })),
        ("create_tasks", json!({ "tasks": [{ "title": "x", "folder": "Archive" }] })),
        ("create_folder", json!({ "title": "x", "parent": "Archive" })),
        ("restore_tasks", json!({ "ids": [outside] })),
    ] {
        let why = agent.fail(tool, arguments).await;
        assert!(why.contains("does not let you") || why.contains("not deleted"), "{why}");
    }
    assert_eq!(app.detail(tasks::AIRFRAME).await.task.title, "x");
    assert_eq!(app.host.changes().len(), 1);
}

#[tokio::test]
async fn cap_agents__rules_only_tasks_of_the_user() {
    let app = App::open().await;
    let mut agent = app.agent(Access { change_only_mine: true, ..free() }).await;
    let rename = |id: i64| json!({ "tasks": [{ "id": id, "title": "x" }] });
    agent.get("update_tasks", rename(tasks::DUE_TODAY.0)).await;
    agent.fail("update_tasks", rename(tasks::BARE.0)).await;
    let new = json!({ "tasks": [{ "title": "x", "folder": 11 }] });
    assert!(agent.fail("create_tasks", new).await.contains("assigned to them"));
    // It could otherwise make any task one that it may change.
    let take = json!({ "tasks": [{ "id": tasks::BARE.0, "assign": ["me"] }] });
    agent.fail("update_tasks", take).await;
}

#[tokio::test]
async fn cap_agents__rules_what_is_below_a_task_is_not_deleted_with_it() {
    let app = App::open().await;
    let mut agent = app.agent(Access { change_only_mine: true, ..free() }).await;
    let edit = Edit::AddAssignee(tasks::AIRFRAME, people::RAVI);
    app.backend.submit(model::EditBatch::one("Assign", edit)).await.unwrap();
    let below = app.detail(tasks::AIRFRAME).await.subtasks;
    assert!(below.iter().any(|task| !task.assignees.contains(&people::RAVI)));
    agent.fail("delete_tasks", json!({ "ids": [tasks::AIRFRAME.0] })).await;
}

#[tokio::test]
async fn cap_agents__brake_an_agent_stops_at_the_limit() {
    let app = App::open().await;
    let mut agent = app.agent(Access { per_hour: Some(3), ..free() }).await;
    let rename = |ids: &[TaskId]| {
        let tasks: Vec<Value> =
            ids.iter().map(|id| json!({ "id": id.0, "title": format!("x{}", id.0) })).collect();
        json!({ "tasks": tasks })
    };
    agent.get("update_tasks", rename(&[tasks::BARE, tasks::AIRFRAME])).await;
    let status = agent.get("get_status", json!({})).await;
    assert_eq!(status["changes_left_this_hour"], 1);
    let why = agent.fail("update_tasks", rename(&[tasks::OVERDUE, tasks::DUE_TODAY])).await;
    assert!(why.contains("1 are left"), "{why}");
    agent.get("update_tasks", rename(&[tasks::OVERDUE])).await;
    agent.fail("update_tasks", rename(&[tasks::DUE_TODAY])).await;
    // To take back what it did is no way to get more.
    let last = app.host.changes()[0].id;
    agent.get("undo_change", json!({ "change": last })).await;
    agent.fail("update_tasks", rename(&[tasks::DUE_TODAY])).await;
}

#[tokio::test]
async fn cap_agents__ask_nothing_happens_before_the_user_agrees() {
    let app = App::open().await;
    let mut agent = app.agent(Access::asking()).await;
    let review = json!({ "tasks": [{ "id": tasks::AIRFRAME.0, "status": "In Review" }] });
    let before = app.detail(tasks::AIRFRAME).await;
    let call = agent.start_call("update_tasks", review.clone()).await;
    let question = app.question().await;
    assert_eq!(question.by, "Agent");
    assert!(question.label.starts_with("Change the status of “"), "{}", question.label);
    assert!(question.details[0].ends_with("→ In Review"), "{:?}", question.details);
    assert_eq!(app.detail(tasks::AIRFRAME).await, before);
    // It can go on with other things meanwhile.
    agent.get("list_people", json!({})).await;

    question.answer(true);
    let done = agent.result(call).await.unwrap();
    assert_eq!(done["tasks_now"][0]["status"], "In Review");
    assert_eq!(app.detail(tasks::AIRFRAME).await.task.status, statuses::IN_REVIEW);
    question.over().await;
}

#[tokio::test]
async fn cap_agents__ask_a_question_that_is_closed_means_no() {
    let app = App::open().await;
    let mut agent = app.agent(Access::asking()).await;
    for is_closed in [true, false] {
        let call = agent.start_call("delete_tasks", json!({ "ids": [tasks::BARE.0] })).await;
        let question = app.question().await;
        if !is_closed {
            question.answer(false);
        }
        drop(question);
        let why = agent.result(call).await.unwrap_err();
        assert!(why.contains("said no"), "{why}");
        app.detail(tasks::BARE).await;
    }
}

#[tokio::test]
async fn cap_agents__ask_a_call_that_is_given_up_takes_its_question_away() {
    let app = App::open().await;
    let mut agent = app.agent(Access::asking()).await;
    let delete = json!({ "ids": [tasks::BARE.0] });
    let call = agent.start_call("delete_tasks", delete.clone()).await;
    let question = app.question().await;
    agent
        .send(&json!({ "jsonrpc": "2.0", "method": "notifications/cancelled",
                       "params": { "requestId": call } }))
        .await;
    question.over().await;
    question.answer(true);

    // The same when the agent ends.
    agent.start_call("delete_tasks", delete).await;
    let question = app.question().await;
    drop(agent);
    question.over().await;
    question.answer(true);
    tokio::time::sleep(Duration::from_millis(50)).await;
    app.detail(tasks::BARE).await;
    assert!(app.host.changes().is_empty());
}

#[tokio::test]
async fn cap_agents__ask_only_what_the_user_has_seen_is_done() {
    let app = App::open().await;
    let mut agent = app.agent(Access::asking()).await;
    let end = json!({ "tasks": [{ "id": tasks::AIRFRAME.0, "duration": "10d" }] });
    let call = agent.start_call("update_tasks", end).await;
    let question = app.question().await;
    let schedule =
        app.backend.catalog().calendar.move_by(app.detail(tasks::AIRFRAME).await.task.schedule, 3);
    app.backend.colleague(people::MARA, &Edit::SetSchedule(tasks::AIRFRAME, schedule)).unwrap();
    question.answer(true);
    let why = agent.result(call).await.unwrap_err();
    assert!(why.contains("changed while the user was asked"), "{why}");
    assert_eq!(app.detail(tasks::AIRFRAME).await.task.schedule, schedule);
}

#[tokio::test]
async fn cap_agents__ask_an_agent_that_was_removed_gets_no_yes() {
    let app = App::open().await;
    let (mut agent, id) = app.add("Agent", Access::asking()).await;
    let call = agent.start_call("delete_tasks", json!({ "ids": [tasks::BARE.0] })).await;
    let question = app.question().await;
    app.host.remove(id).await.unwrap();
    question.answer(true);
    until(|| question_is_over(&question)).await;
    // The answer may not even arrive, because the door is closed with the last agent.
    let _why = tokio::time::timeout(Duration::from_millis(200), agent.result(call)).await;
    app.detail(tasks::BARE).await;
    assert!(app.host.changes().is_empty());
}

fn question_is_over(question: &mcp::Question) -> bool {
    use std::task::{Context, Poll, Waker};
    let mut over = std::pin::pin!(question.over());
    over.as_mut().poll(&mut Context::from_waker(Waker::noop())) == Poll::Ready(())
}

#[tokio::test]
async fn cap_agents__ask_an_agent_cannot_flood_the_user() {
    let app = App::open().await;
    let mut agent = app.agent(Access::asking()).await;
    let delete = json!({ "ids": [tasks::BARE.0] });
    let mut questions = Vec::new();
    for _ in 0..5 {
        agent.start_call("delete_tasks", delete.clone()).await;
        questions.push(app.question().await);
    }
    assert!(agent.fail("delete_tasks", delete).await.contains("5 questions"));
}

#[tokio::test]
async fn cap_agents__ask_one_kind_that_asks_is_enough() {
    let app = App::open().await;
    let mut access = free();
    access.rules.insert(Kind::Dates, Rule::Ask);
    let mut agent = app.agent(access).await;
    let both = json!({ "tasks": [{ "id": tasks::AIRFRAME.0, "title": "x", "due": "2027-04-01" }] });
    agent.start_call("update_tasks", both).await;
    app.question().await;
    assert_ne!(app.detail(tasks::AIRFRAME).await.task.title, "x");
}
