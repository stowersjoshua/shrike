use demo::known::{fields, folders, people, tasks};
use demo::{Clock, DataSet, DemoBackend, Options, Sending};
use mcp::{Access, Kind};
use model::{Backend, Edit, Scope, SyncPhase};
use serde_json::{Value, json};

use crate::support::{App, allowed, ids};

#[tokio::test]
async fn cap_agents__read_tasks_are_found_by_what_they_are() {
    let app = App::open().await;
    let mut agent = app.agent(Access::default()).await;
    let set = app.backend.tasks(Scope::Folder(folders::ESTUARY_MAPPER)).await.unwrap();
    let expect = |test: &dyn Fn(&model::Task) -> bool| {
        let mut ids: Vec<i64> =
            set.tasks.iter().filter(|task| test(task)).map(|task| task.id.0).collect();
        ids.sort_unstable();
        assert!(!ids.is_empty(), "nothing to find");
        ids
    };
    let folder = "Field Robotics / Programs / Estuary Mapper";
    let all = agent.get("query_tasks", json!({ "folder": folder, "limit": 500 })).await;
    assert_eq!(ids(&all), expect(&|_| true));

    let mine = json!({ "folder": 12, "assignee": ["me"], "limit": 500 });
    let is_mine = |task: &model::Task| task.assignees.contains(&people::RAVI);
    assert_eq!(ids(&agent.get("query_tasks", mine).await), expect(&is_mine));

    let nobody = json!({ "folder": "Estuary Mapper", "assignee": "nobody", "limit": 500 });
    let is_nobodys = |task: &model::Task| task.assignees.is_empty();
    assert_eq!(ids(&agent.get("query_tasks", nobody).await), expect(&is_nobodys));

    let done = json!({ "folder": 12, "status_group": ["completed"], "limit": 500 });
    let is_done = |task: &model::Task| task.completed.is_some();
    assert_eq!(ids(&agent.get("query_tasks", done).await), expect(&is_done));

    let field = json!({ "folder": 12, "with": ["Budget"], "limit": 500 });
    let budget = demo::known::fields::BUDGET;
    let has_budget = |task: &model::Task| task.fields.contains_key(&budget);
    assert_eq!(ids(&agent.get("query_tasks", field).await), expect(&has_budget));

    let below = json!({ "parent": tasks::AIRFRAME.0 });
    let subtasks = app.detail(tasks::AIRFRAME).await.subtasks.len();
    assert_eq!(agent.get("query_tasks", below).await["total"], subtasks);
}

#[tokio::test]
async fn cap_agents__read_all_tasks_of_all_folders_come_once() {
    let app = App::open().await;
    let mut agent = app.agent(Access::default()).await;
    let mut found = Vec::new();
    let mut offset = json!(0);
    let mut total = Value::Null;
    while !offset.is_null() {
        let page = agent
            .get("query_tasks", json!({ "offset": offset, "limit": 40, "sort": "-due" }))
            .await;
        found.extend(ids(&page));
        total = page["total"].clone();
        offset = page["next_offset"].clone();
    }
    assert_eq!(total, json!(found.len()));
    let before = found.len();
    found.sort_unstable();
    found.dedup();
    assert_eq!(found.len(), before);
    assert!(found.contains(&tasks::THREE_FOLDERS.0));
}

#[tokio::test]
async fn cap_agents__read_tasks_can_be_counted_and_added_up() {
    let app = App::open().await;
    let mut agent = app.agent(Access::default()).await;
    let query = json!({ "folder": 12, "group_by": "status", "sum": ["Budget"] });
    let answer = agent.get("query_tasks", query).await;
    let groups = answer["groups"].as_array().unwrap();
    let count: i64 = groups.iter().map(|group| group["tasks"].as_i64().unwrap()).sum();
    assert_eq!(json!(count), answer["total"]);
    let sum: f64 = groups.iter().map(|group| group["sum"]["Budget"].as_f64().unwrap()).sum();
    let all = answer["sum"]["Budget"].as_f64().unwrap();
    assert!(all != 0.0 && (sum - all).abs() < 0.01, "{answer}");
}

#[tokio::test]
async fn cap_agents__read_a_task_with_everything() {
    let app = App::open().await;
    let mut agent = app.agent(Access::default()).await;
    let wanted = [tasks::SHORELINE_DRIFT.0, tasks::EVERY_FIELD.0, tasks::EVERY_APPROVAL.0, 9999];
    let answer = agent.get("get_tasks", json!({ "ids": wanted })).await;
    assert_eq!(answer["not_found"], json!([9999]));
    let task = &answer["tasks"][0];
    let detail = app.detail(tasks::SHORELINE_DRIFT).await;
    assert_eq!(task["title"], detail.task.title);
    assert_eq!(task["comments"].as_array().unwrap().len(), detail.comments.len());
    assert_eq!(task["links"].as_array().unwrap().len(), detail.links.len());
    // Whoever replaced it by this text would delete its links and tables.
    assert_eq!(task["description_version"], json!(null));
    assert!(!task["description"].as_str().unwrap().contains('<'));
    assert_eq!(answer["folders"]["11"], "Field Robotics / Programs / Harbor Drone");

    let detail = app.detail(tasks::EVERY_FIELD).await;
    let fields = answer["tasks"][1]["fields"].as_object().unwrap();
    assert_eq!(fields.len(), detail.task.fields.len());
    assert!(answer["tasks"][2]["approvals"].as_array().unwrap().len() > 2);
}

#[tokio::test]
async fn cap_agents__read_goes_on_offline_with_what_was_not_sent() {
    let clock = Clock::fixed();
    let options = Options { sending: Sending::OnRequest, ..Options::default() };
    let app = App::with(DemoBackend::with(DataSet::new(&clock), clock, options)).await;
    app.backend.set_phase(SyncPhase::Offline);
    let mut agent = app.agent(Access::default()).await;
    let edit = Edit::SetTitle(tasks::BARE, "Written on a train".to_owned());
    app.backend.submit(model::EditBatch::one("Rename", edit)).await.unwrap();

    let found = agent.get("query_tasks", json!({ "text": "train written" })).await;
    assert_eq!(ids(&found), [tasks::BARE.0]);
    assert_eq!(found["tasks"][0]["not_sent_yet"], true);
    let status = agent.get("get_status", json!({})).await;
    assert_eq!(status["connection"], "offline, with what was there last");
}

#[tokio::test]
async fn cap_agents__read_every_tool_that_looks_gives_an_answer() {
    let app = App::open().await;
    let mut agent = app.agent(allowed(&Kind::ALL)).await;
    let detail = app.detail(tasks::MANY_ATTACHMENTS).await;
    let file = detail.attachments[0].id.0;
    for (tool, arguments) in [
        ("get_status", json!({})),
        ("list_folders", json!({ "under": "Platform", "depth": 1 })),
        ("list_people", json!({ "text": "mar" })),
        ("list_workflows", json!({})),
        ("list_fields", json!({})),
        ("query_tasks", json!({ "due": "this_week" })),
        ("query_tasks", json!({ "due": { "from": "2027-01-01", "to": "2027-02-01" } })),
        ("query_tasks", json!({ "fields": { "Budget": { "at_least": 100 } } })),
        ("query_tasks", json!({ "columns": ["fields", "links", "url", "author"] })),
        ("get_tasks", json!({ "ids": [tasks::RICH_DESCRIPTION.0], "format": "html" })),
        ("search", json!({ "text": "harbor" })),
        ("get_file", json!({ "task": tasks::MANY_ATTACHMENTS.0, "file": file })),
        ("list_changes", json!({})),
        ("sync_now", json!({})),
    ] {
        let answer = agent.get(tool, arguments).await;
        assert!(!answer.is_null(), "{tool}");
    }
}

#[tokio::test]
async fn a_mistake_is_explained() {
    let app = App::open().await;
    let mut agent = app.agent(Access::default()).await;
    for (tool, arguments, part) in [
        ("query_tasks", json!({ "folder": "Harbor Done" }), "no folder"),
        ("query_tasks", json!({ "assignee": ["Mara"] }), "Similar"),
        ("query_tasks", json!({ "owner": 1 }), "no argument owner"),
        ("query_tasks", json!({ "due": "someday" }), "overdue"),
        ("query_tasks", json!({ "columns": ["color"] }), "There are status"),
        ("query_tasks", json!({ "status": ["Doing"] }), "no status"),
        ("get_tasks", json!({}), "ids is missing"),
        ("get_file", json!({ "task": 101, "file": 1_000_000 }), "has no file"),
    ] {
        let why = agent.fail(tool, arguments).await;
        assert!(why.contains(part), "{why}");
    }
}

#[tokio::test]
async fn a_task_that_nobody_opened_says_what_may_be_missing() {
    let app = App::open().await;
    let mut agent = app.agent(Access::default()).await;
    let answer = agent.get("get_tasks", json!({ "ids": [tasks::DETAIL_NOT_LOADED.0] })).await;
    assert!(answer["tasks"][0]["incomplete"].is_string());

    // Descriptions come after everything else, so this one may only not be here yet.
    let ask = json!({ "ids": [tasks::DETAIL_NOT_LOADED.0], "parts": ["description"],
                      "format": "html" });
    let clear = Edit::SetDescription(tasks::DETAIL_NOT_LOADED, String::new());
    app.backend.colleague(demo::known::people::MARA, &clear).unwrap();
    let answer = agent.get("get_tasks", ask).await;
    let task = &answer["tasks"][0];
    assert_eq!(task["description_version"], json!(null));
    let missing = task["description_is_missing"].as_str().unwrap();
    assert!(missing.contains("has not read the description"), "{task}");
    // Whoever has read it knows that there is none.
    let known = agent.get("get_tasks", json!({ "ids": [tasks::BARE.0], "format": "html" })).await;
    let task = &known["tasks"][0];
    assert!(task["description_version"].is_string(), "{task}");
    assert_eq!(task.get("description_is_missing"), None);
}

#[tokio::test]
async fn cap_agents__read_groups_with_the_same_name_are_one() {
    let app = App::open().await;
    let mut agent = app.agent(Access::default()).await;
    let answer = agent.get("query_tasks", json!({ "group_by": "status" })).await;
    let groups = answer["groups"].as_array().unwrap();
    let mut names: Vec<&str> = groups.iter().map(|group| group["is"].as_str().unwrap()).collect();
    names.sort_unstable();
    let all = names.len();
    names.dedup();
    assert_eq!(names.len(), all, "{answer}");
    let count: i64 = groups.iter().map(|group| group["tasks"].as_i64().unwrap()).sum();
    assert_eq!(json!(count), answer["total"]);
    // The same tasks as the filter finds.
    for group in groups.iter().filter(|group| group["is"] != "Unknown status") {
        let ask = json!({ "status": [group["is"]], "limit": 1 });
        assert_eq!(agent.get("query_tasks", ask).await["total"], group["tasks"], "{group}");
    }
}

#[tokio::test]
async fn cap_agents__read_what_is_not_kept_here_is_not_counted_as_nothing() {
    let app = App::open().await;
    app.backend.set_synced(vec![folders::PLATFORM]).await.unwrap();
    let mut agent = app.agent(Access::default()).await;
    let found = agent.get("query_tasks", json!({ "folder": folders::HARBOR_DRONE.0 })).await;
    assert_eq!(found["not_kept_on_this_computer"][0], "Field Robotics / Programs / Harbor Drone");
    let listed = agent.get("list_folders", json!({ "text": "Harbor Drone" })).await;
    let row = &listed["folders"][0];
    assert_eq!((&row["not_kept_on_this_computer"], row.get("open_tasks")), (&json!(true), None));
    let status = agent.get("get_status", json!({})).await;
    assert!(status["not_kept_on_this_computer"].to_string().contains("Field Robotics"));
    let kept = agent.get("query_tasks", json!({ "folder": folders::TELEMETRY.0 })).await;
    assert_eq!(kept.get("not_kept_on_this_computer"), None);
}

#[tokio::test]
async fn numbers_are_compared_as_numbers_or_not_at_all() {
    let app = App::open().await;
    let set = |text: &str| Some(model::FieldValue::Number(text.to_owned()));
    let edit = model::Edit::SetField(tasks::BARE, fields::BUDGET, set("7321.50"));
    app.backend.submit(model::EditBatch::one("Set", edit)).await.unwrap();
    let mut agent = app.agent(Access::default()).await;
    let query = json!({ "fields": { "Budget": [7321.5, 9.25] } });
    assert_eq!(ids(&agent.get("query_tasks", query).await), [tasks::BARE.0]);
    for wrong in [
        json!({ "sum": ["Risk score"] }),
        json!({ "fields": { "Risk score": { "at_least": 1 } } }),
        json!({ "sum": ["Platforms"] }),
    ] {
        let why = agent.fail("query_tasks", wrong).await;
        assert!(why.contains("no numbers"), "{why}");
    }
    let why = agent.fail("query_tasks", json!({ "folder": "Sprint #12" })).await;
    assert!(why.contains("There is no folder"), "{why}");
}
