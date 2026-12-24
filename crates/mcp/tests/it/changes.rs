//! What becomes of the changes of an agent.

use demo::known::{fields, folders, people, tasks};
use mcp::{Access, Kind};
use model::{Backend, Edit, FieldValue, Schedule, TaskId};
use serde_json::{Value, json};

use crate::support::{App, allowed, free, host};

fn update(id: TaskId, mut part: Value) -> Value {
    part["id"] = json!(id.0);
    json!({ "tasks": [part] })
}

#[tokio::test]
async fn cap_agents__undo_a_change_is_taken_back_as_a_whole() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    let before = app.detail(tasks::AIRFRAME).await.task;
    let part = json!({ "title": "x", "due": "2027-04-01", "assign": ["me"] });
    let done = agent.get("update_tasks", update(tasks::AIRFRAME, part)).await;
    let changes = app.host.changes();
    assert_eq!((changes.len(), changes[0].by.as_str()), (1, "Agent"));
    assert_eq!(json!(changes[0].id), done["change"]);
    assert!(changes[0].label.starts_with("Change “"), "{}", changes[0].label);

    // The user does it, after a restart.
    let again = host(&app.backend);
    again.load().await.unwrap();
    again.take_back(changes[0].id).await.unwrap();
    let after = app.detail(tasks::AIRFRAME).await.task;
    assert_eq!((after.title, after.schedule), (before.title, before.schedule));
    assert_eq!(after.assignees, before.assignees);
    assert!(again.changes()[0].is_taken_back);
    assert!(again.take_back(changes[0].id).await.is_err());
}

#[tokio::test]
async fn cap_agents__undo_an_agent_takes_back_its_own_changes_only() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    let (mut other, _) = app.add("Other", free()).await;
    let done = agent.get("delete_tasks", json!({ "ids": [tasks::BARE.0] })).await;
    let change = json!({ "change": done["change"] });
    assert!(other.fail("undo_change", change.clone()).await.contains("You made no change"));
    assert_eq!(other.get("list_changes", json!({})).await, json!({ "changes": [] }));
    agent.get("undo_change", change.clone()).await;
    app.detail(tasks::BARE).await;
    assert!(agent.fail("undo_change", change).await.contains("already taken back"));
    let listed = agent.get("list_changes", json!({})).await;
    assert_eq!(listed["changes"][0]["taken_back"], true);
}

#[tokio::test]
async fn cap_agents__undo_with_less_access_the_old_changes_are_out_of_reach() {
    let app = App::open().await;
    let (mut agent, id) = app.add("Agent", free()).await;
    let done = agent.get("delete_tasks", json!({ "ids": [tasks::BARE.0] })).await;
    let less = Access { change_folders: Some(vec![folders::HARBOR_DRONE]), ..free() };
    app.host.change(id, |client| client.access = less).await.unwrap();
    agent.fail("undo_change", json!({ "change": done["change"] })).await;
    agent.fail("restore_tasks", json!({ "ids": [tasks::BARE.0] })).await;
    assert!(app.backend.detail(tasks::BARE).await.is_err());
}

#[tokio::test]
async fn an_agent_restores_what_it_deleted_within_its_limits() {
    let app = App::open().await;
    let access = Access { change_folders: Some(vec![folders::HARBOR_DRONE]), ..free() };
    let mut agent = app.agent(access).await;
    let id = json!({ "ids": [tasks::PILOT_REVIEW.0] });
    agent.get("delete_tasks", id.clone()).await;
    assert!(app.backend.detail(tasks::PILOT_REVIEW).await.is_err());
    agent.get("restore_tasks", id).await;
    app.detail(tasks::PILOT_REVIEW).await;
}

#[tokio::test]
async fn cap_agents__stale_an_old_description_is_not_replaced() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    let id = tasks::SHORELINE_DRIFT;
    let read = json!({ "ids": [id.0], "format": "html" });
    let task = agent.get("get_tasks", read.clone()).await["tasks"][0].clone();
    let (text, version) =
        (task["description"].as_str().unwrap().to_owned(), task["description_version"].clone());

    let theirs = format!("{text}<br />Mara was here");
    app.backend.colleague(people::MARA, &Edit::SetDescription(id, theirs.clone())).unwrap();
    let mine = format!("{text}<br />Agent was here");
    let write = |version: &Value| {
        update(id, json!({ "description": mine, "description_version": version }))
    };
    for old in [&version, &json!(null), &json!("0")] {
        let why = agent.fail("update_tasks", write(old)).await;
        assert!(why.contains("was changed, or you have not read it"), "{why}");
    }
    assert_eq!(app.detail(id).await.description, theirs);

    let task = agent.get("get_tasks", read).await["tasks"][0].clone();
    agent.get("update_tasks", write(&task["description_version"])).await;
    assert!(app.detail(id).await.description.ends_with("Agent was here"));
    // What is added destroys nothing, so nothing has to be read before.
    agent.get("update_tasks", update(id, json!({ "append_to_description": "More" }))).await;
    let text = app.detail(id).await.description;
    assert!(text.contains("Agent was here") && text.ends_with("More"), "{text}");
}

#[tokio::test]
async fn a_new_task_has_all_that_was_said() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    let answer = agent
        .get(
            "create_tasks",
            json!({ "tasks": [{
                "title": " Check the winch ",
                "folder": "Harbor Drone",
                "status": "ready",
                "start": "2027-02-01",
                "duration": "3d",
                "assignees": ["me", people::INES.0],
                "importance": "high",
                "description": "First line\nSecond line",
            }] }),
        )
        .await;
    let task = app.detail(TaskId(answer["created"][0].as_i64().unwrap())).await;
    assert_eq!(task.task.title, "Check the winch");
    assert_eq!(task.task.folders, [folders::HARBOR_DRONE]);
    assert_eq!(task.task.assignees, [people::RAVI, people::INES]);
    assert_eq!(task.task.schedule.duration(), Some(3 * 480));
    assert_eq!(task.task.schedule.due().unwrap().to_string(), "2027-02-03");
    assert_eq!(task.description, "First line<br />Second line");
    assert_eq!(answer["tasks_now"][0]["status"], "Ready");
}

#[tokio::test]
async fn dates_follow_the_calendar() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    let id = tasks::AIRFRAME;
    let schedule = async |part: Value, agent: &mut crate::support::Agent| {
        agent.get("update_tasks", update(id, part)).await;
        app.detail(id).await.task.schedule
    };
    let days = |schedule: Schedule| {
        (schedule.start().map(|d| d.to_string()), schedule.due().map(|d| d.to_string()))
    };
    let some = |start: &str, due: &str| (Some(start.to_owned()), Some(due.to_owned()));
    // A Saturday becomes the Monday after it.
    let both = schedule(json!({ "start": "2027-02-06", "due": "2027-02-10" }), &mut agent).await;
    assert_eq!(days(both), some("2027-02-08", "2027-02-10"));
    let end = schedule(json!({ "due": "2027-02-19", "duration": "2d" }), &mut agent).await;
    assert_eq!(days(end), some("2027-02-18", "2027-02-19"));
    let longer = schedule(json!({ "duration": "4d" }), &mut agent).await;
    assert_eq!(days(longer), some("2027-02-18", "2027-02-23"));
    let milestone = schedule(json!({ "milestone": "2027-03-01" }), &mut agent).await;
    assert!(milestone.is_milestone());
    assert!(
        agent
            .fail("update_tasks", update(id, json!({ "duration": "1d" })))
            .await
            .contains("milestone has no duration")
    );
    let none = schedule(json!({ "unschedule": true }), &mut agent).await;
    assert_eq!(days(none), (None, None));
    for wrong in [
        json!({ "start": "2027-02-06", "due": "2027-02-01" }),
        json!({ "start": "2027-02-01", "due": "2027-02-06", "duration": "1d" }),
        json!({ "due": "2100-01-01" }),
        json!({ "due": "1/2/2027" }),
        json!({ "milestone": "2027-02-01", "duration": "1d" }),
    ] {
        agent.fail("update_tasks", update(id, wrong)).await;
    }
}

#[tokio::test]
async fn values_that_make_no_sense_are_refused() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    let set = json!({ "fields": {
        "Budget": "1,250.50", "Test site": "Somewhere else", "Safety critical": true,
        "Bench time": "1:30", "Reviewers": ["me"], "Permit expires": "2027-05-01",
    } });
    agent.get("update_tasks", update(tasks::BARE, set)).await;
    let task = app.detail(tasks::BARE).await.task;
    assert_eq!(task.fields[&fields::BUDGET], FieldValue::Number("1250.50".to_owned()));
    assert_eq!(task.fields[&fields::BENCH_TIME], FieldValue::Duration(90));
    assert_eq!(task.fields[&fields::REVIEWERS], FieldValue::Contacts(vec![people::RAVI]));

    for (id, part) in [
        (tasks::BARE, json!({ "fields": { "Budget": "much" } })),
        (tasks::BARE, json!({ "fields": { "Subsystem": "Kitchen" } })),
        (tasks::BARE, json!({ "fields": { "Risk score": 1 } })),
        (tasks::BARE, json!({ "fields": { "Cost center": "x" } })),
        (tasks::BARE, json!({ "fields": { "Bench time": "-1:30" } })),
        (tasks::BARE, json!({ "fields": { "Nonsense": "x" } })),
        (tasks::BARE, json!({ "status": "Sourcing" })),
        (tasks::BARE, json!({ "status": "Triage" })),
        (tasks::BARE, json!({ "assign": [people::FORMER.0] })),
        (tasks::BARE, json!({ "title": "  " })),
        (tasks::BARE, json!({ "caption": "x" })),
        (tasks::AIRFRAME, json!({ "remove_from_folders": [folders::HARBOR_DRONE.0] })),
        (tasks::AIRFRAME, json!({ "add_parents": [tasks::AIRFRAME.0] })),
    ] {
        let before = app.detail(id).await;
        agent.fail("update_tasks", update(id, part)).await;
        assert_eq!(app.detail(id).await, before);
    }
}

#[tokio::test]
async fn what_changes_nothing_is_no_change() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    let task = app.detail(tasks::AIRFRAME).await.task;
    let same = json!({ "title": task.title, "status": task.status.0 });
    let answer = agent.get("update_tasks", update(tasks::AIRFRAME, same)).await;
    assert!(answer.as_str().unwrap().contains("Nothing was changed"), "{answer}");
    assert!(app.host.changes().is_empty());
}

#[tokio::test]
async fn comments_of_others_stay() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    let detail = app.detail(tasks::LONG_DISCUSSION).await;
    let theirs = detail.comments.iter().find(|c| c.author != Some(people::RAVI)).unwrap();
    let about = json!({ "task": detail.task.id.0, "comment": theirs.id.0 });
    assert!(agent.fail("delete_comment", about.clone()).await.contains("not by the user"));

    let new = json!({ "task": detail.task.id.0, "text": "One", "answers": theirs.id.0 });
    agent.get("add_comment", new).await;
    let mine = app.detail(tasks::LONG_DISCUSSION).await.comments.pop().unwrap();
    assert_eq!(mine.markup, "One");
    let mut about = json!({ "task": detail.task.id.0, "comment": mine.id.0, "text": "Two" });
    agent.get("change_comment", about.clone()).await;
    assert_eq!(app.detail(tasks::LONG_DISCUSSION).await.comments.pop().unwrap().markup, "Two");
    about.as_object_mut().unwrap().remove("text");
    agent.get("delete_comment", about).await;
    let after = app.detail(tasks::LONG_DISCUSSION).await.comments;
    assert_eq!(after.len(), detail.comments.len());
}

#[tokio::test]
async fn links_are_added_changed_and_removed() {
    let app = App::open().await;
    let mut agent = app.agent(allowed(&[Kind::Links])).await;
    let task = tasks::SHORELINE_DRIFT;
    let links = app.detail(task).await.links;
    let link = links[0].0;
    let change = json!({ "change": [{ "task": task.0, "link": link.id.0, "lag": "-1d" }] });
    agent.get("change_links", change).await;
    let lag = async || {
        let links = app.detail(task).await.links;
        links.iter().find(|(one, _)| one.id == link.id).map(|(one, _)| one.lag)
    };
    assert_eq!(lag().await, Some(-480));
    let remove = json!({ "remove": [{ "task": task.0, "link": link.id.0 }] });
    agent.get("change_links", remove.clone()).await;
    assert_eq!(lag().await, None);
    agent.fail("change_links", remove).await;
    agent.fail("change_links", json!({})).await;
}

#[tokio::test]
async fn a_file_has_to_be_there() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notes.txt");
    let attach = |path: &std::path::Path| json!({ "task": tasks::BARE.0, "path": path });
    agent.fail("attach_file", attach(&path)).await;
    agent.fail("attach_file", attach(dir.path())).await;
    agent.fail("attach_file", attach(std::path::Path::new("notes.txt"))).await;
    std::fs::write(&path, "x").unwrap();
    agent.get("attach_file", attach(&path)).await;
    let files = app.detail(tasks::BARE).await.attachments;
    assert_eq!(files[0].name, "notes.txt");
}

#[tokio::test]
async fn a_folder_that_is_not_empty_stays() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    let why = agent.fail("delete_folder", json!({ "folder": folders::ARCHIVE.0 })).await;
    assert_eq!(why, "This folder cannot be deleted. It is a space, or it is not empty.");
    let made =
        agent.get("create_folder", json!({ "title": "Trials", "parent": "Harbor Drone" })).await;
    let id = made["created_folders"][0].clone();
    agent.get("rename_folder", json!({ "folder": id, "title": "Sea trials" })).await;
    agent.get("delete_folder", json!({ "folder": "Sea trials" })).await;
    agent.get("restore_folder", json!({ "folder": id })).await;
    let catalog = app.backend.catalog();
    assert!(catalog.folders.values().any(|folder| folder.title == "Sea trials"));
}

#[tokio::test]
async fn weekends_count_if_the_agent_says_so() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    let id = tasks::BARE;
    for (part, start, due) in [
        // A Saturday, and then a Friday of the week after.
        (json!({ "start": "2027-01-09", "work_on_weekends": true }), "2027-01-09", "2027-01-09"),
        (json!({ "start": "2027-01-04", "due": "2027-01-08" }), "2027-01-04", "2027-01-08"),
        (json!({ "due": "2027-01-15", "work_on_weekends": true }), "2027-01-04", "2027-01-15"),
        // A Sunday, and the task goes on counting weekends.
        (json!({ "due": "2027-01-10", "duration": "3d" }), "2027-01-08", "2027-01-10"),
    ] {
        agent.get("update_tasks", update(id, part)).await;
        let schedule = app.detail(id).await.task.schedule;
        assert_eq!(schedule.start().unwrap().to_string(), start);
        assert_eq!(schedule.due().unwrap().to_string(), due);
    }
}

#[tokio::test]
async fn new_tasks_stand_in_the_order_in_which_they_were_given() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    let new: Vec<Value> =
        (1..=3).map(|n| json!({ "title": format!("Step {n}"), "folder": 11 })).collect();
    let done = agent.get("create_tasks", json!({ "tasks": new })).await;
    let titles = |answer: &Value| -> Vec<String> {
        let tasks = answer["tasks"].as_array().unwrap().iter();
        tasks.map(|task| task["title"].as_str().unwrap().to_owned()).collect()
    };
    let steps = ["Step 1", "Step 2", "Step 3"];
    let query = json!({ "folder": 11, "text": "Step" });
    let found = agent.get("query_tasks", query).await;
    assert_eq!(titles(&found)[..3], steps);
    for (id, title) in done["created"].as_array().unwrap().iter().zip(steps) {
        assert_eq!(app.detail(TaskId(id.as_i64().unwrap())).await.task.title, title);
    }
}

#[tokio::test]
async fn a_value_that_nobody_can_choose_any_more_may_stay() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    let set = |values: Value| update(tasks::ODD_FIELD_VALUES, json!({ "fields": values }));
    let both = json!({ "Platforms": ["Estuary Mapper", "Rowing boat", "Harbor Drone"] });
    agent.get("update_tasks", set(both)).await;
    let elsewhere = json!({ "fields": { "Platforms": ["Rowing boat"] } });
    agent.fail("update_tasks", update(tasks::BARE, elsewhere)).await;
}

#[tokio::test]
async fn a_text_that_was_read_as_html_can_be_given_back() {
    let app = App::open().await;
    let mut agent = app.agent(free()).await;
    let id = tasks::BARE;
    agent.get("update_tasks", update(id, json!({ "description": "Don't call Q&A" }))).await;
    let read = json!({ "ids": [id.0], "format": "html" });
    let task = agent.get("get_tasks", read.clone()).await["tasks"][0].clone();
    let text = format!("{} again", task["description"].as_str().unwrap());
    let part = json!({ "description": text, "description_version": task["description_version"] });
    agent.get("update_tasks", update(id, part)).await;
    let read = json!({ "ids": [id.0] });
    let task = agent.get("get_tasks", read).await["tasks"][0].clone();
    assert_eq!(task["description"], "Don't call Q&A again");
}
