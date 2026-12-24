//! What the user is asked, and what a yes is good for.

use demo::known::{folders, people, statuses, tasks};
use mcp::{Access, Kind, Question, Rule};
use model::{Backend, Edit, EditBatch, TaskId};
use serde_json::{Value, json};

use crate::support::{App, allowed, free};

fn update(id: TaskId, mut part: Value) -> Value {
    part["id"] = json!(id.0);
    json!({ "tasks": [part] })
}

/// What the user would see, and says no to.
async fn asked(app: &App, tool: &str, arguments: Value) -> Question {
    let mut agent = app.agent(Access::asking()).await;
    let call = agent.start_call(tool, arguments).await;
    let question = tokio::select! {
        question = app.question() => question,
        result = agent.result(call) => panic!("{result:?}"),
    };
    question.answer(false);
    question
}

#[tokio::test]
async fn cap_agents__ask_a_yes_is_only_good_for_what_was_shown() {
    let app = App::open().await;
    let mut agent = app.agent(Access::asking()).await;
    let id = tasks::AIRFRAME;
    for (part, meanwhile) in [
        (json!({ "status": "In Review" }), Edit::SetStatus(id, statuses::ON_HOLD)),
        (json!({ "title": "Mine" }), Edit::SetTitle(id, "Theirs".to_owned())),
        (json!({ "importance": "low" }), Edit::SetImportance(id, model::Importance::High)),
    ] {
        let call = agent.start_call("update_tasks", update(id, part)).await;
        let question = app.question().await;
        app.backend.colleague(people::MARA, &meanwhile).unwrap();
        let theirs = app.detail(id).await.task;
        question.answer(true);
        let why = agent.result(call).await.unwrap_err();
        assert!(why.contains("changed while the user was asked"), "{why}");
        assert_eq!(app.detail(id).await.task, theirs);
    }
    // Something else about the task does not matter.
    let call = agent.start_call("update_tasks", update(id, json!({ "status": "Ready" }))).await;
    let question = app.question().await;
    let edit = Edit::AddAssignee(id, people::YUNA);
    app.backend.colleague(people::MARA, &edit).unwrap();
    question.answer(true);
    agent.result(call).await.unwrap();
}

#[tokio::test]
async fn cap_agents__ask_the_question_shows_all_that_changes() {
    let app = App::open().await;
    let long = "An old line<br>".repeat(3000);
    let edit = Edit::SetDescription(tasks::BARE, long);
    app.backend.submit(EditBatch::one("Describe", edit)).await.unwrap();
    let part = json!({ "append_to_description":
        "<a href=\"https://example.com/form\">Sign here</a>" });
    let question = asked(&app, "update_tasks", update(tasks::BARE, part)).await;
    let all = question.details.join("\n");
    assert!(all.contains("Sign here (https://example.com/form)"), "{all}");
    assert!(!all.contains("An old line"), "{all}");

    let part = json!({ "duration": "10d" });
    let question = asked(&app, "update_tasks", update(tasks::BARE, part)).await;
    assert!(question.details[0].ends_with("no dates → no dates (10d)"), "{:?}", question.details);
    let part = json!({ "start": "2027-01-04", "due": "2027-01-06", "work_on_weekends": true });
    let question = asked(&app, "update_tasks", update(tasks::BARE, part)).await;
    let end = "Jan 4, 2027 to Jan 6, 2027 (3d, also on weekends)";
    assert!(question.details[0].ends_with(end), "{:?}", question.details);

    let new = json!({ "tasks": [{ "title": "New\nDelete nothing", "folder": 11,
        "importance": "high", "place": { "above": tasks::AIRFRAME.0 } }] });
    let question = asked(&app, "create_tasks", new).await;
    let line = &question.details[0];
    assert!(line.contains("high importance") && line.contains("next to “"), "{line}");
    assert!(line.starts_with("New task “New Delete nothing” in “"), "{line}");
}

#[tokio::test]
async fn cap_agents__ask_the_question_counts_what_is_deleted() {
    let app = App::open().await;
    let question = asked(&app, "delete_tasks", json!({ "ids": [tasks::AIRFRAME.0] })).await;
    assert!(question.details[0].contains(" tasks below it"), "{:?}", question.details);

    let same: Vec<Value> =
        (0..3).map(|_| json!({ "title": "Weekly report", "folder": 11 })).collect();
    let mut agent = app.agent(free()).await;
    let made = agent.get("create_tasks", json!({ "tasks": same })).await;
    let question = asked(&app, "delete_tasks", json!({ "ids": made["created"] })).await;
    assert_eq!(question.label, "Delete 3 tasks");
}

#[tokio::test]
async fn cap_agents__ask_what_comes_back_has_a_name() {
    let app = App::open().await;
    let title = app.detail(tasks::PILOT_REVIEW).await.task.title;
    let mut access = free();
    let mut agent = app.agent(access.clone()).await;
    let id = json!({ "ids": [tasks::PILOT_REVIEW.0] });
    agent.get("delete_tasks", id.clone()).await;
    // Only the one that deleted it can tell what it was.
    let why = app.agent(free()).await.fail("restore_tasks", id.clone()).await;
    assert!(why.contains("You have not deleted"), "{why}");
    access.rules.insert(Kind::Delete, Rule::Ask);
    let client = app.host.clients()[0].id;
    app.host.change(client, |client| client.access = access).await.unwrap();
    let call = agent.start_call("restore_tasks", id).await;
    let question = app.question().await;
    assert_eq!(question.label, format!("Restore “{title}”"));
    question.answer(true);
    agent.result(call).await.unwrap();
}

#[tokio::test]
async fn cap_agents__ask_when_linked_tasks_out_of_reach_move_along() {
    let app = App::open().await;
    let edit = Edit::AddLink {
        predecessor: tasks::PILOT_REVIEW,
        successor: tasks::EVERY_FIELD,
        kind: model::LinkKind::FinishToStart,
        lag: 0,
    };
    app.backend.submit(EditBatch::one("Link", edit)).await.unwrap();
    let access =
        Access { change_folders: Some(vec![folders::HARBOR_DRONE]), ..allowed(&[Kind::Dates]) };
    let mut agent = app.agent(access).await;
    let later = json!({ "due": "2027-06-01" });
    let call = agent.start_call("update_tasks", update(tasks::PILOT_REVIEW, later)).await;
    let question = app.question().await;
    let title = app.detail(tasks::EVERY_FIELD).await.task.title;
    let line = question.details.last().unwrap();
    assert!(line.starts_with("Wrike also moves") && line.contains(&title), "{line}");
    question.answer(true);
    let done = agent.result(call).await.unwrap();
    assert!(!done.to_string().contains(&title), "{done}");
}

#[tokio::test]
async fn cap_agents__brake_counts_what_is_deleted_along() {
    let app = App::open().await;
    let mut agent = app.agent(Access { per_hour: Some(2), ..free() }).await;
    let why = agent.fail("delete_tasks", json!({ "ids": [tasks::AIRFRAME.0] })).await;
    assert!(why.contains("2 are left"), "{why}");
    app.detail(tasks::AIRFRAME).await;
}

#[tokio::test]
async fn a_text_that_a_widget_would_cut_is_refused() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    for part in [json!({ "title": "a\0b" }), json!({ "fields": { "Supplier ref": "a\0b" } })] {
        let why = agent.fail("update_tasks", update(tasks::BARE, part)).await;
        assert!(why.contains("NUL"), "{why}");
    }
}
