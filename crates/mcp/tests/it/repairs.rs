//! Repairs from snapshots when others have gone on working, or when not everything can come back.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use demo::DemoBackend;
use demo::known::{folders, people, tasks};
use mcp::{Access, Kind, Rule};
use model::{Backend, Edit, FolderId, KEPT_SNAPSHOTS, LinkKind, TaskId};
use serde_json::{Value, json};

use crate::left_out::LeftOut;
use crate::snapshots::{later, rename, row, state, submit, take};
use crate::support::{Agent, App, free, ids};

pub fn notes(answer: &Value) -> String {
    answer["notes"].to_string()
}

pub async fn put_back(agent: &mut Agent, snapshot: i64, ids: &[TaskId]) -> Value {
    let ids: Vec<i64> = ids.iter().map(|id| id.0).collect();
    agent.get("put_back", json!({ "snapshot": snapshot, "ids": ids })).await
}

/// For a repair that the user has to agree to. Gives the label and the details.
pub async fn agreed(app: &App, agent: &mut Agent, back: Value) -> (String, Vec<String>, Value) {
    let call = agent.start_call("put_back", back).await;
    let question = app.question().await;
    let (label, details) = (question.label.clone(), question.details.clone());
    question.answer(true);
    (label, details, agent.result(call).await.unwrap())
}

pub fn link(predecessor: TaskId, successor: TaskId) -> Edit {
    Edit::AddLink { predecessor, successor, kind: LinkKind::FinishToStart, lag: 0 }
}

/// Two levels of tasks that have changed places.
async fn swap(app: &App) {
    let edits = vec![
        Edit::AddParent(tasks::DEPTH_FILTER, tasks::NAVIGATION),
        Edit::RemoveParent(tasks::DEPTH_FILTER, tasks::SONAR_DRIVER),
        Edit::AddParent(tasks::SONAR_DRIVER, tasks::DEPTH_FILTER),
        Edit::RemoveParent(tasks::SONAR_DRIVER, tasks::NAVIGATION),
        Edit::SetTitle(tasks::DEPTH_FILTER, "Broken".to_owned()),
    ];
    submit(app, edits).await;
}

#[tokio::test]
async fn cap_snapshots__repair_tasks_that_have_changed_places() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    let both = [tasks::SONAR_DRIVER, tasks::DEPTH_FILTER];
    let before = [state(&app, both[0]).await, state(&app, both[1]).await];
    let snapshot = take(&app).await.0;
    swap(&app).await;
    let done = put_back(&mut agent, snapshot, &both).await;
    assert_eq!(done.get("notes"), None, "{done}");
    assert_eq!([state(&app, both[0]).await, state(&app, both[1]).await], before);
}

#[tokio::test]
async fn cap_snapshots__repair_the_rest_if_a_place_is_impossible() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    let snapshot = take(&app).await.0;
    swap(&app).await;
    // What was above it is below it now, and is not to be put back.
    let done = put_back(&mut agent, snapshot, &[tasks::DEPTH_FILTER]).await;
    assert!(notes(&done).contains("cannot be below task 107 again"), "{done}");
    let now = app.detail(tasks::DEPTH_FILTER).await.task;
    assert_eq!((now.title.as_str(), now.parents), ("Depth filter tuning", vec![tasks::NAVIGATION]));
}

#[tokio::test]
async fn cap_snapshots__repair_leaves_every_task_somewhere() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    let new = json!({ "title": "Trials", "parent": folders::HARBOR_DRONE.0 });
    let folder = agent.get("create_folder", new).await["created_folders"][0].as_i64().unwrap();
    let folder = FolderId(folder);
    let places = app.detail(tasks::BARE).await.task.folders;
    let mut edits = vec![Edit::AddFolder(tasks::BARE, folder)];
    edits.extend(places.iter().map(|id| Edit::RemoveFolder(tasks::BARE, *id)));
    submit(&app, edits).await;
    let snapshot = take(&app).await.0;
    let edits = vec![
        Edit::AddFolder(tasks::BARE, folders::ARCHIVE),
        Edit::RemoveFolder(tasks::BARE, folder),
        Edit::DeleteFolder(folder),
        Edit::SetTitle(tasks::BARE, "Broken".to_owned()),
    ];
    submit(&app, edits).await;

    let done = put_back(&mut agent, snapshot, &[tasks::BARE]).await;
    assert!(notes(&done).contains("put it back first"), "{done}");
    assert!(notes(&done).contains("it has to be somewhere"), "{done}");
    let now = app.detail(tasks::BARE).await.task;
    assert_eq!(now.folders, [folders::ARCHIVE]);
    assert_ne!(now.title, "Broken");
}

#[tokio::test]
async fn cap_snapshots__repair_the_rest_if_a_link_is_impossible() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    let new = |title: &str| {
        json!({ "title": title, "folder": folders::HARBOR_DRONE.0,
            "start": "2027-03-01", "due": "2027-03-03" })
    };
    let new = json!({ "tasks": [new("One"), new("Two"), new("Three"), new("Four")] });
    let made = agent.get("create_tasks", new).await;
    let [one, two, three, four] =
        [0, 1, 2, 3].map(|n| TaskId(made["created"][n].as_i64().unwrap()));
    submit(&app, vec![link(one, two), link(two, three), link(four, one)]).await;
    let snapshot = take(&app).await.0;
    let links = app.detail(one).await.links;
    let first = links.iter().find(|(link, _)| link.successor == two).unwrap().0.id;
    // The new one closes the circle, and is of tasks that are not to be put back.
    let edits =
        vec![Edit::RemoveLink(first), link(three, four), Edit::SetTitle(one, "Broken".to_owned())];
    submit(&app, edits).await;
    let done = put_back(&mut agent, snapshot, &[one]).await;
    assert!(notes(&done).contains(&format!("its link with task {} is not as it was", two.0)));
    assert!(notes(&done).contains("circle"), "{done}");
    let now = app.detail(one).await;
    assert_eq!(now.task.title, "One");
    assert!(!now.links.iter().any(|(link, _)| link.successor == two));
    let done = put_back(&mut agent, snapshot, &[one, two, three, four]).await;
    assert_eq!(done.get("notes"), None, "{done}");
    assert!(app.detail(one).await.links.iter().any(|(link, _)| link.successor == two));
}

#[tokio::test]
async fn cap_snapshots__repair_replaces_only_a_description_that_was_seen() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    let id = tasks::SHORELINE_DRIFT;
    let before = app.detail(id).await.description;
    let snapshot = take(&app).await.0;
    let write = |text: &str| vec![Edit::SetDescription(id, text.to_owned())];
    submit(&app, write("Broken")).await;
    let look = json!({ "snapshot": snapshot, "ids": [id.0] });
    let found = agent.get("compare_snapshot", look.clone()).await;
    let version = row(&found, id)["now"]["description_version"].clone();
    submit(&app, write("A colleague has written this since")).await;

    let back = |version: &Value| {
        json!({ "snapshot": snapshot, "ids": [id.0],
            "description_versions": { id.0.to_string(): version } })
    };
    let done = agent.get("put_back", back(&version)).await;
    assert!(notes(&done).contains("its description stays"), "{done}");
    assert!(app.detail(id).await.description.contains("colleague"));
    // The same from get_tasks, which has all of a long one.
    let all = agent.get("get_tasks", json!({ "ids": [id.0], "format": "html" })).await;
    agent.get("put_back", back(&row(&all, id)["description_version"])).await;
    assert_eq!(app.detail(id).await.description, before);

    // Nothing is lost with an empty one.
    submit(&app, write("")).await;
    agent.get("put_back", look).await;
    assert_eq!(app.detail(id).await.description, before);
    agent
        .fail(
            "put_back",
            json!({ "snapshot": snapshot, "ids": [id.0],
        "description_versions": { "x": 1 } }),
        )
        .await;
}

#[tokio::test]
async fn cap_snapshots__repair_the_rest_without_mentioning_anybody() {
    let app = App::open().await;
    let mut access = free();
    access.rules.insert(Kind::Mentions, Rule::Never);
    let mut agent = app.agent(access).await;
    let id = tasks::SHORELINE_DRIFT;
    let title = app.detail(id).await.task.title;
    let text = demo::mention(people::MARA, "Mara Lindqvist");
    submit(&app, vec![Edit::SetDescription(id, text)]).await;
    let snapshot = take(&app).await.0;
    let edits =
        vec![Edit::SetDescription(id, String::new()), Edit::SetTitle(id, "Broken".to_owned())];
    submit(&app, edits).await;
    let done = put_back(&mut agent, snapshot, &[id]).await;
    assert!(notes(&done).contains("mentions people"), "{done}");
    let now = app.detail(id).await;
    assert_eq!((now.task.title, now.description.as_str()), (title, ""));
}

#[tokio::test]
async fn cap_snapshots__repair_the_rest_if_a_folder_is_out_of_reach() {
    let app = App::open().await;
    let access = Access { change_folders: Some(vec![folders::HARBOR_DRONE]), ..free() };
    let mut agent = app.agent(access).await;
    let id = tasks::SHORELINE_DRIFT;
    let snapshot = take(&app).await.0;
    let edits =
        vec![Edit::AddFolder(id, folders::ARCHIVE), Edit::SetTitle(id, "Broken".to_owned())];
    submit(&app, edits).await;
    let done = put_back(&mut agent, snapshot, &[id]).await;
    assert!(notes(&done).contains("does not let you change folder 13"), "{done}");
    let now = app.detail(id).await.task;
    assert_eq!(now.title, "Shoreline drift model");
    assert!(now.folders.contains(&folders::ARCHIVE));
}

#[tokio::test]
async fn cap_snapshots__repair_tells_the_user_what_comes_back() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    let snapshot = take(&app).await.0;
    let edits = vec![Edit::DeleteTask(tasks::NAVIGATION), Edit::DeleteFolder(folders::EMPTY)];
    submit(&app, edits).await;
    let back = json!({ "snapshot": snapshot, "ids": [tasks::NAVIGATION.0],
        "folders": [folders::EMPTY.0] });
    let (label, details, _) = agreed(&app, &mut agent, back).await;
    assert_eq!(label, "Restore 1 task and 1 folder");
    let all = details.join("\n");
    // Another one is in folders of its own, so it has never gone.
    assert!(all.contains("and the 4 tasks below it"), "{all}");
    let last = details.last().unwrap();
    assert!(last.contains("somebody else has deleted this") && last.contains("Navigation"));
    // They count for the limit as well.
    submit(&app, vec![Edit::DeleteTask(tasks::NAVIGATION)]).await;
    let mut few = app.agent(Access { per_hour: Some(4), ..free() }).await;
    let back = json!({ "snapshot": snapshot, "ids": [tasks::NAVIGATION.0] });
    let why = few.fail("put_back", back).await;
    assert!(why.contains("this would be 5"), "{why}");
}

#[tokio::test]
async fn cap_snapshots__repair_asks_if_the_agent_deleted_it_only_before() {
    let (backend, ahead) = later();
    let app = App::with(backend).await;
    let mut agent = app.agent(free()).await;
    let id = tasks::PILOT_REVIEW;
    let delete = json!({ "ids": [id.0] });
    agent.get("delete_tasks", delete.clone()).await;
    submit(&app, vec![Edit::RestoreTask(id)]).await;
    ahead.store(1, Ordering::Relaxed);
    let snapshot = take(&app).await.0;
    ahead.store(2, Ordering::Relaxed);
    submit(&app, vec![Edit::DeleteTask(id)]).await;
    let back = json!({ "snapshot": snapshot, "ids": [id.0] });
    agreed(&app, &mut agent, back).await;
    app.detail(id).await;
    // Its own later one is another matter.
    agent.get("delete_tasks", delete).await;
    put_back(&mut agent, snapshot, &[id]).await;
    app.detail(id).await;
}

#[tokio::test]
async fn cap_snapshots__repair_says_if_the_place_of_a_deleted_task_is_gone_too() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    let new = json!({ "title": "Trials", "parent": folders::HARBOR_DRONE.0 });
    let folder = agent.get("create_folder", new).await["created_folders"][0].as_i64().unwrap();
    let new = json!({ "tasks": [{ "title": "Trial", "folder": folder }] });
    let task = TaskId(agent.get("create_tasks", new).await["created"][0].as_i64().unwrap());
    let snapshot = take(&app).await.0;
    agent.get("delete_tasks", json!({ "ids": [task.0] })).await;
    agent.get("delete_folder", json!({ "folder": folder })).await;
    let done = put_back(&mut agent, snapshot, &[task]).await;
    assert!(notes(&done).contains("where it was is not there"), "{done}");
    assert!(notes(&done).contains(&format!("folder {folder}")), "{done}");
    // With the folder there is nothing to say about it.
    agent.get("delete_tasks", json!({ "ids": [task.0] })).await;
    let both = json!({ "snapshot": snapshot, "ids": [task.0], "folders": [folder] });
    let done = agent.get("put_back", both).await;
    assert!(!notes(&done).contains("where it was"), "{done}");
    assert_eq!(app.detail(task).await.task.folders, [FolderId(folder)]);
}

#[tokio::test]
async fn cap_snapshots__repair_from_the_oldest_one_does_not_push_it_out() {
    let (backend, ahead) = later();
    let app = App::with(backend).await;
    let mut agent = app.agent(free()).await;
    let title = app.detail(tasks::BARE).await.task.title;
    for day in 0..KEPT_SNAPSHOTS {
        ahead.store(i64::try_from(day).unwrap() * 48, Ordering::Relaxed);
        rename(&mut agent, tasks::BARE, &format!("Broken {day}")).await;
    }
    let oldest = app.backend.snapshots().await.unwrap().last().unwrap().id;
    // A new day, so there is one more before the repair.
    ahead.store(48 * 40, Ordering::Relaxed);
    put_back(&mut agent, oldest.0, &[tasks::BARE]).await;
    assert_eq!(app.detail(tasks::BARE).await.task.title, title);
    assert!(app.backend.snapshots().await.unwrap().iter().any(|one| one.id == oldest));
}

/// An application that forgets about the tasks in the personal space once it is not kept.
pub async fn forgetful() -> App {
    let backend = DemoBackend::new();
    App::showing(Arc::new(LeftOut::new(Arc::new(backend.clone()))), backend).await
}

pub async fn keep_personal(app: &App, is_kept: bool) {
    let synced = app.backend.catalog().synced.clone();
    let mut kept: Vec<FolderId> =
        synced.iter().copied().filter(|id| *id != folders::PERSONAL).collect();
    kept.extend(is_kept.then_some(folders::PERSONAL));
    app.backend.set_synced(kept).await.unwrap();
}

#[tokio::test]
async fn cap_snapshots__compare_does_not_say_that_a_task_was_deleted_if_it_may_have_moved() {
    let app = forgetful().await;
    let mut agent = app.agent(free()).await;
    keep_personal(&app, false).await;
    let snapshot = take(&app).await.0;
    let edits = vec![
        Edit::AddFolder(tasks::PILOT_REVIEW, folders::ERRANDS),
        Edit::RemoveFolder(tasks::PILOT_REVIEW, folders::HARBOR_DRONE),
    ];
    submit(&app, edits).await;
    let found = agent.get("compare_snapshot", json!({ "snapshot": snapshot })).await;
    assert_eq!(row(&found, tasks::PILOT_REVIEW)["is"], "gone");
    assert!(found["gone_means"].as_str().unwrap().contains("not kept on this computer"), "{found}");
    let done = put_back(&mut agent, snapshot, &[tasks::PILOT_REVIEW]).await;
    assert!(notes(&done).contains("ask the user to look for it"), "{done}");
}

#[tokio::test]
async fn cap_snapshots__repair_says_that_a_folder_cannot_be_moved() {
    let backend = DemoBackend::new();
    let shown = Arc::new(LeftOut::new(Arc::new(backend.clone())));
    let app = App::showing(shown.clone(), backend).await;
    let mut agent = app.agent(free()).await;
    let snapshot = take(&app).await.0;
    *shown.moved.lock().unwrap() = Some((folders::ARCHIVE, folders::PLATFORM));
    let found = agent.get("compare_snapshot", json!({ "snapshot": snapshot })).await;
    assert_eq!(found["changed_folders"][0]["id"], folders::ARCHIVE.0, "{found}");
    let back = json!({ "snapshot": snapshot, "folders": [folders::ARCHIVE.0] });
    let done = agent.get("put_back", back).await;
    assert!(notes(&done).contains("Shrike cannot move folders"), "{done}");
}

#[tokio::test]
async fn cap_snapshots__compare_knows_what_was_in_a_space_that_was_not_kept() {
    let app = forgetful().await;
    let mut agent = app.agent(free()).await;
    let new = json!({ "tasks": [{ "title": "Above", "folder": folders::ERRANDS.0 }] });
    let above = agent.get("create_tasks", new).await["created"][0].as_i64().unwrap();
    let new = json!({ "tasks": [{ "title": "Below", "parent": above }] });
    let below = agent.get("create_tasks", new).await["created"][0].as_i64().unwrap();
    keep_personal(&app, false).await;
    let snapshot = take(&app).await.0;
    keep_personal(&app, true).await;
    let found = agent.get("compare_snapshot", json!({ "snapshot": snapshot })).await;
    assert!(!ids(&found).contains(&above), "{found}");
    // Its row tells of no folder, only of the task above it.
    assert!(!ids(&found).contains(&below), "{found}");
    assert!(
        found["not_known"]["not_kept_on_this_computer"].to_string().contains(&above.to_string())
    );
}

#[tokio::test]
async fn cap_snapshots__compare_finds_a_task_whose_folder_or_parent_is_gone() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    let new = json!({ "title": "Trials", "parent": folders::HARBOR_DRONE.0 });
    let folder = agent.get("create_folder", new).await["created_folders"][0].as_i64().unwrap();
    submit(&app, vec![Edit::AddFolder(tasks::DEPTH_FILTER, FolderId(folder))]).await;
    submit(&app, vec![Edit::AddFolder(tasks::DEPTH_FILTER, folders::ARCHIVE)]).await;
    let before = state(&app, tasks::DEPTH_FILTER).await;
    let snapshot = take(&app).await.0;
    agent.get("delete_tasks", json!({ "ids": [tasks::SONAR_DRIVER.0] })).await;
    let found = agent.get("compare_snapshot", json!({ "snapshot": snapshot })).await;
    let changed = row(&found, tasks::DEPTH_FILTER);
    assert_eq!(changed["is"], "changed", "{found}");
    assert!(changed["was"].get("parents").is_some(), "{found}");
    put_back(&mut agent, snapshot, &[tasks::SONAR_DRIVER]).await;
    put_back(&mut agent, snapshot, &[tasks::SONAR_DRIVER, tasks::DEPTH_FILTER]).await;
    assert_eq!(state(&app, tasks::DEPTH_FILTER).await, before);
}

#[tokio::test]
async fn cap_snapshots__sight_counts_nothing_that_has_left() {
    let app = App::open().await;
    let snapshot = take(&app).await.0;
    let some = Access { folders: Some(vec![folders::HARBOR_DRONE]), ..Access::default() };
    let mut limited = app.agent(some).await;
    let mut free = app.agent(Access::default()).await;
    let then = json!({ "snapshot": snapshot });
    let count = |answer: &Value| answer.to_string().contains("open_tasks");
    assert!(count(&limited.get("list_folders", json!({})).await));
    assert!(!count(&limited.get("list_folders", then.clone()).await));
    assert!(count(&free.get("list_folders", then).await));
}

#[tokio::test]
async fn cap_agents__undo_names_the_folders() {
    let app = App::open().await;
    let (mut agent, id) = app.add("Agent", free()).await;
    let new = json!({ "title": "Trials", "parent": folders::HARBOR_DRONE.0 });
    let made = agent.get("create_folder", new).await;
    let update = json!({ "folder": folders::ARCHIVE.0, "title": "Attic" });
    let renamed = agent.get("rename_folder", update).await;
    let ask = |client: &mut mcp::Client| {
        client.access.rules = Kind::ALL.iter().map(|kind| (*kind, Rule::Ask)).collect();
    };
    app.host.change(id, ask).await.unwrap();
    for (change, expected) in
        [(&renamed, "Rename “Attic” to “Archive”"), (&made, "Delete the folder “Trials”")]
    {
        let call = agent.start_call("undo_change", json!({ "change": change["change"] })).await;
        let question = app.question().await;
        assert_eq!(question.details, [expected]);
        question.answer(true);
        agent.result(call).await.unwrap();
    }
}
