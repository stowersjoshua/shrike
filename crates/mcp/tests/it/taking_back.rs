//! That taking a change back needs as much as making it.

use demo::known::{folders, people, tasks};
use mcp::{Access, Kind, Rule};
use model::{Backend, Edit, EditBatch, NewTask, TaskId};
use serde_json::json;

use crate::support::{Agent, App, allowed, free};

async fn create(agent: &mut Agent) -> (TaskId, serde_json::Value) {
    let new = json!({ "tasks": [{ "title": "Trial", "folder": folders::HARBOR_DRONE.0 }] });
    let done = agent.get("create_tasks", new).await;
    (TaskId(done["created"][0].as_i64().unwrap()), json!({ "change": done["change"] }))
}

#[tokio::test]
async fn cap_agents__undo_of_a_new_task_deletes_it_and_needs_that_permission() {
    let app = App::open().await;
    let (mut agent, id) = app.add("Agent", allowed(&[Kind::Create])).await;
    let (task, change) = create(&mut agent).await;
    let why = agent.fail("undo_change", change.clone()).await;
    assert!(why.contains("Delete and restore"), "{why}");
    app.detail(task).await;

    let ask = |client: &mut mcp::Client| {
        client.access.rules.insert(Kind::Delete, Rule::Ask);
    };
    app.host.change(id, ask).await.unwrap();
    // Meanwhile it is not only the agent's any more.
    let below = NewTask { parent: Some(task), folder: None, ..new_task("Below") };
    app.backend.submit(EditBatch::one("Create", Edit::CreateTask(below))).await.unwrap();
    let call = agent.start_call("undo_change", change).await;
    let question = app.question().await;
    assert_eq!(question.details, ["Delete “Trial” and the task below it"]);
    question.answer(true);
    agent.result(call).await.unwrap();
    assert!(app.backend.detail(task).await.is_err());
}

fn new_task(title: &str) -> NewTask {
    NewTask {
        title: title.to_owned(),
        folder: Some(folders::HARBOR_DRONE),
        parent: None,
        status: None,
        schedule: model::Schedule::UNSCHEDULED,
        assignees: Vec::new(),
        importance: model::Importance::Normal,
        description: String::new(),
        place: None,
    }
}

#[tokio::test]
async fn cap_agents__undo_does_not_reach_a_task_that_has_left() {
    let app = App::open().await;
    let access = Access { change_folders: Some(vec![folders::HARBOR_DRONE]), ..free() };
    let mut agent = app.agent(access).await;
    let id = tasks::PILOT_REVIEW;
    let rename = json!({ "tasks": [{ "id": id.0, "title": "x" }] });
    let done = agent.get("update_tasks", rename).await;
    let edits =
        vec![Edit::AddFolder(id, folders::ARCHIVE), Edit::RemoveFolder(id, folders::HARBOR_DRONE)];
    app.backend.submit(EditBatch { label: "Move".to_owned(), edits }).await.unwrap();
    let why = agent.fail("undo_change", json!({ "change": done["change"] })).await;
    assert!(why.contains("any more"), "{why}");
    assert_eq!(app.detail(id).await.task.title, "x");
    // The user still can.
    app.host.take_back(app.host.changes()[0].id).await.unwrap();
}

#[tokio::test]
async fn cap_agents__undo_that_mentions_somebody_again_needs_that_permission() {
    let app = App::open().await;
    let text = format!("Ask {}", demo::mention(people::MARA, "Mara"));
    let edit = Edit::SetDescription(tasks::BARE, text);
    app.backend.submit(EditBatch::one("Describe", edit)).await.unwrap();
    let mut agent = app.agent(allowed(&[Kind::Text])).await;
    let read = json!({ "ids": [tasks::BARE.0], "format": "html" });
    let version = agent.get("get_tasks", read).await["tasks"][0]["description_version"].clone();
    let done = agent
        .get(
            "update_tasks",
            json!({ "tasks": [{ "id": tasks::BARE.0, "description": "Ask somebody",
                                "description_version": version }] }),
        )
        .await;
    let why = agent.fail("undo_change", json!({ "change": done["change"] })).await;
    assert!(why.contains("Mention people"), "{why}");
}

#[tokio::test]
async fn cap_agents__sight_taking_back_does_not_count_what_is_hidden() {
    let app = App::open().await;
    let mut agent = app.agent(Access { only_mine: true, ..free() }).await;
    let new = json!({ "title": "Trials", "parent": folders::HARBOR_DRONE.0 });
    let done = agent.get("create_folder", new).await;
    let folder = model::FolderId(done["created_folders"][0].as_i64().unwrap());
    let edit = Edit::AddFolder(tasks::BARE, folder);
    app.backend.submit(EditBatch::one("Move", edit)).await.unwrap();
    let why = agent.fail("undo_change", json!({ "change": done["change"] })).await;
    assert!(why.contains("cannot be taken back now") && !why.contains('1'), "{why}");
}

#[tokio::test]
async fn cap_agents__sight_old_changes_and_requests_are_hidden_with_their_tasks() {
    let app = App::open().await;
    let (mut agent, id) = app.add("Agent", free()).await;
    agent
        .get("update_tasks", json!({ "tasks": [{ "id": tasks::BARE.0, "title": "Severance" }] }))
        .await;
    let listed = agent.get("list_changes", json!({})).await.to_string();
    assert!(listed.contains("Change the text of"), "{listed}");
    let less = Access { folders: Some(vec![folders::HARBOR_DRONE]), ..free() };
    app.host.change(id, |client| client.access = less).await.unwrap();
    assert_eq!(agent.get("list_changes", json!({})).await, json!({ "changes": [] }));
}

#[tokio::test]
async fn cap_agents__undo_of_a_restored_task_deletes_it_with_what_is_below_now() {
    let app = App::open().await;
    let access = Access { change_only_mine: true, ..free() };
    let (mut agent, id) = app.add("Agent", access).await;
    let mine = NewTask { assignees: vec![app.backend.catalog().me.unwrap()], ..new_task("Mine") };
    let made = app.backend.submit(EditBatch::one("Create", Edit::CreateTask(mine))).await.unwrap();
    let task = made.created[0];
    let ids = json!({ "ids": [task.0] });
    agent.get("delete_tasks", ids.clone()).await;
    let change = json!({ "change": agent.get("restore_tasks", ids.clone()).await["change"] });

    // From now on somebody else's task goes with it.
    let below = NewTask { parent: Some(task), folder: None, ..new_task("Below") };
    app.backend.submit(EditBatch::one("Create", Edit::CreateTask(below))).await.unwrap();
    agent.fail("delete_tasks", ids).await;
    agent.fail("undo_change", change.clone()).await;
    app.detail(task).await;

    let less = Access { change_only_mine: false, ..allowed(&[]) };
    app.host.change(id, |client| client.access = less).await.unwrap();
    agent.fail("undo_change", change).await;
}

#[tokio::test]
async fn cap_agents__undo_of_a_restored_task_says_that_it_deletes() {
    let app = App::open().await;
    let mut access = free();
    let (mut agent, id) = app.add("Agent", access.clone()).await;
    let ids = json!({ "ids": [tasks::PILOT_REVIEW.0] });
    agent.get("delete_tasks", ids.clone()).await;
    let change = json!({ "change": agent.get("restore_tasks", ids).await["change"] });
    access.rules.insert(Kind::Delete, Rule::Ask);
    app.host.change(id, |client| client.access = access).await.unwrap();
    let call = agent.start_call("undo_change", change).await;
    let question = app.question().await;
    assert!(question.details[0].starts_with("Delete “"), "{:?}", question.details);
    question.answer(false);
    agent.result(call).await.unwrap_err();
}

#[tokio::test]
async fn cap_agents__undo_of_dates_asks_if_it_moves_what_is_out_of_reach() {
    let app = App::open().await;
    let access = Access { change_folders: Some(vec![folders::HARBOR_DRONE]), ..free() };
    let mut agent = app.agent(access).await;
    let calendar = app.backend.catalog().calendar.clone();
    let day = jiff::civil::date(2027, 2, 1);
    let schedule = calendar.plan(day, day, false);
    let planned = |title: &str, folder| {
        Edit::CreateTask(NewTask { schedule, folder: Some(folder), ..new_task(title) })
    };
    let edits =
        vec![planned("First", folders::HARBOR_DRONE), planned("Second", folders::ESTUARY_MAPPER)];
    let made = app.backend.submit(EditBatch { label: "Create".to_owned(), edits }).await.unwrap();
    let [first, second] = made.created[..] else { panic!("{made:?}") };
    let later = json!({ "tasks": [{ "id": first.0, "due": "2027-02-03" }] });
    let change = json!({ "change": agent.get("update_tasks", later).await["change"] });
    let link = Edit::AddLink {
        predecessor: first,
        successor: second,
        kind: model::LinkKind::FinishToStart,
        lag: 0,
    };
    app.backend.submit(EditBatch::one("Link", link)).await.unwrap();

    let call = agent.start_call("undo_change", change).await;
    let question = app.question().await;
    assert!(question.details.iter().any(|line| line.contains("“Second”")), "{question:?}");
    question.answer(true);
    let answer = agent.result(call).await.unwrap();
    assert!(!answer.to_string().contains("Second"), "{answer}");
}

#[tokio::test]
async fn cap_agents__undo_what_the_user_has_deleted_since_stays_deleted() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    let ids = json!({ "ids": [tasks::PILOT_REVIEW.0] });
    agent.get("delete_tasks", ids.clone()).await;
    app.host.take_back(app.host.changes()[0].id).await.unwrap();
    let delete = EditBatch::one("Delete", Edit::DeleteTask(tasks::PILOT_REVIEW));
    app.backend.submit(delete).await.unwrap();
    let why = agent.fail("restore_tasks", ids).await;
    assert!(why.contains("only the user can restore it"), "{why}");
    assert!(app.backend.detail(tasks::PILOT_REVIEW).await.is_err());
}

#[tokio::test]
async fn cap_agents__undo_by_the_user_of_a_restored_task_stays() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    let ids = json!({ "ids": [tasks::PILOT_REVIEW.0] });
    agent.get("delete_tasks", ids.clone()).await;
    let change = agent.get("restore_tasks", ids.clone()).await["change"].as_u64().unwrap();
    let restored = app.host.changes().into_iter().find(|one| one.id.0 == change).unwrap();
    app.host.take_back(restored.id).await.unwrap();
    assert!(app.backend.detail(tasks::PILOT_REVIEW).await.is_err());
    let why = agent.fail("restore_tasks", ids).await;
    assert!(why.contains("only the user can restore it"), "{why}");
}

#[tokio::test]
async fn cap_agents__undo_asks_for_nothing_that_does_not_move() {
    let app = App::open().await;
    let access = Access { change_folders: Some(vec![folders::HARBOR_DRONE]), ..free() };
    let mut agent = app.agent(access).await;
    let calendar = app.backend.catalog().calendar.clone();
    let day = jiff::civil::date(2027, 2, 1);
    let schedule = calendar.plan(day, day, false);
    let planned = |title: &str, folder| {
        Edit::CreateTask(NewTask { schedule, folder: Some(folder), ..new_task(title) })
    };
    let undated = Edit::CreateTask(new_task("Undated"));
    let edits = vec![
        planned("First", folders::HARBOR_DRONE),
        planned("Second", folders::ESTUARY_MAPPER),
        undated,
    ];
    let made = app.backend.submit(EditBatch { label: "Create".to_owned(), edits }).await.unwrap();
    let [first, second, undated] = made.created[..] else { panic!("{made:?}") };
    let link = Edit::AddLink {
        predecessor: first,
        successor: second,
        kind: model::LinkKind::FinishToStart,
        lag: 0,
    };
    app.backend.submit(EditBatch::one("Link", link)).await.unwrap();
    // Only the title of the one that others wait for changes, and only the dates of the other.
    let both = json!({ "tasks": [{ "id": first.0, "title": "Renamed" },
                                 { "id": undated.0, "due": "2027-02-03" }] });
    let change = json!({ "change": agent.get("update_tasks", both).await["change"] });
    agent.get("undo_change", change).await;
    assert_eq!(app.detail(first).await.task.title, "First");
}

#[tokio::test]
async fn cap_agents__undo_of_a_deletion_that_the_user_has_made_again_is_refused() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    let id = tasks::PILOT_REVIEW;
    let change = agent.get("delete_tasks", json!({ "ids": [id.0] })).await["change"].clone();
    agent.get("restore_tasks", json!({ "ids": [id.0] })).await;
    app.backend.submit(EditBatch::one("By hand", Edit::DeleteTask(id))).await.unwrap();
    let why = agent.fail("undo_change", json!({ "change": change })).await;
    assert!(why.contains("only the user can restore it"), "{why}");
    assert!(app.backend.detail(id).await.is_err());
}
