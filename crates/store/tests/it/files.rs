//! The database on disk: who can read it, readers beside the writer, and sudden ends.

use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use crate::support::{World, at, task};
use api::wire;
use model::{Edit, EditBatch, Scope, SearchQuery};
use store::{Reader, Store};

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn files(dir: &Path) -> Vec<(String, u32)> {
    let mut all: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            (entry.file_name().into_string().unwrap(), mode(&entry.path()))
        })
        .collect();
    all.sort();
    all
}

#[test]
fn only_the_user_can_read_the_files() {
    let w = World::with_tasks(1);
    let dir = w.dir.path().join("account");
    let private = ["wrike.sqlite", "wrike.sqlite-shm", "wrike.sqlite-wal"]
        .map(|name| (name.to_owned(), 0o600));
    assert_eq!(mode(&dir), 0o700);
    assert_eq!(files(&dir), private);

    // As after copying it from a backup.
    fs::set_permissions(&dir, Permissions::from_mode(0o755)).unwrap();
    for (name, _) in &private {
        fs::set_permissions(dir.join(name), Permissions::from_mode(0o644)).unwrap();
    }
    let other = Store::open(&dir).unwrap();
    assert_eq!(mode(&dir), 0o700);
    assert_eq!(files(&dir), private);
    drop(other);
}

#[test]
fn cap_instant_views__no_spinner_reads_do_not_wait_for_a_running_write() {
    let mut w = World::with_tasks(2);
    let (id, yard) = (w.id("T1"), w.folder("YARD"));
    let reader = w.store.reader().unwrap();
    let asked = w.store.next_request();
    let (ask, asks) = mpsc::channel::<()>();
    let (answer, answers) = mpsc::channel();
    let reading = thread::spawn(move || {
        for () in asks {
            let set = reader.tasks(Scope::Folder(yard)).unwrap();
            let query = SearchQuery { text: "oak".into(), limit: 9, full_text: true };
            let found = reader.search(&query).unwrap().len();
            answer.send((set.tasks[0].title.clone(), found, set.generation)).unwrap();
        }
    });
    let look = || {
        ask.send(()).unwrap();
        answers.recv_timeout(Duration::from_secs(2)).expect("the reader waits for the writer")
    };

    let before = look();
    assert_eq!((before.0.as_str(), before.1), ("Task T1", 0));
    let renamed = wire::Task { title: Some("Oak".into()), ..task("T1", 20) };
    w.store
        .write(|tx| {
            tx.apply_task(&renamed, asked)?;
            assert_eq!(tx.view()?.task(id)?.unwrap().title, "Oak");
            assert_eq!(look(), before);
            Ok(())
        })
        .unwrap();
    let after = look();
    assert_eq!((after.0.as_str(), after.1), ("Oak", 1));
    assert!(after.2 > before.2);
    drop(ask);
    reading.join().unwrap();
}

#[test]
fn several_queries_can_see_one_state() {
    let mut w = World::with_tasks(1);
    let id = w.id("T1");
    let reader = w.store.reader().unwrap();
    reader
        .read(|view| {
            let before = view.task(id)?;
            w.rename("T1", "Oak");
            assert_eq!(view.task(id)?, before);
            Ok(())
        })
        .unwrap();
    assert_eq!(reader.read(|view| view.task(id)).unwrap().unwrap().title, "Oak");
}

#[test]
fn a_reader_cannot_create_a_database() {
    let dir = tempfile::tempdir().unwrap();
    assert!(Reader::open(dir.path()).is_err());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

const VICTIM: &str = "WRIKE_CLIENT_TEST_VICTIM";

/// Not a test of its own: [`a_kill_at_any_moment_loses_nothing_that_was_stored`] runs it in
/// another process and kills that.
#[test]
fn victim() {
    let Some(dir) = std::env::var_os(VICTIM) else { return };
    let mut store = Store::open(Path::new(&dir)).unwrap();
    let id = store.view().task_by_remote(&"T1".into()).unwrap().unwrap();
    let done = store.view().detail(id).unwrap().unwrap().comments.len();
    // Endless in practice, but if nobody kills it, it should not fill the disk.
    let first = i64::try_from(done).unwrap() + 1;
    for n in first..first + 10_000 {
        let batch = EditBatch {
            label: "Count".into(),
            edits: vec![
                Edit::SetTitle(id, format!("Number {n}")),
                Edit::SetDescription(id, format!("Text {n}")),
                Edit::AddComment { task: id, markup: format!("Comment {n}"), reply_to: None },
            ],
        };
        store.submit(&batch, at(n)).unwrap();
        // Only now may the interface say that it is stored.
        fs::write(Path::new(&dir).join("stored"), n.to_string()).unwrap();
        let asked = store.next_request();
        store.write(|tx| tx.apply_task(&task(&format!("T{}", n % 50 + 2), n), asked)).unwrap();
    }
}

#[test]
#[expect(clippy::disallowed_methods, reason = "another process has to work before it is killed")]
fn a_kill_at_any_moment_loses_nothing_that_was_stored() {
    let w = World::with_tasks(1);
    let dir = w.dir.path().join("account");
    let id = w.id("T1");
    let World { dir: _keep, store, .. } = w;
    drop(store);
    let mut stored = 0;
    for round in 0..12_u64 {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "files::victim"])
            .env(VICTIM, &dir)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        thread::sleep(Duration::from_millis(60 + 17 * round));
        child.kill().unwrap();
        child.wait().unwrap();

        let mut store = Store::open(&dir).unwrap();
        assert_eq!(store.verify().unwrap(), Vec::<String>::new());
        let detail = store.view().detail(id).unwrap().unwrap();
        // All of a batch or nothing of it.
        let count = detail.comments.len();
        if count > 0 {
            assert_eq!(detail.task.title, format!("Number {count}"));
            assert_eq!(detail.description, format!("Text {count}"));
            assert_eq!(detail.comments[count - 1].markup, format!("Comment {count}"));
        }
        // The file is empty if the process was killed while writing the number.
        let told = fs::read_to_string(dir.join("stored")).unwrap_or_default();
        stored = stored.max(told.parse().unwrap_or(0));
        assert!(count >= stored, "{stored} edits were reported as stored, {count} are left");
        check_file(&dir);
    }
    assert!(stored > 12, "the process was always killed before it did anything");
}

/// A power failure can leave a write-ahead log that ends anywhere.
#[test]
fn a_log_that_was_cut_off_gives_an_older_but_whole_state() {
    let mut w = World::with_tasks(3);
    for n in 0..6 {
        w.rename("T1", &format!("Title {n}"));
    }
    let from = w.dir.path().join("account");
    let log = fs::read(from.join("wrike.sqlite-wal")).unwrap();
    let id = w.id("T1");
    let mut seen = std::collections::BTreeSet::new();
    let steps = 60;
    for part in 0..=steps {
        let copy = w.dir.path().join(format!("copy{part}"));
        fs::create_dir(&copy).unwrap();
        fs::copy(from.join("wrike.sqlite"), copy.join("wrike.sqlite")).unwrap();
        let mut cut = log[..log.len() * part / steps].to_vec();
        if part % 2 == 1 {
            // The last page can also be written halfway.
            let tail = cut.len().saturating_sub(700);
            cut[tail..].fill(0);
        }
        fs::write(copy.join("wrike.sqlite-wal"), cut).unwrap();
        let mut store = Store::open(&copy).unwrap();
        assert_eq!(store.verify().unwrap(), Vec::<String>::new());
        seen.insert(store.view().task(id).unwrap().map(|t| t.title).unwrap_or_default());
        drop(store);
        check_file(&copy);
    }
    assert!(seen.contains("Title 5"));
    assert!(seen.len() > 3, "{seen:?}");
}

fn check_file(dir: &Path) {
    let conn = rusqlite::Connection::open(dir.join("wrike.sqlite")).unwrap();
    let whole: String = conn.query_row("PRAGMA integrity_check", [], |row| row.get(0)).unwrap();
    assert_eq!(whole, "ok");
    for index in ["search_task", "search_comment"] {
        conn.execute(&format!("INSERT INTO {index}({index}) VALUES ('integrity-check')"), [])
            .unwrap();
    }
}
