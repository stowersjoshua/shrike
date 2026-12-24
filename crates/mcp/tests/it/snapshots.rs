//! What agents see of snapshots, and what they put back from them.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use demo::known::{fields, folders, people, statuses, tasks};
use demo::{Clock, DataSet, DemoBackend, Options};
use jiff::ToSpan;
use mcp::{Access, Kind, Rule};
use model::{
    Backend, Edit, EditBatch, FieldId, FieldValue, FolderId, Importance, KEPT_SNAPSHOTS, LinkKind,
    Schedule, SnapshotId, StatusId, TakenBy, TaskId,
};
use serde_json::{Value, json};

use crate::left_out::LeftOut;
use crate::support::{Agent, App, allowed, free, ids};

/// A demo whose clock is as many hours ahead as the number says.
pub fn later() -> (DemoBackend, Arc<AtomicI64>) {
    let ahead = Arc::new(AtomicI64::new(0));
    let (start, hours) = (Clock::fixed().now(), ahead.clone());
    let clock = Clock::from_fn(move || &start + hours.load(Ordering::Relaxed).hours());
    let data = DataSet::new(&clock);
    (DemoBackend::with(data, clock, Options::default()), ahead)
}

/// Everything about a task that a snapshot can bring back.
#[derive(Debug, PartialEq)]
pub struct State {
    pub title: String,
    pub status: StatusId,
    pub schedule: Schedule,
    pub importance: Importance,
    pub assignees: BTreeSet<i64>,
    pub fields: BTreeMap<FieldId, FieldValue>,
    pub folders: BTreeSet<FolderId>,
    pub parents: BTreeSet<TaskId>,
    pub description: String,
    pub links: BTreeSet<(TaskId, TaskId, String, i64)>,
}

pub async fn state(app: &App, id: TaskId) -> State {
    let detail = app.detail(id).await;
    let link = |link: &model::Link| {
        (link.predecessor, link.successor, format!("{:?}", link.kind), link.lag)
    };
    State {
        title: detail.task.title,
        status: detail.task.status,
        schedule: detail.task.schedule,
        importance: detail.task.importance,
        assignees: detail.task.assignees.iter().map(|id| id.0).collect(),
        fields: detail.task.fields.into_iter().collect(),
        folders: detail.task.folders.into_iter().collect(),
        parents: detail.task.parents.into_iter().collect(),
        description: detail.description,
        links: detail.links.iter().map(|(one, _)| link(one)).collect(),
    }
}

pub async fn take(app: &App) -> SnapshotId {
    app.backend.take_snapshot("Before".to_owned(), TakenBy::User).await.unwrap().id
}

pub async fn submit(app: &App, edits: Vec<Edit>) {
    app.backend.submit(EditBatch { label: "By hand".to_owned(), edits }).await.unwrap();
}

pub fn row(answer: &Value, id: TaskId) -> &Value {
    let rows = answer["tasks"].as_array().unwrap();
    rows.iter().find(|row| row["id"] == id.0).unwrap_or_else(|| panic!("no {}: {answer}", id.0))
}

pub async fn rename(agent: &mut Agent, id: TaskId, title: &str) -> Value {
    agent.get("update_tasks", json!({ "tasks": [{ "id": id.0, "title": title }] })).await
}

#[tokio::test]
async fn cap_snapshots__first_change_of_a_day_takes_one_before() {
    let (backend, ahead) = later();
    let app = App::with(backend).await;
    let mut agent = app.add("Claude", free()).await.0;
    let all = async || app.backend.snapshots().await.unwrap();

    agent.get("get_status", json!({})).await;
    let same = app.detail(tasks::BARE).await.task.title;
    rename(&mut agent, tasks::BARE, &same).await;
    assert_eq!(all().await, [], "nothing has changed yet");

    rename(&mut agent, tasks::BARE, "Broken").await;
    let first = all().await;
    let [one] = &first[..] else { panic!("{first:?}") };
    assert_eq!((one.by, one.label.as_str()), (TakenBy::Itself, "Before a change by Claude"));
    let then = app.backend.open_snapshot(one.id).await.unwrap();
    assert_eq!(then.detail(tasks::BARE).await.unwrap().task.title, same);

    rename(&mut agent, tasks::BARE, "Broken again").await;
    ahead.store(23, Ordering::Relaxed);
    rename(&mut agent, tasks::BARE, "And again").await;
    assert_eq!(all().await, first);
    ahead.store(48, Ordering::Relaxed);
    rename(&mut agent, tasks::BARE, "Much later").await;
    assert_eq!(all().await.len(), 2);
    // For another agent it is the first change of the day.
    let mut other = app.add("Other", free()).await.0;
    rename(&mut other, tasks::BARE, "By somebody else").await;
    assert_eq!(all().await.len(), 3);
}

#[tokio::test]
async fn cap_snapshots__first_change_of_a_day_takes_only_one() {
    let (backend, ahead) = later();
    let app = App::with(backend).await;
    let mut agent = app.add("Claude", free()).await.0;
    let all = async || app.backend.snapshots().await.unwrap().len();
    let mut changes = Vec::new();
    for number in 0..KEPT_SNAPSHOTS + 2 {
        let done = rename(&mut agent, tasks::BARE, &format!("Broken {number}")).await;
        changes.push(done["change"].clone());
    }
    assert_eq!(all().await, 1);
    // Taking back is no new change in the list, but one all the same.
    ahead.store(48, Ordering::Relaxed);
    for change in changes.into_iter().rev() {
        agent.get("undo_change", json!({ "change": change })).await;
    }
    assert_eq!(all().await, 2);
    // Nobody knows how old the last one is when the clock was wrong.
    ahead.store(0, Ordering::Relaxed);
    rename(&mut agent, tasks::BARE, "The clock was set back").await;
    rename(&mut agent, tasks::BARE, "And once more").await;
    assert_eq!(all().await, 3);
}

#[tokio::test]
async fn cap_snapshots__first_change_that_the_user_refuses_takes_none() {
    let app = App::open().await;
    let mut agent = app.agent(Access::asking()).await;
    let rename = json!({ "tasks": [{ "id": tasks::BARE.0, "title": "Broken" }] });
    let call = agent.start_call("update_tasks", rename.clone()).await;
    app.question().await.answer(false);
    agent.result(call).await.unwrap_err();
    assert_eq!(app.backend.snapshots().await.unwrap(), []);
    let call = agent.start_call("update_tasks", rename).await;
    app.question().await.answer(true);
    agent.result(call).await.unwrap();
    assert_eq!(app.backend.snapshots().await.unwrap().len(), 1);
}

#[tokio::test]
async fn cap_snapshots__take_one_as_an_agent() {
    let app = App::open().await;
    let mut agent = app.agent(allowed(&[Kind::Text])).await;
    let taken = agent.get("take_snapshot", json!({ "label": "Before the cleanup" })).await;
    let listed = agent.get("list_snapshots", json!({})).await;
    let one = &listed["snapshots"][0];
    assert_eq!(one["snapshot"], taken["snapshot"]);
    assert_eq!(
        (&one["label"], &one["taken_by"]),
        (&json!("Before the cleanup"), &json!("an agent"))
    );
    // One that only reads has nothing to be afraid of.
    let mut reader = app.agent(Access::default()).await;
    assert!(!reader.tools().await.contains(&"take_snapshot".to_owned()));
    reader.fail("take_snapshot", json!({})).await;
    assert_eq!(app.backend.snapshots().await.unwrap().len(), 1);
}

#[tokio::test]
async fn cap_snapshots__look_at_tasks_as_they_were() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    let before = agent.get("get_tasks", json!({ "ids": [tasks::SHORELINE_DRIFT.0] })).await;
    let snapshot = take(&app).await.0;
    rename(&mut agent, tasks::SHORELINE_DRIFT, "Broken").await;
    let ids_of = json!({ "ids": [tasks::PILOT_REVIEW.0] });
    agent.get("delete_tasks", ids_of).await;

    let both = json!([tasks::SHORELINE_DRIFT.0, tasks::PILOT_REVIEW.0]);
    let then = agent.get("get_tasks", json!({ "ids": both, "snapshot": snapshot })).await;
    let (was, is) = (row(&then, tasks::SHORELINE_DRIFT), row(&before, tasks::SHORELINE_DRIFT));
    assert_eq!(was["title"], "Shoreline drift model");
    assert_eq!((&was["description"], &was["comments"]), (&is["description"], &is["comments"]));
    assert_eq!(row(&then, tasks::PILOT_REVIEW)["title"], "Pilot readiness review");

    let query = json!({ "folder": folders::HARBOR_DRONE.0, "text": "pilot", "snapshot": snapshot });
    assert_eq!(ids(&agent.get("query_tasks", query.clone()).await), [tasks::PILOT_REVIEW.0]);
    let mut now = query;
    now.as_object_mut().unwrap().remove("snapshot");
    assert_eq!(ids(&agent.get("query_tasks", now).await), Vec::<i64>::new());
    let search = json!({ "text": "Shoreline drift", "snapshot": snapshot });
    let found = agent.get("search", search).await;
    assert!(found.to_string().contains("Shoreline drift model"), "{found}");

    let why = agent.fail("get_tasks", json!({ "ids": both, "snapshot": 77 })).await;
    assert!(why.contains("no snapshot 77"), "{why}");
}

#[tokio::test]
async fn cap_snapshots__compare_tells_what_is_different_with_both_values() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    let snapshot = json!({ "snapshot": take(&app).await.0 });
    let nothing = agent.get("compare_snapshot", snapshot.clone()).await;
    assert_eq!(nothing["total"], 0, "{nothing}");

    let gone = FolderId(folders::EMPTY.0);
    submit(
        &app,
        vec![
            Edit::SetTitle(tasks::SHORELINE_DRIFT, "Broken".to_owned()),
            Edit::SetStatus(tasks::SHORELINE_DRIFT, statuses::DONE),
            Edit::AddFolder(tasks::SHORELINE_DRIFT, folders::ARCHIVE),
            Edit::RemoveFolder(tasks::SHORELINE_DRIFT, folders::HARBOR_DRONE),
            Edit::SetDescription(tasks::SHORELINE_DRIFT, "Nothing".to_owned()),
            // Everything below it goes too.
            Edit::DeleteTask(tasks::NAVIGATION),
            Edit::DeleteFolder(gone),
            Edit::RenameFolder(folders::ARCHIVE, "Attic".to_owned()),
        ],
    )
    .await;
    let new = json!({ "tasks": [{ "title": "New", "folder": folders::HARBOR_DRONE.0 }] });
    let new = TaskId(agent.get("create_tasks", new).await["created"][0].as_i64().unwrap());

    let found = agent.get("compare_snapshot", snapshot.clone()).await;
    let changed = row(&found, tasks::SHORELINE_DRIFT);
    assert_eq!(changed["is"], "changed");
    assert_eq!(changed["was"]["title"], "Shoreline drift model");
    assert_eq!(changed["now"]["title"], "Broken");
    assert_eq!(
        (&changed["was"]["status"], &changed["now"]["status"]),
        (&json!("In Review"), &json!("Done"))
    );
    assert!(changed["was"]["description"].as_str().unwrap().contains("autumn surveys"));
    assert!(changed["was"]["folders"].to_string().contains("Harbor Drone"), "{changed}");
    assert!(changed["now"]["folders"].to_string().contains("Attic"), "{changed}");
    assert!(changed["was"].get("dates").is_none(), "{changed}");
    assert_eq!(row(&found, tasks::NAVIGATION)["is"], "deleted");
    let below = row(&found, tasks::DEPTH_FILTER);
    assert_eq!((&below["is"], &below["with"]), (&json!("deleted"), &json!(tasks::NAVIGATION.0)));
    assert_eq!(row(&found, new)["is"], "added");
    let folders_changed = found["changed_folders"].as_array().unwrap();
    let about = |id: FolderId| folders_changed.iter().find(|row| row["id"] == id.0).unwrap();
    assert_eq!(about(gone)["is"], "deleted");
    assert_eq!(about(folders::ARCHIVE)["is"], "changed");
    assert!(about(folders::ARCHIVE)["now"].as_str().unwrap().ends_with("Attic"));

    let some = |more: Value| {
        let mut arguments = snapshot.clone();
        arguments.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        arguments
    };
    let only = agent.get("compare_snapshot", some(json!({ "only": ["added"] }))).await;
    assert_eq!(ids(&only), [new.0]);
    let one = agent.get("compare_snapshot", some(json!({ "ids": [tasks::NAVIGATION.0] }))).await;
    assert_eq!(ids(&one), [tasks::NAVIGATION.0]);
    // It has left the folder, and that is what is different.
    let within = some(json!({ "folder": folders::HARBOR_DRONE.0, "only": ["changed"] }));
    assert!(ids(&agent.get("compare_snapshot", within).await).contains(&tasks::SHORELINE_DRIFT.0));
    let page = agent.get("compare_snapshot", some(json!({ "limit": 1, "offset": 1 }))).await;
    assert_eq!(
        (page["total"].clone(), page["next_offset"].clone()),
        (found["total"].clone(), json!(2))
    );
    agent.fail("compare_snapshot", some(json!({ "only": ["moved"] }))).await;
}

#[tokio::test]
async fn cap_snapshots__compare_takes_nothing_unknown_for_a_difference() {
    let backend = DemoBackend::new();
    let app = App::showing(Arc::new(LeftOut::new(Arc::new(backend.clone()))), backend).await;
    let mut agent = app.agent(free()).await;
    let unread = app.backend.unread(vec![tasks::DETAIL_NOT_LOADED]).await.unwrap();
    assert_eq!(unread, [tasks::DETAIL_NOT_LOADED]);
    let snapshot = take(&app).await.0;
    rename(&mut agent, tasks::DETAIL_NOT_LOADED, "Renamed").await;
    let synced = app.backend.catalog().synced.clone();
    let kept: Vec<FolderId> =
        synced.iter().copied().filter(|id| *id != folders::PERSONAL).collect();
    app.backend.set_synced(kept).await.unwrap();

    let found = agent.get("compare_snapshot", json!({ "snapshot": snapshot })).await;
    assert_eq!(found["count"], json!({ "changed": 1 }), "{found}");
    let changed = row(&found, tasks::DETAIL_NOT_LOADED);
    assert_eq!(changed["was"].as_object().unwrap().len(), 1, "{changed}");
    assert_eq!(found["not_known"]["descriptions"], json!([tasks::DETAIL_NOT_LOADED.0]));
    let left_out = found["not_known"]["not_kept_on_this_computer"].as_array().unwrap();
    assert!(!left_out.is_empty(), "{found}");
    // Nor is it put back.
    let back = json!({ "snapshot": snapshot, "ids": left_out });
    let done = agent.get("put_back", back).await;
    assert!(done["notes"][0].as_str().unwrap().contains("not kept on this computer"), "{done}");
}

#[tokio::test]
async fn cap_snapshots__repair_what_was_changed_and_moved() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    let every = [
        tasks::SHORELINE_DRIFT,
        tasks::REPLAY_HARNESS,
        tasks::HULL_TOLERANCES,
        tasks::PROTOTYPE_FRAME,
        tasks::DEPTH_FILTER,
        tasks::EVERY_FIELD,
        tasks::TWO_PARENTS,
    ];
    let mut before = Vec::new();
    for id in every {
        before.push(state(&app, id).await);
    }
    let first_link = app.detail(tasks::PROTOTYPE_FRAME).await.links;
    let link = |other: TaskId| {
        let found = first_link.iter().find(|(_, task)| task.id == other);
        found.unwrap_or_else(|| panic!("no link with {other:?}")).0.id
    };
    let snapshot = take(&app).await.0;

    let update = json!({ "tasks": [
        { "id": tasks::SHORELINE_DRIFT.0, "title": "Broken", "status": "Done",
          "importance": "low", "unassign": ["me"], "assign": ["Ines Sato"], "due": "2027-06-01",
          "add_to_folders": ["Archive"], "remove_from_folders": [folders::HARBOR_DRONE.0],
          "append_to_description": "Broken" },
        { "id": tasks::DEPTH_FILTER.0, "add_parents": [tasks::AIRFRAME.0],
          "remove_parents": [tasks::SONAR_DRIVER.0] },
        { "id": tasks::REPLAY_HARNESS.0, "unschedule": true },
    ] });
    agent.get("update_tasks", update).await;
    let mut wrong: Vec<Edit> = before[5]
        .fields
        .keys()
        .filter(|id| **id != fields::RISK_SCORE && **id != fields::COST_CENTER)
        .map(|id| Edit::SetField(tasks::EVERY_FIELD, *id, None))
        .collect();
    let parents: Vec<TaskId> = before[6].parents.iter().copied().collect();
    wrong.extend([
        Edit::RemoveParent(tasks::TWO_PARENTS, parents[0]),
        Edit::RemoveLink(link(tasks::HULL_TOLERANCES)),
        Edit::ChangeLink {
            link: link(tasks::WATER_INGRESS_TEST),
            kind: LinkKind::StartToStart,
            lag: 480,
        },
        // The other way around: it has to go before the right one can come back.
        Edit::AddLink {
            predecessor: tasks::PROTOTYPE_FRAME,
            successor: tasks::HULL_TOLERANCES,
            kind: LinkKind::FinishToStart,
            lag: 0,
        },
    ]);
    submit(&app, wrong).await;

    let ids: Vec<i64> = every.iter().map(|id| id.0).collect();
    let found = agent.get("compare_snapshot", json!({ "snapshot": snapshot, "ids": ids })).await;
    let id = tasks::SHORELINE_DRIFT;
    let version = &row(&found, id)["now"]["description_version"];
    let back = json!({ "snapshot": snapshot, "ids": ids,
        "description_versions": { id.0.to_string(): version } });
    let done = agent.get("put_back", back).await;
    assert_eq!(done.get("notes"), None, "{done}");
    for (id, before) in every.into_iter().zip(before) {
        assert_eq!(state(&app, id).await, before);
    }
    let left = agent.get("compare_snapshot", json!({ "snapshot": snapshot, "ids": ids })).await;
    assert_eq!(left["total"], 0, "{left}");
    // The user can take the repair back like everything else.
    let change = app.host.changes()[0].id;
    app.host.take_back(change).await.unwrap();
    assert_eq!(app.detail(tasks::SHORELINE_DRIFT).await.task.title, "Broken");
}

#[tokio::test]
async fn cap_snapshots__repair_what_was_deleted() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    let every =
        [tasks::NAVIGATION, tasks::SONAR_DRIVER, tasks::DEPTH_FILTER, tasks::REPLAY_HARNESS];
    let mut before = Vec::new();
    for id in every {
        before.push(state(&app, id).await);
    }
    let snapshot = take(&app).await.0;
    rename(&mut agent, tasks::DEPTH_FILTER, "Broken").await;
    // First what is below, then what is above.
    agent.get("delete_tasks", json!({ "ids": [tasks::DEPTH_FILTER.0] })).await;
    agent.get("delete_tasks", json!({ "ids": [tasks::NAVIGATION.0] })).await;
    agent.get("delete_folder", json!({ "folder": folders::EMPTY.0 })).await;

    let ids: Vec<i64> = every.iter().map(|id| id.0).collect();
    let all = json!({ "snapshot": snapshot, "ids": ids, "folders": [folders::EMPTY.0] });
    let mut rounds = 0;
    loop {
        let done = agent.get("put_back", all.clone()).await;
        if done.get("change").is_none() {
            break;
        }
        rounds += 1;
        assert!(rounds < 4, "{done}");
    }
    for (id, before) in every.into_iter().zip(before) {
        assert_eq!(state(&app, id).await, before, "after {rounds} rounds");
    }
    assert!(app.backend.catalog().folders.contains_key(&folders::EMPTY));
    let left = agent.get("compare_snapshot", json!({ "snapshot": snapshot })).await;
    assert_eq!(left["total"], 0, "{left}");
}

#[tokio::test]
async fn cap_snapshots__repair_only_the_parts_that_are_asked_for() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    let snapshot = take(&app).await.0;
    let id = tasks::SHORELINE_DRIFT.0;
    let update = json!({ "tasks": [{ "id": id, "title": "Broken", "importance": "low" }] });
    agent.get("update_tasks", update).await;
    let title = json!({ "snapshot": snapshot, "ids": [id], "parts": ["title"] });
    agent.get("put_back", title).await;
    let now = app.detail(tasks::SHORELINE_DRIFT).await.task;
    assert_eq!((now.title.as_str(), now.importance), ("Shoreline drift model", Importance::Low));
    let wrong = json!({ "snapshot": snapshot, "ids": [id], "parts": ["color"] });
    assert!(agent.fail("put_back", wrong).await.contains("title, status"));

    // Without a choice, what it may not change stays, and it is told so.
    let mut less = app.agent(allowed(&[Kind::Text])).await;
    let all = json!({ "snapshot": snapshot, "ids": [id] });
    let done = less.get("put_back", all).await;
    assert!(done["notes"].to_string().contains("importance"), "{done}");
    assert_eq!(app.detail(tasks::SHORELINE_DRIFT).await.task.importance, Importance::Low);
    let forced = json!({ "snapshot": snapshot, "ids": [id], "parts": ["importance"] });
    less.fail("put_back", forced).await;
    let mut reader = app.agent(Access::default()).await;
    reader.fail("put_back", json!({ "snapshot": snapshot, "ids": [id] })).await;
}

#[tokio::test]
async fn cap_snapshots__repair_asks_before_it_restores_what_somebody_else_deleted() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    let snapshot = take(&app).await.0;
    submit(&app, vec![Edit::DeleteTask(tasks::PILOT_REVIEW)]).await;
    let back = json!({ "snapshot": snapshot, "ids": [tasks::PILOT_REVIEW.0] });
    let call = agent.start_call("put_back", back.clone()).await;
    let question = app.question().await;
    assert!(question.details[0].contains("Pilot readiness review"), "{question:?}");
    question.answer(false);
    agent.result(call).await.unwrap_err();
    assert!(app.backend.detail(tasks::PILOT_REVIEW).await.is_err());
    let call = agent.start_call("put_back", back).await;
    app.question().await.answer(true);
    agent.result(call).await.unwrap();
    app.detail(tasks::PILOT_REVIEW).await;
}

#[tokio::test]
async fn cap_snapshots__repair_says_what_cannot_be_put_back() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    let folder = json!({ "title": "Trials", "parent": folders::HARBOR_DRONE.0 });
    let folder = agent.get("create_folder", folder).await["created_folders"][0].as_i64().unwrap();
    let edit = |edit| submit(&app, vec![edit]);
    edit(Edit::AddFolder(tasks::BARE, FolderId(folder))).await;
    edit(Edit::AddAssignee(tasks::BARE, people::MARA)).await;
    let snapshot = take(&app).await.0;
    edit(Edit::RemoveFolder(tasks::BARE, FolderId(folder))).await;
    edit(Edit::RemoveAssignee(tasks::BARE, people::MARA)).await;
    edit(Edit::DeleteFolder(FolderId(folder))).await;

    let back = json!({ "snapshot": snapshot, "ids": [tasks::BARE.0] });
    let done = agent.get("put_back", back.clone()).await;
    assert!(done["notes"].to_string().contains("put it back first"), "{done}");
    assert_eq!(app.detail(tasks::BARE).await.task.assignees, [people::MARA]);
    let with = json!({ "snapshot": snapshot, "folders": [folder] });
    let call = agent.start_call("put_back", with).await;
    app.question().await.answer(true);
    agent.result(call).await.unwrap();
    agent.get("put_back", back).await;
    assert!(app.detail(tasks::BARE).await.task.folders.contains(&FolderId(folder)));
}

#[tokio::test]
async fn cap_snapshots__repair_stays_within_reach() {
    let app = App::open().await;
    let snapshot = take(&app).await.0;
    let edits = vec![
        Edit::SetTitle(tasks::BARE, "Broken".to_owned()),
        Edit::DeleteTask(tasks::ESTIMATE_ONLY),
        Edit::RenameFolder(folders::ARCHIVE, "Attic".to_owned()),
    ];
    submit(&app, edits).await;
    let access = Access { change_folders: Some(vec![folders::HARBOR_DRONE]), ..free() };
    let mut agent = app.agent(access).await;
    for what in [
        json!({ "ids": [tasks::BARE.0] }),
        json!({ "ids": [tasks::ESTIMATE_ONLY.0] }),
        json!({ "folders": [folders::ARCHIVE.0] }),
    ] {
        let mut arguments = what;
        arguments["snapshot"] = json!(snapshot);
        agent.fail("put_back", arguments).await;
    }
    assert_eq!(app.detail(tasks::BARE).await.task.title, "Broken");
}

#[tokio::test]
async fn cap_snapshots__sight_is_that_of_the_current_data() {
    let app = App::open().await;
    let mine = app.backend.catalog().me.unwrap();
    // Seen by the agent then, and not now.
    submit(&app, vec![Edit::AddFolder(tasks::BARE, folders::HARBOR_DRONE)]).await;
    submit(&app, vec![Edit::AddAssignee(tasks::BARE, mine)]).await;
    let snapshot = take(&app).await.0;
    submit(&app, vec![Edit::RemoveFolder(tasks::BARE, folders::HARBOR_DRONE)]).await;
    submit(&app, vec![Edit::RemoveAssignee(tasks::BARE, mine)]).await;
    submit(&app, vec![Edit::DeleteTask(tasks::PILOT_REVIEW)]).await;

    let some = Access { folders: Some(vec![folders::HARBOR_DRONE]), ..free() };
    let own = Access { only_mine: true, ..free() };
    for access in [some, own] {
        let is_mine = access.only_mine;
        let mut agent = app.agent(access).await;
        let bare = json!({ "ids": [tasks::BARE.0], "snapshot": snapshot });
        let nothing = agent.get("get_tasks", bare.clone()).await;
        assert_eq!(nothing, json!({ "not_found": [tasks::BARE.0] }));
        agent.fail("compare_snapshot", bare.clone()).await;
        agent.fail("put_back", bare).await;
        let far = json!({ "ids": [tasks::EVERY_FIELD.0], "snapshot": snapshot });
        assert_eq!(ids(&agent.get("get_tasks", far).await), Vec::<i64>::new());
        let found = agent.get("compare_snapshot", json!({ "snapshot": snapshot })).await;
        // What was deleted since can still be told, by where it was. A link has gone with it.
        let deleted = vec![tasks::HARBOR_TRIAL.0, tasks::PILOT_REVIEW.0];
        let expected = if is_mine { vec![] } else { deleted };
        assert_eq!(ids(&found), expected, "{found}");
        let all = agent.get("query_tasks", json!({ "snapshot": snapshot, "limit": 500 })).await;
        assert!(!ids(&all).contains(&tasks::BARE.0));
        let listed = agent.get("list_snapshots", json!({})).await;
        assert_eq!(listed["snapshots"][0].get("label"), None, "{listed}");
    }
    let blind = Access { descriptions: false, comments: false, ..Access::default() };
    let mut agent = app.agent(blind).await;
    submit(&app, vec![Edit::SetDescription(tasks::SHORELINE_DRIFT, "Secret".to_owned())]).await;
    let found = agent.get("compare_snapshot", json!({ "snapshot": snapshot })).await.to_string();
    assert!(!found.contains("Secret") && !found.contains("autumn"), "{found}");
    let look = json!({ "ids": [tasks::SHORELINE_DRIFT.0], "snapshot": snapshot });
    let look = agent.get("get_tasks", look).await.to_string();
    assert!(!look.contains("autumn") && !look.contains("pilots want"), "{look}");
}

#[tokio::test]
async fn cap_snapshots__sight_a_paused_agent_or_one_that_asks_gets_no_further() {
    let app = App::open().await;
    let mut access = free();
    access.rules.insert(Kind::Text, Rule::Ask);
    let (mut agent, id) = app.add("Agent", access).await;
    let snapshot = take(&app).await.0;
    submit(&app, vec![Edit::SetTitle(tasks::BARE, "Broken".to_owned())]).await;
    let back = json!({ "snapshot": snapshot, "ids": [tasks::BARE.0] });
    let call = agent.start_call("put_back", back).await;
    app.question().await.answer(true);
    agent.result(call).await.unwrap();
    app.host.change(id, |client| client.is_paused = true).await.unwrap();
    agent.fail("compare_snapshot", json!({ "snapshot": snapshot })).await;
}
