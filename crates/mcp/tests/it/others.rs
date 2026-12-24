//! What a repair may do and says where others have a part in it: the user, other agents, and tasks
//! that the agent does not see.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use demo::DemoBackend;
use demo::known::{folders, people, tasks};
use mcp::{Access, Kind, Rule};
use model::{Backend, Edit, FolderId, TaskId};
use serde_json::{Value, json};

use crate::left_out::LeftOut;
use crate::repairs::{agreed, forgetful, keep_personal, link, notes, put_back};
use crate::snapshots::{later, row, submit, take};
use crate::support::{Agent, App, free};

async fn create(agent: &mut Agent, new: Value) -> TaskId {
    let made = agent.get("create_tasks", json!({ "tasks": [new] })).await;
    TaskId(made["created"][0].as_i64().unwrap())
}

#[tokio::test]
async fn cap_snapshots__repair_a_task_below_one_that_is_not_shared() {
    let app = forgetful().await;
    let mut agent = app.agent(free()).await;
    let above = create(&mut agent, json!({ "title": "Above", "folder": folders::ERRANDS.0 })).await;
    let below = create(&mut agent, json!({ "title": "Below", "parent": above.0 })).await;
    keep_personal(&app, false).await;
    let snapshot = take(&app).await.0;
    submit(&app, vec![Edit::SetTitle(below, "Broken".to_owned())]).await;
    let done = put_back(&mut agent, snapshot, &[below]).await;
    assert_eq!(done.get("notes"), None, "{done}");
    assert_eq!(app.detail(below).await.task.title, "Below");
}

#[tokio::test]
async fn cap_snapshots__repair_the_rest_if_a_space_has_another_name() {
    let backend = DemoBackend::new();
    let shown = Arc::new(LeftOut::new(Arc::new(backend.clone())));
    let app = App::showing(shown.clone(), backend).await;
    let mut agent = app.agent(free()).await;
    let snapshot = take(&app).await.0;
    *shown.renamed.lock().unwrap() = Some((folders::PLATFORM, "Renamed".to_owned()));
    submit(&app, vec![Edit::SetTitle(tasks::BARE, "Broken".to_owned())]).await;
    let back = json!({ "snapshot": snapshot, "ids": [tasks::BARE.0],
        "folders": [folders::PLATFORM.0] });
    let done = agent.get("put_back", back).await;
    assert!(notes(&done).contains("keeps its name. A space can only be renamed in"), "{done}");
    assert_ne!(app.detail(tasks::BARE).await.task.title, "Broken");
}

#[tokio::test]
async fn cap_snapshots__repair_the_rest_if_something_that_comes_along_is_out_of_reach() {
    let app = App::open().await;
    let mut all = app.agent(free()).await;
    let new = json!({ "title": "Of a colleague", "folder": folders::HARBOR_DRONE.0,
        "assignees": [people::MARA.0] });
    let above = create(&mut all, new).await;
    let new = json!({ "title": "Of the user", "parent": above.0, "assignees": ["me"] });
    let below = create(&mut all, new).await;
    let new = json!({ "title": "Another", "folder": folders::HARBOR_DRONE.0,
        "assignees": ["me"] });
    let other = create(&mut all, new).await;
    let snapshot = take(&app).await.0;
    submit(&app, vec![Edit::DeleteTask(above), Edit::SetTitle(other, "Broken".to_owned())]).await;

    let mut agent = app.agent(Access { change_only_mine: true, ..free() }).await;
    let done = put_back(&mut agent, snapshot, &[below, other]).await;
    assert!(notes(&done).contains("“Of the user” stays in the recycle bin"), "{done}");
    // What it did not ask for is not named.
    assert!(!notes(&done).contains(&above.0.to_string()), "{done}");
    assert_eq!(app.detail(other).await.task.title, "Another");
    // Whoever asks for the one that is out of reach is refused as with any other change.
    let back = json!({ "snapshot": snapshot, "ids": [above.0] });
    let why = agent.fail("put_back", back).await;
    assert!(why.contains("does not let you change task"), "{why}");
}

#[tokio::test]
async fn cap_snapshots__repair_brings_back_what_an_agent_with_limits_deleted() {
    let app = App::open().await;
    let some = Access { folders: Some(vec![folders::HARBOR_DRONE]), ..free() };
    let mut agent = app.agent(some).await;
    agent.get("delete_tasks", json!({ "ids": [tasks::AIRFRAME.0] })).await;
    let snapshot = app.backend.snapshots().await.unwrap()[0].id.0;
    let found = agent.get("compare_snapshot", json!({ "snapshot": snapshot })).await;
    assert_eq!(row(&found, tasks::PROTOTYPE_FRAME)["with"], tasks::AIRFRAME.0, "{found}");
    put_back(&mut agent, snapshot, &[tasks::AIRFRAME]).await;
    app.detail(tasks::PROTOTYPE_FRAME).await;
}

#[tokio::test]
async fn cap_snapshots__repair_of_a_folder_asks_about_a_task_that_the_user_deleted() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    let new = json!({ "title": "Trials", "parent": folders::HARBOR_DRONE.0 });
    let folder = agent.get("create_folder", new).await["created_folders"][0].as_i64().unwrap();
    let task = create(&mut agent, json!({ "title": "Trial", "folder": folder })).await;
    let snapshot = take(&app).await.0;
    submit(&app, vec![Edit::DeleteTask(task)]).await;
    agent.get("delete_folder", json!({ "folder": folder })).await;
    // Wrike brings back the task as well, although it was deleted before the folder.
    let back = json!({ "snapshot": snapshot, "folders": [folder] });
    let mut few = app.agent(Access { per_hour: Some(1), ..free() }).await;
    let why = few.fail("put_back", back.clone()).await;
    assert!(why.contains("this would be 2"), "{why}");
    let (_, details, _) = agreed(&app, &mut agent, back).await;
    assert_eq!(details[0], "Restore the folder “Trials” and the task in it");
    let last = details.last().unwrap();
    assert!(last.contains("somebody else has deleted this: “Trial”"), "{last}");
    assert!(app.backend.catalog().folders.contains_key(&FolderId(folder)));
}

#[tokio::test]
async fn cap_snapshots__repair_does_not_blame_others_for_what_the_agent_did() {
    let app = App::open().await;
    let (mut agent, id) = app.add("Agent", free()).await;
    agent.get("delete_tasks", json!({ "ids": [tasks::PILOT_REVIEW.0] })).await;
    let snapshot = app.backend.snapshots().await.unwrap()[0].id.0;
    let less = |client: &mut mcp::Client| {
        client.access.change_folders = Some(vec![folders::HARBOR_DRONE]);
    };
    app.host.change(id, less).await.unwrap();
    let back = json!({ "snapshot": snapshot, "ids": [tasks::PILOT_REVIEW.0] });
    let (_, details, _) = agreed(&app, &mut agent, back).await;
    assert!(!details.join("\n").contains("somebody else"), "{details:?}");
}

#[tokio::test]
async fn cap_snapshots__repair_asks_if_another_agent_had_restored_it() {
    let (backend, ahead) = later();
    let app = App::with(backend).await;
    let mut first = app.agent(free()).await;
    let mut second = app.agent(free()).await;
    let id = tasks::PILOT_REVIEW;
    first.get("delete_tasks", json!({ "ids": [id.0] })).await;
    let snapshot = app.backend.snapshots().await.unwrap()[0].id.0;
    ahead.store(1, Ordering::Relaxed);
    let back = json!({ "snapshot": snapshot, "ids": [id.0] });
    let (_, details, _) = agreed(&app, &mut second, back.clone()).await;
    assert!(details.last().unwrap().contains("somebody else has deleted this"));
    ahead.store(2, Ordering::Relaxed);
    submit(&app, vec![Edit::DeleteTask(id)]).await;
    // The deletion of now is not the one of the agent.
    let (_, details, _) = agreed(&app, &mut first, back).await;
    assert!(details.last().unwrap().contains("somebody else has deleted this"));
}

#[tokio::test]
async fn cap_snapshots__repair_tells_nothing_of_a_way_through_hidden_tasks() {
    let app = App::open().await;
    let mut all = app.agent(free()).await;
    let folder = folders::HARBOR_DRONE.0;
    let mine = |title: &str| json!({ "title": title, "folder": folder, "assignees": ["me"] });
    let one = create(&mut all, mine("One")).await;
    let two = create(&mut all, mine("Two")).await;
    let hidden = create(&mut all, json!({ "title": "Hidden", "folder": folder })).await;
    submit(&app, vec![Edit::AddParent(one, two)]).await;
    let snapshot = take(&app).await.0;
    let edits = vec![
        Edit::RemoveParent(one, two),
        Edit::AddParent(hidden, one),
        Edit::AddParent(two, hidden),
    ];
    submit(&app, edits).await;
    let mut agent = app.agent(Access { only_mine: true, ..free() }).await;
    let done = put_back(&mut agent, snapshot, &[one]).await;
    assert!(notes(&done).contains(&format!("cannot be below task {} again now", two.0)), "{done}");
    assert!(!notes(&done).contains("is below this one"), "{done}");
}

#[tokio::test]
async fn cap_snapshots__repair_counts_only_what_comes_back() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    let snapshot = take(&app).await.0;
    let edits = vec![
        Edit::AddFolder(tasks::PROTOTYPE_FRAME, folders::ARCHIVE),
        Edit::AddFolder(tasks::WATER_INGRESS_TEST, folders::ARCHIVE),
        Edit::DeleteTask(tasks::AIRFRAME),
    ];
    submit(&app, edits).await;
    let back = json!({ "snapshot": snapshot, "ids": [tasks::AIRFRAME.0] });
    let (_, details, _) = agreed(&app, &mut agent, back).await;
    assert_eq!(details[0], "Restore “Airframe” and the 2 tasks below it");
    // Nobody here knows what was put below it since.
    assert!(details[1].contains("after the snapshot comes back as well"), "{details:?}");
}

#[tokio::test]
async fn cap_snapshots__repair_does_not_say_that_tasks_move_along_links_that_go() {
    let app = App::open().await;
    let mut all = app.agent(free()).await;
    let planned = |title: &str, day: &str| json!({ "title": title, "folder": folders::HARBOR_DRONE.0, "start": day, "due": day });
    let first = create(&mut all, planned("First", "2027-03-01")).await;
    let second = create(&mut all, planned("Second", "2027-03-10")).await;
    let snapshot = take(&app).await.0;
    let mut access = free();
    access.rules.insert(Kind::Dates, Rule::Ask);
    let mut agent = app.agent(access).await;
    let update =
        json!({ "tasks": [{ "id": first.0, "start": "2027-03-02", "due": "2027-03-02" }] });
    all.get("update_tasks", update).await;
    submit(&app, vec![link(first, second)]).await;
    let back = json!({ "snapshot": snapshot, "ids": [first.0] });
    let (_, details, _) = agreed(&app, &mut agent, back).await;
    assert!(!details.join("\n").contains("moves"), "{details:?}");
    assert_eq!(app.detail(first).await.links, []);
}

/// A subtask that is in a folder of its own as well.
async fn in_both(app: &App) {
    submit(app, vec![Edit::AddFolder(tasks::PROTOTYPE_FRAME, folders::ARCHIVE)]).await;
}

#[tokio::test]
async fn cap_snapshots__repair_asks_about_a_subtask_that_had_stayed() {
    let app = App::open().await;
    in_both(&app).await;
    let mut agent = app.agent(free()).await;
    agent.get("delete_tasks", json!({ "ids": [tasks::AIRFRAME.0] })).await;
    let snapshot = app.backend.snapshots().await.unwrap()[0].id.0;
    let id = tasks::PROTOTYPE_FRAME;
    submit(&app, vec![Edit::DeleteTask(id)]).await;
    let why = agent.fail("restore_tasks", json!({ "ids": [id.0] })).await;
    assert!(why.contains("You have not deleted"), "{why}");
    let back = json!({ "snapshot": snapshot, "ids": [id.0] });
    let (_, details, _) = agreed(&app, &mut agent, back).await;
    assert!(details.last().unwrap().contains("somebody else has deleted this"), "{details:?}");
}

#[tokio::test]
async fn cap_agents__undo_of_two_levels_one_after_the_other() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    let (above, below) = (tasks::NAVIGATION.0, tasks::SONAR_DRIVER.0);
    agent.get("delete_tasks", json!({ "ids": [above, below] })).await;
    let snapshot = app.backend.snapshots().await.unwrap()[0].id.0;
    agent.get("restore_tasks", json!({ "ids": [above] })).await;
    agent.get("restore_tasks", json!({ "ids": [below] })).await;
    app.detail(tasks::DEPTH_FILTER).await;
    // The same with put_back, and nobody is asked.
    agent.get("delete_tasks", json!({ "ids": [above, below] })).await;
    for _ in 0..2 {
        put_back(&mut agent, snapshot, &[tasks::NAVIGATION, tasks::SONAR_DRIVER]).await;
    }
    app.detail(tasks::DEPTH_FILTER).await;
}

#[tokio::test]
async fn cap_agents__undo_of_a_subtask_names_the_task_above_it() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    agent.get("delete_tasks", json!({ "ids": [tasks::NAVIGATION.0] })).await;
    let why = agent.fail("restore_tasks", json!({ "ids": [tasks::SONAR_DRIVER.0] })).await;
    assert!(why.contains(&format!("together with task {}", tasks::NAVIGATION.0)), "{why}");
}

#[tokio::test]
async fn cap_agents__undo_of_a_deletion_blames_nobody_if_it_was_restored() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    let ids = json!({ "ids": [tasks::PILOT_REVIEW.0] });
    let change = agent.get("delete_tasks", ids.clone()).await["change"].clone();
    agent.get("restore_tasks", ids).await;
    let why = agent.fail("undo_change", json!({ "change": change })).await;
    assert!(!why.to_lowercase().contains("somebody else"), "{why}");
    assert!(why.contains("restored since"), "{why}");
}

#[tokio::test]
async fn cap_agents__undo_tells_a_subtask_that_went_along_by_the_latest_change() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    let above = json!({ "ids": [tasks::NAVIGATION.0] });
    let below = json!({ "ids": [tasks::SONAR_DRIVER.0] });
    agent.get("delete_tasks", below.clone()).await;
    agent.get("restore_tasks", below.clone()).await;
    agent.get("delete_tasks", above.clone()).await;
    let why = agent.fail("restore_tasks", below.clone()).await;
    assert!(why.contains("together with task"), "{why}");
    // Now it is somebody else who has deleted it.
    agent.get("restore_tasks", above).await;
    submit(&app, vec![Edit::DeleteTask(tasks::SONAR_DRIVER)]).await;
    let why = agent.fail("restore_tasks", below).await;
    assert!(why.contains("only the user can restore it"), "{why}");
}

#[tokio::test]
async fn cap_snapshots__repair_knows_what_went_with_its_last_parent() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    let id = tasks::TWO_PARENTS;
    let parents = app.detail(id).await.task.parents;
    for parent in &parents {
        agent.get("delete_tasks", json!({ "ids": [parent.0] })).await;
    }
    assert!(app.backend.detail(id).await.is_err());
    let snapshot = app.backend.snapshots().await.unwrap()[0].id.0;
    // Nobody is asked.
    put_back(&mut agent, snapshot, &[id]).await;
    app.detail(id).await;
}

#[tokio::test]
async fn cap_snapshots__compare_knows_a_task_in_a_folder_that_is_not_shared() {
    let backend = DemoBackend::new();
    let shown = Arc::new(LeftOut::new(Arc::new(backend.clone())));
    let app = App::showing(shown.clone(), backend).await;
    let mut agent = app.agent(free()).await;
    let new = json!({ "title": "In both", "parent": tasks::AIRFRAME.0, "assignees": ["me"] });
    let id = create(&mut agent, new).await;
    submit(&app, vec![Edit::AddFolder(id, folders::ARCHIVE)]).await;
    let snapshot = take(&app).await.0;
    *shown.unshared.lock().unwrap() = Some(folders::ARCHIVE);
    submit(&app, vec![Edit::DeleteTask(tasks::AIRFRAME)]).await;
    let found = agent.get("compare_snapshot", json!({ "snapshot": snapshot })).await;
    assert_eq!(row(&found, id)["is"], "changed", "{found}");
}
