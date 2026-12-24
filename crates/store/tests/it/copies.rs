//! Copies of the database that are only looked at.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use api::wire;
use model::{Edit, InBin, Scope, TaskId};
use rusqlite::Connection;
use serde_json::json;
use store::{Reader, Store, StoreError};

use crate::support::{World, task};

fn copy(world: &World) -> PathBuf {
    let dir = world.dir.path().join("copy");
    world.store.reader().unwrap().copy_to(&dir).unwrap();
    dir
}

/// For what only a disk or another version does to a copy.
fn change(dir: &Path, sql: &str) {
    let [database, ..] = Store::files(dir);
    Connection::open(database).unwrap().execute_batch(sql).unwrap();
}

#[test]
fn cap_snapshots__take_what_is_shown_is_copied_with_the_edits_that_wait() {
    let mut world = World::with_tasks(3);
    world.rename("T1", "Not sent yet");
    let reader = world.store.reader().unwrap();
    let before = reader.tasks(Scope::Folder(world.folder("HOME"))).unwrap();
    let dir = copy(&world);
    world.rename("T1", "Later");
    world.edit(Edit::DeleteTask(world.id("T2")));

    let past = Reader::open_copy(&dir).unwrap();
    let then = past.tasks(Scope::Folder(world.folder("HOME"))).unwrap();
    assert_eq!(then.tasks, before.tasks);
    assert_eq!(past.origin().unwrap(), reader.origin().unwrap());
    assert!(past.origin().unwrap().is_some());
    let name = |file: fs::DirEntry| file.file_name().into_string().unwrap();
    let files: Vec<String> = fs::read_dir(&dir).unwrap().map(|file| name(file.unwrap())).collect();
    assert_eq!(files, ["wrike.sqlite"], "looking leaves nothing behind");
    world.check();
}

#[test]
fn cap_snapshots__take_what_only_the_user_wrote_down_is_not_copied() {
    let mut world = World::with_tasks(1);
    let words = "zanzibar ".repeat(3000);
    world.store.write(|tx| tx.save_local("draft/1", &json!(words).to_string())).unwrap();
    let dir = copy(&world);
    let [database, ..] = Store::files(&dir);
    let bytes = fs::read(&database).unwrap();
    assert!(!bytes.windows(8).any(|part| part == b"zanzibar"));
    let mode = |path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(&dir), mode(&database)), (0o700, 0o600));
    let still_there = world.store.reader().unwrap().load_local("draft/1").unwrap();
    assert_eq!(still_there, Some(json!(words).to_string()));
}

#[test]
fn a_copy_never_replaces_anything() {
    let world = World::with_tasks(1);
    let dir = copy(&world);
    let reader = world.store.reader().unwrap();
    assert!(reader.copy_to(&dir).is_err());
    let copied = Reader::open_copy(&dir).unwrap().folder_counts().unwrap();
    assert_eq!(copied, reader.folder_counts().unwrap());
}

#[test]
fn cap_snapshots__damaged_copies_say_so() {
    let world = World::with_tasks(3);
    let dir = copy(&world);
    let [database, ..] = Store::files(&dir);
    let good = fs::read(&database).unwrap();

    let mut torn = good.clone();
    let middle = good.len() / 2;
    torn[4096..middle].fill(0x5a);
    for bad in [&torn[..], &good[..middle], b"no database at all, only text", b""] {
        fs::write(&database, bad).unwrap();
        let error = Reader::open_copy(&dir).unwrap_err();
        assert!(matches!(error, StoreError::Damaged(_)), "{error:?}");
    }
    fs::remove_file(&database).unwrap();
    let error = Reader::open_copy(&dir).unwrap_err();
    assert!(matches!(error, StoreError::Damaged(_)), "{error:?}");
    assert!(!database.exists(), "looking does not make a new one");

    fs::write(&database, &good).unwrap();
    change(&dir, "PRAGMA user_version = 99");
    let error = Reader::open_copy(&dir).unwrap_err();
    assert!(matches!(error, StoreError::TooNew { found: 99, .. }), "{error:?}");
}

#[test]
fn a_copy_of_an_older_version_is_brought_up_to_date() {
    let mut world = World::with_tasks(2);
    world.rename("T1", "Not sent yet");
    let dir = copy(&world);
    change(&dir, "UPDATE meta SET value = 0 WHERE key = 'derived_version'");
    let past = Reader::open_copy(&dir).unwrap();
    let then = past.tasks(Scope::Folder(world.folder("HOME"))).unwrap();
    assert!(then.tasks.iter().any(|task| task.title == "Not sent yet"));
    drop(past);
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1, "no other files stay beside it");
    Reader::open_copy(&dir).unwrap();
}

#[test]
fn a_description_is_unread_until_wrike_has_told_it() {
    let mut world = World::new();
    for id in ["T1", "T2"] {
        world.fetch(&wire::Task { description: None, ..task(id, 10) });
    }
    let (one, two) = (world.id("T1"), world.id("T2"));
    let own = world.edit(Edit::CreateTask(model::NewTask {
        title: "Own".to_owned(),
        folder: Some(world.folder("YARD")),
        parent: None,
        status: None,
        schedule: model::Schedule::UNSCHEDULED,
        assignees: Vec::new(),
        importance: model::Importance::Normal,
        description: String::new(),
        place: None,
    }));
    let own = own.created[0];
    let unread = |world: &World| {
        let reader = world.store.reader().unwrap();
        reader.unread(&[one, two, own, TaskId(i64::MAX)]).unwrap()
    };
    assert_eq!(unread(&world), [one, two]);
    world.fetch(&task("T1", 20));
    world.fetch(&wire::Task { description: Some("Words".to_owned()), ..task("T2", 20) });
    assert_eq!(unread(&world), [], "an empty one that was read is empty");
}

#[test]
fn what_was_deleted_is_in_the_bin_until_it_comes_back() {
    let mut world = World::with_tasks(2);
    let (task, folder) = (world.id("T1"), world.folder("SHED"));
    let bin = |world: &World| {
        let reader = world.store.reader().unwrap();
        reader.in_bin(&[task, world.id("T2"), TaskId(i64::MAX)], &[folder, world.folder("YARD")])
    };
    assert_eq!(bin(&world).unwrap(), InBin::default());
    world.edit(Edit::DeleteTask(task));
    world.edit(Edit::DeleteFolder(folder));
    let deleted = InBin { tasks: vec![task], folders: [(folder, vec![])].into() };
    assert_eq!(bin(&world).unwrap(), deleted);
    world.edit(Edit::RestoreTask(task));
    world.edit(Edit::RestoreFolder(folder));
    assert_eq!(bin(&world).unwrap(), InBin::default());
}

#[test]
fn whether_everything_was_loaded_once_is_known_without_a_connection() {
    let mut world = World::with_tasks(1);
    let was_synced = |world: &World| world.store.reader().unwrap().was_synced().unwrap();
    assert!(!was_synced(&world));
    world.store.synced_at("2027-01-04T10:00:00Z".parse().unwrap()).unwrap();
    assert!(was_synced(&world));
}
