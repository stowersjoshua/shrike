//! Repairs of the real data whose way back the rows of now or of the snapshot do not tell.
#![expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]

use api::Request;
use api::request::TaskChange;
use mcp::Access;
use model::{SnapshotId, TakenBy, TaskDetail};
use serde_json::{Value, json};

use super::accounts::Office;
use super::agents::{Agent, free, is_sent_by_now};
use super::*;

fn take(backend: &LocalBackend) -> SnapshotId {
    wait(backend.take_snapshot(String::new(), TakenBy::User)).unwrap().id
}

fn detail(backend: &LocalBackend, id: TaskId) -> TaskDetail {
    wait(backend.detail(id)).unwrap()
}

fn put_back(agent: &Agent, snapshot: SnapshotId, tasks: &[TaskId], folders: &[FolderId]) -> Value {
    let (tasks, folders): (Vec<i64>, Vec<i64>) =
        (tasks.iter().map(|id| id.0).collect(), folders.iter().map(|id| id.0).collect());
    agent.get("put_back", json!({ "snapshot": snapshot.0, "ids": tasks, "folders": folders }))
}

fn compare(agent: &Agent, snapshot: SnapshotId) -> Value {
    agent.get("compare_snapshot", json!({ "snapshot": snapshot.0 }))
}

fn break_title(agent: &Agent, id: TaskId) {
    agent.get("update_tasks", json!({ "tasks": [{ "id": id.0, "title": "Broken" }] }));
}

#[test]
fn cap_snapshots__repair_leaves_a_link_into_a_space_that_was_not_kept() {
    let bench = Bench::new();
    let (_accounts, backend) = bench.synced();
    let agent = Agent::new(&bench.dir, &backend, free());
    let (boatyard, garden) = (folder(&backend, "Boatyard"), folder(&backend, "Garden"));
    let sand = find(&backend, "Sand the hull").unwrap();
    let beans = titles(&backend, garden)[0].0;
    let dates = json!({ "id": beans.0, "start": "2026-04-06", "due": "2026-04-07" });
    agent.get("update_tasks", json!({ "tasks": [dates] }));
    agent.get("change_links", json!({ "add": [{ "first": sand.0, "then": beans.0 }] }));
    is_sent_by_now(&backend);
    let has_link = || detail(&backend, sand).links.iter().any(|(link, _)| link.successor == beans);
    assert!(has_link());
    let with = take(&backend);
    let keep = |spaces: Vec<FolderId>| wait(backend.set_synced(spaces)).unwrap();
    keep(vec![boatyard]);
    until(&backend, "the garden has left", || titles(&backend, garden).is_empty() && !has_link());
    // Nobody has removed the link.
    let found = compare(&agent, with);
    assert_eq!(found["total"], 0, "{found}");

    let without = take(&backend);
    keep(vec![boatyard, garden]);
    until(&backend, "the garden is back", has_link);
    // Nobody has made it either.
    let found = compare(&agent, without);
    assert_eq!(found["total"], 0, "{found}");
    break_title(&agent, sand);
    put_back(&agent, without, &[sand], &[]);
    is_sent_by_now(&backend);
    assert_eq!(detail(&backend, sand).task.title, "Sand the hull");
    assert!(has_link());
}

/// Paint the hull > Buy paint > Compare prices.
fn three_levels(backend: &LocalBackend, agent: &Agent) -> [TaskId; 3] {
    let [paint, buy] = ["Paint the hull", "Buy paint"].map(|title| find(backend, title).unwrap());
    let new = json!({ "tasks": [{ "title": "Compare prices", "parent": buy.0 }] });
    agent.get("create_tasks", new);
    is_sent_by_now(backend);
    [paint, buy, find(backend, "Compare prices").unwrap()]
}

#[test]
fn cap_snapshots__repair_puts_nothing_below_a_task_that_is_nowhere() {
    let mut bench = Bench::new();
    let (_accounts, backend) = bench.synced();
    let agent = Agent::new(&bench.dir, &backend, free());
    let every = three_levels(&backend, &agent);
    let [paint, buy, prices] = every;
    let snapshot = take(&backend);
    let _sim = bench.disconnect();
    let ideas = folder(&backend, "Ideas");
    let edits = vec![
        Edit::AddFolder(prices, ideas),
        Edit::RemoveParent(prices, buy),
        Edit::DeleteTask(paint),
    ];
    wait(backend.submit(EditBatch { label: "Test".to_owned(), edits })).unwrap();

    let done = put_back(&agent, snapshot, &[prices], &[]);
    assert!(done["notes"].to_string().contains("Put it back first"), "{done}");
    assert_eq!(detail(&backend, prices).task.folders, [ideas]);
}

#[test]
fn cap_snapshots__repair_what_an_agent_with_limits_has_just_deleted() {
    let mut bench = Bench::new();
    let (_accounts, backend) = bench.synced();
    let free_agent = Agent::new(&bench.dir, &backend, free());
    let every = three_levels(&backend, &free_agent);
    wait(free_agent.host.end());
    let some = Some(vec![folder(&backend, "Restore the dinghy")]);
    let agent = Agent::new(&bench.dir, &backend, Access { folders: some, ..free() });
    let _sim = bench.disconnect();
    // Only the first row is marked as deleted, and the others are in no folder meanwhile.
    agent.get("delete_tasks", json!({ "ids": [every[0].0] }));
    let snapshot = wait(backend.snapshots()).unwrap()[0].id;
    let found = compare(&agent, snapshot);
    assert_eq!(found["count"]["deleted"], 3, "{found}");
    let done = put_back(&agent, snapshot, &every[..1], &[]);
    assert!(done.get("change").is_some(), "{done}");
    let dinghy = folder(&backend, "Restore the dinghy");
    let there = titles(&backend, dinghy);
    assert!(every.iter().all(|id| there.iter().any(|(there, _)| there == id)), "{there:?}");
}

/// A task that an agent moves below another one, and then deletes with that.
fn repair_what_went_along(is_sent: bool) {
    let mut bench = Bench::new();
    let (_accounts, backend) = bench.synced();
    let agent = Agent::new(&bench.dir, &backend, free());
    submit(&backend, new_task(folder(&backend, "Boatyard"), "Plan"));
    is_sent_by_now(&backend);
    let [rack, plan] = ["Build an oar rack", "Plan"].map(|t| find(&backend, t).unwrap());
    let before = detail(&backend, rack).task;
    let snapshot = take(&backend);
    let offline = (!is_sent).then(|| bench.disconnect());
    let send = || {
        if is_sent {
            is_sent_by_now(&backend);
        }
    };
    let update = json!({ "tasks": [{ "id": rack.0, "add_parents": [plan.0],
        "remove_from_folders": before.folders.iter().map(|id| id.0).collect::<Vec<_>>() }] });
    agent.get("update_tasks", update);
    send();
    agent.get("delete_tasks", json!({ "ids": [plan.0] }));
    send();

    let found = compare(&agent, snapshot);
    let rows = found["tasks"].as_array().unwrap();
    let row = rows.iter().find(|row| row["id"] == rack.0).unwrap();
    assert_eq!(row["is"], "deleted", "{found}");
    // Without a question, because the agent has deleted both.
    let done = put_back(&agent, snapshot, &[rack], &[]);
    assert!(!done["notes"].to_string().contains("create_tasks"), "{done}");
    send();
    put_back(&agent, snapshot, &[rack, plan], &[]);
    send();
    put_back(&agent, snapshot, &[rack, plan], &[]);
    if let Some(sim) = offline {
        bench.reconnect(sim);
    }
    is_sent_by_now(&backend);
    let after = detail(&backend, rack).task;
    assert_eq!((after.folders, after.parents), (before.folders, before.parents));
    let found = compare(&agent, snapshot);
    assert_eq!(found["total"], 0, "{found}");
}

#[test]
fn cap_snapshots__repair_what_was_deleted_with_another_task() {
    repair_what_went_along(true);
}

#[test]
fn cap_snapshots__repair_what_was_just_deleted_with_another_task() {
    repair_what_went_along(false);
}

#[test]
fn cap_snapshots__repair_folders_where_they_were_last() {
    let bench = Bench::new();
    let (_accounts, backend) = bench.synced();
    let agent = Agent::new(&bench.dir, &backend, free());
    let [first, second, moved] = {
        let mut sim = bench.sim();
        let first = sim.outside().create_folder(&bench.ids.boatyard, "First").unwrap();
        let second = sim.outside().create_folder(&bench.ids.boatyard, "Second").unwrap();
        let moved = sim.outside().create_folder(&first, "Moved").unwrap();
        [first, second, moved]
    };
    let has = |title: &str| backend.catalog().folders.values().any(|one| one.title == title);
    until(&backend, "the folders are here", || {
        backend.sync_now();
        has("First") && has("Second") && has("Moved")
    });
    let [_, into, id] = ["First", "Second", "Moved"].map(|title| folder(&backend, title));
    let sand = find(&backend, "Sand the hull").unwrap();
    let snapshot = take(&backend);
    bench.sim().outside().move_folder(&moved, &second).unwrap();
    until(&backend, "it was moved", || {
        backend.sync_now();
        backend.catalog().folders[&id].parents == [into]
    });
    let _unused = first;
    agent.get("delete_folder", json!({ "folder": id.0 }));
    is_sent_by_now(&backend);
    agent.get("delete_folder", json!({ "folder": into.0 }));
    is_sent_by_now(&backend);
    break_title(&agent, sand);

    // The one of then is there, but it does not come back into that.
    let done = put_back(&agent, snapshot, &[sand], &[id]);
    assert!(done["notes"].to_string().contains("Put that back as well"), "{done}");
    assert_eq!(detail(&backend, sand).task.title, "Sand the hull");
    assert!(!has("Moved"));
    let done = put_back(&agent, snapshot, &[], &[id, into]);
    assert!(done.get("change").is_some(), "{done}");
    is_sent_by_now(&backend);
    assert_eq!(backend.catalog().folders[&id].parents, [into]);
}

#[test]
fn cap_snapshots__repair_of_a_folder_tells_which_tasks_come_back() {
    let bench = Bench::new();
    let (_accounts, backend) = bench.synced();
    let agent = Agent::new(&bench.dir, &backend, free());
    let dinghy = folder(&backend, "Restore the dinghy");
    let before = titles(&backend, dinghy);
    let snapshot = take(&backend);
    bench.sim().outside().delete_folder(&bench.ids.dinghy).unwrap();
    until(&backend, "the folder is gone", || {
        backend.sync_now();
        !backend.catalog().folders.contains_key(&dinghy) && find(&backend, "Launch").is_none()
    });
    // Some are in another folder as well.
    let there = titles(&backend, folder(&backend, "Boatyard"));
    let gone: Vec<_> = before.into_iter().filter(|task| !there.contains(task)).collect();
    let questions = agent.host.questions();
    let details = std::thread::scope(|scope| {
        let asked = scope.spawn(|| {
            let question = wait(questions.recv()).unwrap();
            let details = question.details.clone();
            question.answer(true);
            details
        });
        put_back(&agent, snapshot, &[], &[dinghy]);
        asked.join().unwrap()
    });
    let expected = format!("“Restore the dinghy” and the {} tasks in it", gone.len());
    assert!(details[0].contains(&expected), "{details:?}");
    until(&backend, "all are back", || {
        backend.sync_now();
        let there = titles(&backend, dinghy);
        gone.iter().all(|task| there.contains(task))
    });
}

#[test]
fn cap_snapshots__first_is_taken_without_a_connection() {
    let office = Office::new();
    let (accounts, backend) = office.signed_in();
    wait(accounts.close()).unwrap();
    drop((accounts, backend));
    office.keyring.stop(&office.bus);

    let (_accounts, backend) = ready(office.start());
    until(&backend, "the missing keyring is reported", || is_failed(&backend).is_some());
    let agent = Agent::new(&office.dir, &backend, free());
    let task = find(&backend, "Buy paint").unwrap();
    break_title(&agent, task);
    let snapshots = wait(backend.snapshots()).unwrap();
    assert_eq!(snapshots.len(), 1);
    put_back(&agent, snapshots[0].id, &[task], &[]);
    assert_eq!(detail(&backend, task).task.title, "Buy paint");
}

#[test]
fn cap_snapshots__repair_a_folder_that_is_in_no_space() {
    let bench = Bench::new();
    let (_accounts, backend) = bench.synced();
    let agent = Agent::new(&bench.dir, &backend, free());
    {
        let mut sim = bench.sim();
        let root = sim.world().root_folder().clone();
        sim.outside().create_folder(&root, "Shed").unwrap();
    }
    let has = || backend.catalog().folders.values().any(|one| one.title == "Shed");
    until(&backend, "the folder is here", || {
        backend.sync_now();
        has()
    });
    let shed = folder(&backend, "Shed");
    let snapshot = take(&backend);
    agent.get("delete_folder", json!({ "folder": shed.0 }));
    is_sent_by_now(&backend);
    assert!(!has());
    let done = put_back(&agent, snapshot, &[], &[shed]);
    assert!(done.get("change").is_some(), "{done}");
    is_sent_by_now(&backend);
    assert!(has());
}

#[test]
fn cap_snapshots__repair_counts_nothing_that_had_left_before() {
    let bench = Bench::new();
    let (_accounts, backend) = bench.synced();
    let agent = Agent::new(&bench.dir, &backend, free());
    let [paint, buy] = ["Paint the hull", "Buy paint"].map(|t| find(&backend, t).unwrap());
    wait(backend.set_synced(vec![folder(&backend, "Boatyard")])).unwrap();
    let snapshot = take(&backend);
    let change = TaskChange {
        add_parents: vec![bench.ids.garden.clone()],
        remove_super_tasks: vec![bench.ids.paint.clone()],
        ..TaskChange::default()
    };
    let request = Request::UpdateTask { id: bench.ids.buy_paint.clone(), change };
    bench.sim().outside().request(&request).unwrap();
    until(&backend, "it has left", || {
        backend.sync_now();
        wait(backend.detail(buy)).is_err()
    });
    agent.get("delete_tasks", json!({ "ids": [paint.0] }));
    is_sent_by_now(&backend);
    let found = compare(&agent, snapshot);
    let rows = found["tasks"].as_array().unwrap();
    let is = |id: TaskId| rows.iter().find(|row| row["id"] == id.0).unwrap()["is"].clone();
    assert_eq!([is(paint), is(buy)], ["deleted", "gone"], "{found}");
    // Nobody is asked, because the agent has deleted all that comes back.
    put_back(&agent, snapshot, &[paint], &[]);
}

#[test]
fn cap_snapshots__compare_calls_an_own_task_deleted_with_the_one_above() {
    let mut bench = Bench::new();
    let (_accounts, backend) = bench.synced();
    let agent = Agent::new(&bench.dir, &backend, free());
    let paint = find(&backend, "Paint the hull").unwrap();
    let new = json!({ "title": "Stir", "parent": paint.0, "assignees": ["me"] });
    agent.get("create_tasks", json!({ "tasks": [new] }));
    is_sent_by_now(&backend);
    let stir = find(&backend, "Stir").unwrap();
    let snapshot = take(&backend);
    let _sim = bench.disconnect();
    agent.get("delete_tasks", json!({ "ids": [paint.0] }));
    let found = compare(&agent, snapshot);
    let rows = found["tasks"].as_array().unwrap();
    let row = rows.iter().find(|row| row["id"] == stir.0).unwrap();
    assert_eq!((&row["is"], &row["with"]), (&json!("deleted"), &json!(paint.0)), "{found}");
}
