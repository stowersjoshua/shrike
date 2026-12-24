//! An agent that repairs the real data, with everything between its words and Wrike.
#![expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};

use mcp::{Access, Host, Key, Kind, Rule, Surroundings};
use model::{TakenBy, TaskDetail};
use serde_json::{Value, json};

use super::*;

/// Does everything without a question.
pub(super) fn free() -> Access {
    let rules = Kind::ALL.iter().map(|kind| (*kind, Rule::Allow)).collect();
    Access { rules, ..Access::default() }
}

pub(super) struct Agent {
    pub host: Host,
    socket: PathBuf,
    key: Key,
}

impl Agent {
    pub fn new(dir: &TempDir, backend: &LocalBackend, access: Access) -> Self {
        let around = Surroundings {
            now: Arc::new(|| crate::clock::now().to_zoned_datetime(jiff::tz::TimeZone::UTC)),
            first_weekday: jiff::civil::Weekday::Monday,
            fixed_key: None,
        };
        let host = Host::new(arc(backend.clone()), around);
        wait(host.load()).unwrap();
        let (_, key) = wait(host.add("Agent", access)).unwrap();
        let socket = dir.path().join("own").join("agents");
        host.listen(socket.clone()).unwrap();
        eventually("listening", || std::os::unix::net::UnixStream::connect(&socket).is_ok());
        Self { host, socket, key }
    }

    /// Calls a tool like `shrike mcp` does.
    pub fn get(&self, tool: &str, arguments: Value) -> Value {
        let input = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": tool, "arguments": arguments, "_meta": {
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientCapabilities": {},
            } } });
        let input = format!("{input}\n");
        let mut output = Vec::new();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let key = Some(self.key.text().to_owned());
        let call =
            mcp::bridge::serve(Some(self.socket.clone()), key, input.as_bytes(), &mut output);
        runtime
            .block_on(async { tokio::time::timeout(PATIENCE, call).await })
            .expect("there should be an answer by now")
            .unwrap();
        let answer: Value = serde_json::from_slice(&output).unwrap();
        let text = answer["result"]["content"][0]["text"].as_str().unwrap();
        assert_ne!(answer["result"]["isError"], true, "{tool}: {text}");
        serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_owned()))
    }
}

/// What a snapshot can bring back of a task.
#[derive(Debug, PartialEq)]
struct State {
    /// The title, the status, the dates, the people and the custom fields.
    row: String,
    folders: BTreeSet<FolderId>,
    parents: BTreeSet<TaskId>,
    description: String,
    links: BTreeSet<(TaskId, TaskId, i64)>,
}

fn state(backend: &dyn Backend, id: TaskId) -> State {
    let TaskDetail { task, description, links, .. } = wait(backend.detail(id)).unwrap();
    let dates = (task.schedule.start(), task.schedule.due());
    let fields: BTreeMap<_, _> = task.fields.iter().collect();
    State {
        row: format!("{:?}", (task.title, task.status, dates, task.assignees, fields)),
        folders: task.folders.into_iter().collect(),
        parents: task.parents.into_iter().collect(),
        description,
        links: links.iter().map(|(l, _)| (l.predecessor, l.successor, l.lag)).collect(),
    }
}

pub(super) fn is_sent_by_now(backend: &LocalBackend) {
    until(backend, "everything was sent", || backend.sync_status().pending == 0);
}

fn repair(is_sent: bool) {
    let mut bench = Bench::new();
    let (_accounts, backend) = bench.synced();
    let agent = Agent::new(&bench.dir, &backend, free());
    let every = ["Sand the hull", "Paint the hull", "Buy paint", "Launch"]
        .map(|t| find(&backend, t).unwrap());
    let [sand, paint, buy, launch] = every;
    let look = json!({ "ids": every.map(|id| id.0) });
    agent.get("get_tasks", look);
    // What is not read yet cannot be put back.
    until(&backend, "all was read", || wait(backend.unread(every.to_vec())).unwrap().is_empty());
    let state = |id: TaskId| {
        let mut state = state(&backend, id);
        // See below.
        state.links.retain(|(_, successor, _)| *successor != launch);
        state
    };
    let before = every.map(state);
    let snapshot = wait(backend.take_snapshot(String::new(), TakenBy::User)).unwrap().id.0;
    let offline = (!is_sent).then(|| bench.disconnect());

    let ideas = folder(&backend, "Ideas");
    let update = json!({ "tasks": [{ "id": sand.0, "title": "Broken", "status": "Done",
        "start": "2026-04-01", "due": "2026-04-02", "description": "Broken",
        "description_version": version(&agent, sand),
        "add_to_folders": [ideas.0],
        "remove_from_folders": [folder(&backend, "Restore the dinghy").0] }] });
    agent.get("update_tasks", update);
    agent.get("delete_tasks", json!({ "ids": [paint.0] }));
    if is_sent {
        is_sent_by_now(&backend);
    }

    let compare = json!({ "snapshot": snapshot });
    let found = agent.get("compare_snapshot", compare.clone());
    let row = |id: TaskId| found["tasks"].as_array().unwrap().iter().find(|row| row["id"] == id.0);
    assert_eq!(row(paint).unwrap()["is"], "deleted", "{found}");
    assert_eq!(row(sand).unwrap()["was"]["title"], "Sand the hull", "{found}");
    assert_eq!(row(buy).unwrap()["with"], paint.0, "{found}");
    let mut notes = String::new();
    for round in 0.. {
        assert!(round < 4, "{}", agent.get("compare_snapshot", compare.clone()));
        let back = json!({ "snapshot": snapshot, "ids": every.map(|id| id.0),
            "description_versions": { sand.0.to_string(): version(&agent, sand) } });
        let done = agent.get("put_back", back);
        if is_sent {
            is_sent_by_now(&backend);
        }
        notes = done["notes"].to_string();
        if done.get("change").is_none() {
            break;
        }
    }
    assert_eq!(every.map(state), before);
    let left = agent.get("compare_snapshot", compare);
    // What Wrike has deleted has lost its links, and nobody can link to a milestone here.
    assert_eq!(left["total"], if is_sent { 2 } else { 0 }, "{left}");
    assert_eq!(notes.contains("“Launch” needs a start"), is_sent, "{notes}");
    if let Some(sim) = offline {
        // It still stands once all of it has arrived in Wrike.
        bench.reconnect(sim);
        is_sent_by_now(&backend);
        assert_eq!(every.map(state), before);
    }
    assert_eq!(wait(backend.attention()).unwrap(), []);
    wait(agent.host.end());
}

fn version(agent: &Agent, id: TaskId) -> Value {
    let all = agent.get("get_tasks", json!({ "ids": [id.0], "format": "html" }));
    all["tasks"][0]["description_version"].clone()
}

#[test]
fn cap_snapshots__repair_what_has_already_arrived_in_wrike() {
    repair(true);
}

#[test]
fn cap_snapshots__repair_while_nothing_can_be_sent() {
    repair(false);
}

#[test]
fn cap_snapshots__compare_after_a_space_is_not_kept_any_more() {
    let bench = Bench::new();
    let (_accounts, backend) = bench.synced();
    let agent = Agent::new(&bench.dir, &backend, free());
    let (boatyard, garden) = (folder(&backend, "Boatyard"), folder(&backend, "Garden"));
    let beans = titles(&backend, garden)[0].0;
    let snapshot = wait(backend.take_snapshot(String::new(), TakenBy::User)).unwrap().id.0;
    wait(backend.set_synced(vec![boatyard])).unwrap();
    until(&backend, "the garden has left", || titles(&backend, garden).is_empty());
    let found = agent.get("compare_snapshot", json!({ "snapshot": snapshot }));
    assert_eq!(found["total"], 0, "{found}");
    assert_eq!(found["not_known"]["not_kept_on_this_computer"], json!([beans.0]), "{found}");
}

struct End<'a>(&'a AtomicBool);

impl Drop for End<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

#[test]
fn cap_snapshots__take_is_of_one_moment_while_somebody_types() {
    let bench = Bench::new();
    let (_accounts, backend) = bench.synced();
    let task = find(&backend, "Sand the hull").unwrap();
    let is_over = AtomicBool::new(false);
    std::thread::scope(|scope| {
        // Also if this fails, or the writer would go on forever.
        let _end = End(&is_over);
        scope.spawn(|| {
            for number in 0.. {
                if is_over.load(Ordering::Relaxed) {
                    break;
                }
                let words = format!("Number {number}");
                let edits =
                    vec![Edit::SetTitle(task, words.clone()), Edit::SetDescription(task, words)];
                wait(backend.submit(EditBatch { label: "Test".to_owned(), edits })).unwrap();
            }
        });
        for _ in 0..8 {
            let taken = wait(backend.take_snapshot(String::new(), TakenBy::User)).unwrap();
            let past = wait(backend.open_snapshot(taken.id)).unwrap();
            let detail = wait(past.detail(task)).unwrap();
            let is_first = detail.task.title == "Sand the hull";
            assert!(is_first || detail.task.title == detail.description, "{detail:?}");
            // Nothing that happens later gets into it.
            assert_eq!(wait(past.detail(task)).unwrap(), detail);
        }
    });
}
