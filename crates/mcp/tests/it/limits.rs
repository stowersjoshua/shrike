//! What an agent does not see.

use demo::known::{folders, people, tasks};
use mcp::{Access, Kind, Rule};
use model::{Backend, Edit, EditBatch, Scope, TaskId};
use serde_json::{Value, json};

use crate::support::{Agent, App, free, ids};

/// Uses every tool that looks, as widely as it goes, and gives all that it says.
async fn everything(agent: &mut Agent, words: &[&str], some: &[TaskId]) -> String {
    let mut all = String::new();
    let every = json!(["status", "assignees", "folders", "parents", "links", "author", "type"]);
    let mut calls = vec![
        ("get_status", json!({})),
        ("list_folders", json!({ "limit": 1000 })),
        ("query_tasks", json!({ "limit": 500, "columns": every })),
        ("query_tasks", json!({ "group_by": "folders" })),
        ("query_tasks", json!({ "group_by": "title" })),
    ];
    for word in words {
        calls.push(("search", json!({ "text": word, "limit": 200 })));
        calls.push(("query_tasks", json!({ "text": word })));
        calls.push(("list_folders", json!({ "text": word })));
    }
    for ids in some.chunks(10) {
        let ids: Vec<i64> = ids.iter().map(|id| id.0).collect();
        calls.push(("get_tasks", json!({ "ids": ids, "format": "html" })));
    }
    for (tool, arguments) in calls {
        all += &match agent.call(tool, arguments).await {
            Ok(answer) => answer.to_string(),
            Err(why) => why,
        };
        all.push('\n');
    }
    all
}

#[tokio::test]
async fn cap_agents__sight_nothing_tells_of_other_folders() {
    let app = App::open().await;
    let access = Access { folders: Some(vec![folders::HARBOR_DRONE]), ..Access::default() };
    let mut agent = app.agent(access).await;
    let seen = app.backend.tasks(Scope::Folder(folders::HARBOR_DRONE)).await.unwrap().tasks;
    let mut expected: Vec<i64> = seen.iter().map(|task| task.id.0).collect();
    expected.sort_unstable();
    let all = agent.get("query_tasks", json!({ "limit": 500 })).await;
    assert_eq!(ids(&all), expected);

    let mut hidden = Vec::new();
    for root in app.backend.catalog().spaces.clone() {
        let tasks = app.backend.tasks(Scope::Folder(root)).await.unwrap().tasks;
        hidden.extend(tasks.into_iter().filter(|task| !expected.contains(&task.id.0)));
    }
    assert!(hidden.len() > 50);
    let ids: Vec<TaskId> = seen.iter().chain(&hidden).map(|task| task.id).collect();
    let words = ["a", "e", "estuary", "sensor", "budget", "review"];
    let all = everything(&mut agent, &words, &ids).await;
    for task in hidden.iter().filter(|task| task.title.len() > 12) {
        assert!(!all.contains(&task.title), "{}", task.title);
    }
    for folder in ["Field Robotics", "Programs", "Estuary Mapper", "Platform", "Operations"] {
        assert!(!all.contains(&format!("{folder} /")), "{folder}");
        assert!(!all.contains(&format!("\"{folder}\"")), "{folder}");
    }
    assert!(all.contains("Harbor Drone"));

    // One that is hidden looks like one that does not exist.
    let hidden = agent.fail("query_tasks", json!({ "folder": "Estuary Mapper" })).await;
    let missing = agent.fail("query_tasks", json!({ "folder": "Estuary Nothing" })).await;
    assert_eq!(hidden.replace("Mapper", "Nothing"), missing);
}

#[tokio::test]
async fn cap_agents__sight_only_tasks_of_the_user() {
    let app = App::open().await;
    let access = Access { only_mine: true, ..Access::default() };
    let mut agent = app.agent(access).await;
    let answer = agent.get("query_tasks", json!({ "limit": 500 })).await;
    assert!(answer["total"].as_i64().unwrap() > 3);
    for id in ids(&answer) {
        let task = app.detail(TaskId(id)).await.task;
        assert!(task.assignees.contains(&people::RAVI));
    }
    // The numbers beside the folders would count the others.
    let folders = agent.get("list_folders", json!({})).await;
    assert!(!folders.to_string().contains("open_tasks"));
    let other = agent.get("get_tasks", json!({ "ids": [tasks::BARE.0] })).await;
    assert_eq!(other, json!({ "not_found": [tasks::BARE.0] }));
}

/// Puts words where only one kind of text has them.
async fn mark(app: &App) {
    let task = tasks::BARE;
    let edits = vec![
        Edit::SetDescription(task, "zirconium".to_owned()),
        Edit::AddComment { task, markup: "yttrium".to_owned(), reply_to: None },
        Edit::SetField(
            task,
            demo::known::fields::SUPPLIER_REF,
            Some(model::FieldValue::Text("xenon".to_owned())),
        ),
    ];
    let batch = EditBatch { label: "Mark".to_owned(), edits };
    app.backend.submit(batch).await.unwrap();
    let path = app.backend.keep_file("wolfram.txt".to_owned(), vec![1]).await.unwrap();
    let edit = Edit::AddAttachment { task, path };
    app.backend.submit(EditBatch::one("Attach", edit)).await.unwrap();
}

#[tokio::test]
async fn cap_agents__sight_parts_of_a_task_can_be_hidden() {
    let words = ["zirconium", "yttrium", "xenon", "wolfram"];
    let free = Access::default();
    let cases = [
        (Access { descriptions: false, ..free.clone() }, "zirconium"),
        (Access { comments: false, ..free.clone() }, "yttrium"),
        (Access { fields: false, ..free.clone() }, "xenon"),
        (Access { files: false, ..free.clone() }, "wolfram"),
    ];
    let app = App::open().await;
    mark(&app).await;
    let mut agent = app.agent(free).await;
    let look = json!({ "ids": [tasks::BARE.0] });
    let open = agent.get("get_tasks", look.clone()).await.to_string();
    for word in words {
        assert!(open.contains(word), "{word}: {open}");
    }
    for (access, hidden) in cases {
        let mut agent = app.agent(access).await;
        let mut all = agent.get("get_tasks", look.clone()).await.to_string();
        all += &agent.get("query_tasks", json!({ "text": "", "limit": 500 })).await.to_string();
        for word in words {
            let found = agent.get("search", json!({ "text": word })).await;
            // To find the task by a hidden word would tell that it is in there.
            assert!(word != hidden || found["total"] == 0, "{word}: {found}");
            all += &found["found"].to_string();
        }
        assert!(!all.contains(hidden), "{hidden}");
    }
}

#[tokio::test]
async fn cap_agents__sight_a_hidden_custom_field_cannot_be_guessed() {
    let app = App::open().await;
    let mut agent = app.agent(Access { fields: false, ..free() }).await;
    assert!(!agent.tools().await.contains(&"list_fields".to_owned()));
    for arguments in [
        json!({ "fields": { "Budget": 100 } }),
        json!({ "sort": "Budget" }),
        json!({ "group_by": "Budget" }),
        json!({ "columns": ["Budget"] }),
        json!({ "columns": ["fields"] }),
        json!({ "sum": ["Budget"] }),
        json!({ "with": ["Budget"] }),
    ] {
        let why = agent.fail("query_tasks", arguments).await;
        assert!(why.contains("custom field"), "{why}");
    }
    let set = json!({ "tasks": [{ "id": tasks::BARE.0, "fields": { "Budget": 1 } }] });
    agent.fail("update_tasks", set).await;
}

#[tokio::test]
async fn cap_agents__sight_the_file_of_a_hidden_task_stays_hidden() {
    let app = App::open().await;
    let access = Access { folders: Some(vec![folders::HARBOR_DRONE]), ..Access::default() };
    let mut agent = app.agent(access).await;
    let file = app.detail(tasks::MANY_ATTACHMENTS).await.attachments[0].id.0;
    let other = tasks::AIRFRAME.0;
    let hidden = json!({ "task": tasks::MANY_ATTACHMENTS.0, "file": file });
    assert!(agent.fail("get_file", hidden).await.contains("no task"));
    agent.fail("get_file", json!({ "task": other, "file": file })).await;
}

#[tokio::test]
async fn cap_agents__sight_a_refusal_does_not_tell_what_is_hidden() {
    let app = App::open().await;
    let access = Access { folders: Some(vec![folders::HARBOR_DRONE]), ..free() };
    let mut agent = app.agent(access).await;
    let hidden = tasks::BARE.0;
    for (tool, arguments) in [
        ("update_tasks", json!({ "tasks": [{ "id": hidden, "title": "x" }] })),
        ("delete_tasks", json!({ "ids": [hidden] })),
        ("restore_tasks", json!({ "ids": [hidden] })),
        ("add_comment", json!({ "task": hidden, "text": "x" })),
        ("change_links", json!({ "add": [{ "first": tasks::AIRFRAME.0, "then": hidden }] })),
        (
            "update_tasks",
            json!({ "tasks": [{ "id": tasks::AIRFRAME.0, "place": { "above": hidden } }] }),
        ),
        ("create_tasks", json!({ "tasks": [{ "title": "x", "parent": hidden }] })),
        ("create_tasks", json!({ "tasks": [{ "title": "x", "folder": folders::PLATFORM.0 }] })),
        ("rename_folder", json!({ "folder": folders::PLATFORM.0, "title": "x" })),
    ] {
        let why = agent.fail(tool, arguments.clone()).await;
        let nothing: Value = serde_json::from_str(
            &arguments.to_string().replace(&hidden.to_string(), "7777").replace(":2,", ":7778,"),
        )
        .unwrap();
        let missing = agent.fail(tool, nothing).await;
        let same = missing.replace("7777", &hidden.to_string()).replace("7778", "2");
        assert_eq!(why, same, "{tool}");
    }
}

#[tokio::test]
async fn rules_are_read_anew_with_every_call() {
    let app = App::open().await;
    let (mut agent, id) = app.add("Agent", free()).await;
    let update = json!({ "tasks": [{ "id": tasks::BARE.0, "title": "New" }] });
    agent.get("update_tasks", update).await;
    app.host
        .change(id, |client| {
            client.access.rules.insert(Kind::Text, Rule::Never);
        })
        .await
        .unwrap();
    let update = json!({ "tasks": [{ "id": tasks::BARE.0, "title": "Newer" }] });
    agent.fail("update_tasks", update).await;
    assert_eq!(app.detail(tasks::BARE).await.task.title, "New");
}

fn whether_sent_or_not(mut answer: Value) -> Value {
    let tasks = answer.get_mut("tasks").and_then(Value::as_array_mut);
    for task in tasks.into_iter().flatten() {
        task.as_object_mut().unwrap().remove("not_sent_yet");
    }
    answer
}

#[tokio::test]
async fn cap_agents__sight_hidden_places_do_not_change_an_answer() {
    let app = App::open().await;
    // Also in a hidden folder, and below a hidden task.
    let id = tasks::PILOT_REVIEW;
    let mut access = Access { folders: Some(vec![folders::HARBOR_DRONE]), ..Access::default() };
    access.rules.insert(Kind::Status, Rule::Allow);
    let mut agent = app.agent(access).await;
    let queries = [
        json!({ "parent": tasks::BARE.0 }),
        json!({ "is_subtask": true }),
        json!({ "group_by": "folders" }),
        json!({ "sort": "folders", "limit": 500 }),
        json!({ "without": ["folders"] }),
    ];
    let take = json!({ "tasks": [{ "id": id.0, "remove_from_folders": ["Harbor Drone"] }] });
    let mut before = Vec::new();
    for query in &queries {
        before.push(whether_sent_or_not(agent.get("query_tasks", query.clone()).await));
    }
    let refused = agent.fail("update_tasks", take.clone()).await;
    let edits = vec![Edit::AddFolder(id, folders::ARCHIVE), Edit::AddParent(id, tasks::BARE)];
    app.backend.submit(EditBatch { label: "Move".to_owned(), edits }).await.unwrap();
    for (query, before) in queries.iter().zip(before) {
        let after = whether_sent_or_not(agent.get("query_tasks", query.clone()).await);
        assert_eq!(after, before, "{query}");
    }
    assert_eq!(agent.fail("update_tasks", take).await, refused);
}

#[tokio::test]
async fn cap_agents__sight_a_finished_task_of_the_user_in_no_folder_that_they_see() {
    let clock = demo::Clock::fixed();
    let mut data = demo::DataSet::new(&clock);
    let me = data.catalog.me.unwrap();
    let id = tasks::PILOT_REVIEW;
    let record = data.records.iter_mut().find(|record| record.task.id == id).unwrap();
    // One that the user does not know of.
    record.task.folders = vec![model::FolderId(999_999)];
    record.task.parents.clear();
    record.task.assignees = vec![me];
    let app = App::with(demo::DemoBackend::with(data, clock, demo::Options::default())).await;
    let mut agent = app.agent(Access { only_mine: true, ..free() }).await;
    let all = agent.get("query_tasks", json!({ "limit": 500 })).await;
    assert!(ids(&all).contains(&id.0));
    let done = json!({ "tasks": [{ "id": id.0, "status": "Done" }] });
    let change = json!({ "change": agent.get("update_tasks", done).await["change"] });
    agent.get("get_tasks", json!({ "ids": [id.0] })).await;
    agent.get("undo_change", change).await;

    // Its links are there as well, and can be changed.
    let new = json!({ "tasks": [{ "title": "Next", "folder": folders::HARBOR_DRONE.0,
                                  "assignees": ["me"], "start": "2027-02-01" }] });
    let next = agent.get("create_tasks", new).await["created"][0].clone();
    let dates = json!({ "tasks": [{ "id": id.0, "start": "2027-01-04", "due": "2027-01-05" }] });
    agent.get("update_tasks", dates).await;
    let link = json!({ "add": [{ "first": id.0, "then": next }] });
    agent.get("change_links", link).await;
    let done = json!({ "tasks": [{ "id": id.0, "status": "Done" }] });
    agent.get("update_tasks", done).await;
    for one in [id.0.into(), next] {
        let read = agent.get("get_tasks", json!({ "ids": [one] })).await;
        let link = read["tasks"][0]["links"][0]["link"].clone();
        assert!(link.is_i64(), "{read}");
    }
}

#[tokio::test]
async fn cap_agents__sight_a_limit_to_no_folder_is_told() {
    let app = App::open().await;
    let mut agent = app.agent(Access { change_folders: Some(Vec::new()), ..free() }).await;
    let status = agent.get("get_status", json!({})).await;
    assert_eq!(status["only_in"], "none that you can see");
}
