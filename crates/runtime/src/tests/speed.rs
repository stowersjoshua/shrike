//! How long the user waits for the first view, measured in a process of its own. Run it with
//!
//! ```text
//! cargo test --release -p runtime -- --ignored --nocapture first_view
//! ```

use std::collections::HashSet;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use api::request::{
    ContactQuery, FolderQuery, FolderScope, SpaceQuery, TaskListField, TaskQuery, TaskScope,
};
use api::{InstantRange, Reply, Request};
use model::{Backend, Scope};
use sim::Sim;
use store::{RequestNo, Store, StoreError, Tx};

use super::{folder, ready, wait};
use crate::Settings;

const TASKS: usize = 20_000;
const LIMIT: Duration = Duration::from_millis(50);
/// Set for the process that is measured.
const PLACE: &str = "RUNTIME_SPEED_TEST_DIR";

/// Everything that the store wants to know about tasks.
fn list() -> Request {
    let query = TaskQuery {
        sub_tasks: true,
        page_size: Some(1000),
        fields: vec![
            TaskListField::AuthorIds,
            TaskListField::ResponsibleIds,
            TaskListField::FollowerIds,
            TaskListField::ParentIds,
            TaskListField::SuperTaskIds,
            TaskListField::DependencyIds,
            TaskListField::Description,
            TaskListField::CustomFields,
            TaskListField::Metadata,
            TaskListField::AttachmentCount,
            TaskListField::Recurrent,
        ],
        ..TaskQuery::default()
    };
    Request::ListTasks { scope: TaskScope::Account, query }
}

fn apply(tx: &mut Tx<'_>, reply: &Reply, no: RequestNo) -> Result<(), StoreError> {
    match reply {
        Reply::Account(account) => tx.apply_account(account),
        Reply::Contacts(contacts) => tx.apply_contacts(contacts),
        Reply::Workflows(workflows) => tx.apply_workflows(workflows),
        Reply::CustomFields(fields) => tx.apply_fields(fields),
        Reply::Spaces(spaces) => tx.apply_spaces(spaces),
        Reply::Folders(page) => tx.apply_folders(&page.items, true, no).map(drop),
        Reply::Tasks(page) => page.items.iter().try_for_each(|t| tx.apply_task(t, no).map(drop)),
        _ => Ok(()),
    }
}

/// Fills a database as a first sync would.
fn fill(store: &mut Store, sim: &mut Sim) {
    sim.quirks().rate_limit = None;
    let updated_date = Some(InstantRange::since("2000-01-01T00:00:00Z".parse().unwrap()));
    let query = FolderQuery { updated_date, ..FolderQuery::default() };
    let mut requests = vec![
        Request::GetAccount { fields: Vec::new() },
        Request::ListContacts(ContactQuery { me: true, ..ContactQuery::default() }),
        Request::ListContacts(ContactQuery::default()),
        Request::ListWorkflows { space: None },
        Request::ListCustomFields { space: None },
        Request::ListSpaces(SpaceQuery::default()),
        Request::ListFolders { scope: FolderScope::Account, query },
        list(),
    ];
    while !requests.is_empty() {
        let mut request = requests.remove(0);
        let reply = sim.handle(&request).unwrap();
        let no = store.next_request();
        store.write(|tx| apply(tx, &reply, no)).unwrap();
        if let (Request::ListTasks { query, .. }, Reply::Tasks(page)) = (&mut request, &reply)
            && page.next_page_token.is_some()
        {
            query.next_page_token.clone_from(&page.next_page_token);
            requests.push(request);
        }
    }
}

fn settings(dir: &std::path::Path) -> Settings {
    // Nobody listens there. The first view must not wait for that.
    Settings::in_dir(dir).with_simulator("http://127.0.0.1:9", "sim-token").unwrap()
}

#[test]
#[ignore = "measures a release build, see above"]
fn first_view_within_50_ms_of_the_process_start() {
    let dir = tempfile::tempdir().unwrap();
    let place = dir.path().join("data/speed");
    std::fs::create_dir_all(&place).unwrap();
    let about = r#"{"host": "127.0.0.1", "user": "Robin", "name": "Boats", "key": "speed"}"#;
    std::fs::write(place.join("account.json"), about).unwrap();
    let mut sim = Sim::generated(1, TASKS);
    let title = sim.world().spaces()[0].title.clone().unwrap();
    let mut store = Store::open(&place).unwrap();
    fill(&mut store, &mut sim);
    let view = store.view();
    let spaces = view.catalog().unwrap().spaces.clone();
    let sets = spaces.iter().map(|space| view.tasks(Scope::Folder(*space)).unwrap().tasks);
    let stored: HashSet<_> = sets.flatten().map(|task| task.id).collect();
    println!("{} tasks in {} spaces", stored.len(), spaces.len());
    assert!(stored.len() > TASKS * 9 / 10, "the rest is in the recycle bin");
    drop(store);

    let mut times = Vec::new();
    for round in 0..15 {
        let started = Instant::now();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "--nocapture", "tests::speed::the_measured_process"])
            .env(PLACE, dir.path())
            .env("SPACE", &title)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut found = None;
        for line in lines {
            let line = line.unwrap();
            if line.starts_with("then ") {
                println!("{line}");
            }
            if let Some(what) = line.split("first view: ").nth(1) {
                found = Some((started.elapsed(), what.to_owned()));
                println!("{:?} from before the process started: {what}", started.elapsed());
            }
        }
        assert!(child.wait().unwrap().success());
        let (time, _) = found.expect("the process says when it is done");
        // The first round also loads the program from disk.
        if round > 0 {
            times.push(time);
        }
    }
    times.sort_unstable();
    println!("median {:?}, worst {:?} of {}", times[times.len() / 2], times[13], times.len());
    assert!(times[times.len() / 2] < LIMIT, "too slow for {TASKS} tasks: {times:?}");
}

#[test]
#[ignore = "started by the test above"]
fn the_measured_process() {
    let (Some(dir), Ok(space)) = (std::env::var_os(PLACE), std::env::var("SPACE")) else { return };
    let begin = Instant::now();
    let (_accounts, backend) = ready(wait(crate::start(settings(dir.as_ref()))).unwrap());
    let opened = begin.elapsed();
    let mine = wait(backend.tasks(Scope::MyWork)).unwrap();
    println!("first view: {} tasks of the user, opened after {opened:?}", mine.tasks.len());
    let begin = Instant::now();
    let all = wait(backend.tasks(Scope::Folder(folder(&backend, &space)))).unwrap();
    println!("then a whole space: {} tasks in {:?}", all.tasks.len(), begin.elapsed());
}
