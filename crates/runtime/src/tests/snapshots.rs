//! Copies of the data, in the files of the account.
#![expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use model::{BackendError, KEPT_SNAPSHOTS, Snapshot, SnapshotId, TakenBy};

use super::*;

fn take(backend: &LocalBackend, label: &str, by: TakenBy) -> Snapshot {
    wait(backend.take_snapshot(label.to_owned(), by)).unwrap()
}

fn list(backend: &LocalBackend) -> Vec<Snapshot> {
    wait(backend.snapshots()).unwrap()
}

/// The titles in the Boatyard that a backend shows.
fn boats(backend: &dyn Backend) -> Vec<String> {
    let catalog = backend.catalog();
    let boatyard = catalog.folders.values().find(|folder| folder.title == "Boatyard").unwrap().id;
    let set = wait(backend.tasks(Scope::Folder(boatyard))).unwrap();
    set.tasks.into_iter().map(|task| task.title).collect()
}

/// Where a snapshot is.
fn place(bench: &Bench, id: SnapshotId) -> PathBuf {
    bench.data().join("snapshots").join(id.0.to_string())
}

fn files(dir: &Path) -> Vec<PathBuf> {
    let mut all = vec![dir.to_owned()];
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() { all.extend(files(&path)) } else { all.push(path) }
    }
    all
}

#[test]
fn cap_snapshots__take_offline_with_edits_that_were_not_sent() {
    let mut bench = Bench::new();
    let (accounts, backend) = bench.synced();
    let _sim = bench.disconnect();
    submit(&backend, new_task(folder(&backend, "Boatyard"), "Not sent yet"));
    let before = boats(&backend);
    let snapshot = take(&backend, "Before the storm", TakenBy::User);
    assert!(snapshot.bytes > 0);
    submit(&backend, new_task(folder(&backend, "Boatyard"), "Later"));

    // It outlives the process.
    wait(accounts.close()).unwrap();
    let (_accounts, backend) = bench.start();
    assert_eq!(list(&backend), std::slice::from_ref(&snapshot));
    let past = wait(backend.open_snapshot(snapshot.id)).unwrap();
    assert_eq!(boats(&*past), before);
    assert!(boats(&backend).contains(&"Later".to_owned()));
}

#[test]
fn cap_snapshots__take_only_the_user_can_read_it_and_nothing_private_is_in_it() {
    let bench = Bench::new();
    let (_accounts, backend) = bench.synced();
    let secret = format!("\"{}\"", "marzipan ".repeat(2000));
    wait(backend.save_local("agents/clients".to_owned(), secret)).unwrap();
    let snapshot = take(&backend, "", TakenBy::User);
    let all = files(&bench.data().join("snapshots"));
    assert_eq!(all.len(), 4, "two directories and two files: {all:?}");
    for path in all {
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, if path.is_dir() { 0o700 } else { 0o600 }, "{path:?}");
        if path.is_file() {
            let bytes = fs::read(&path).unwrap();
            assert!(!bytes.windows(8).any(|part| part == b"marzipan"), "{path:?}");
        }
    }
    let past = wait(backend.open_snapshot(snapshot.id)).unwrap();
    assert_eq!(wait(past.load_local("agents/clients".to_owned())).unwrap(), None);
}

#[test]
fn cap_snapshots__room_is_made_by_the_oldest_that_nobody_took_by_hand() {
    let bench = Bench::new();
    let (_accounts, backend) = bench.synced();
    let mine = take(&backend, "Mine", TakenBy::User);
    let first = take(&backend, "First", TakenBy::Itself);
    for _ in 0..KEPT_SNAPSHOTS {
        take(&backend, "Next", TakenBy::Itself);
    }
    let ids: Vec<SnapshotId> = list(&backend).into_iter().map(|one| one.id).collect();
    assert_eq!(ids.len(), KEPT_SNAPSHOTS + 1);
    assert!(ids.contains(&mine.id) && !ids.contains(&first.id));
    assert!(!place(&bench, first.id).exists());
}

#[test]
fn cap_snapshots__damaged_files_are_named_and_the_data_stays() {
    let bench = Bench::new();
    let (_accounts, backend) = bench.synced();
    let before = boats(&backend);
    let snapshot = take(&backend, "", TakenBy::User);
    let database = place(&bench, snapshot.id).join("wrike.sqlite");
    let mut bytes = fs::read(&database).unwrap();
    let end = bytes.len() / 2;
    bytes[4096..end].fill(0x5a);
    fs::write(&database, bytes).unwrap();
    let Err(BackendError::Invalid(why)) = wait(backend.open_snapshot(snapshot.id)) else {
        panic!("it was opened");
    };
    assert!(why.contains("damaged") && why.contains("current data"), "{why}");
    assert_eq!(boats(&backend), before);
    assert_eq!(is_failed(&backend), None);
    // It is still listed, so that the user can delete it.
    wait(backend.delete_snapshot(snapshot.id)).unwrap();
    assert_eq!(list(&backend), []);
    assert!(!place(&bench, snapshot.id).exists());
}

#[test]
fn cap_snapshots__sign_out_removes_them() {
    let bench = Bench::new();
    let (accounts, backend) = bench.synced();
    let snapshot = take(&backend, "", TakenBy::User);
    let past = wait(backend.open_snapshot(snapshot.id)).unwrap();
    wait(accounts.sign_out()).unwrap();
    let left = fs::read_dir(bench.dir.path().join("data")).unwrap().count();
    assert_eq!(left, 1, "only the lock is left");
    assert!(wait(backend.take_snapshot(String::new(), TakenBy::User)).is_err());
    assert!(wait(past.folder_counts()).is_err());
    let left = fs::read_dir(bench.dir.path().join("data")).unwrap().count();
    assert_eq!(left, 1, "nothing comes back");
}

#[test]
fn an_interrupted_snapshot_leaves_nothing() {
    let bench = Bench::new();
    let (accounts, backend) = bench.synced();
    let snapshot = take(&backend, "", TakenBy::User);
    wait(accounts.close()).unwrap();
    let half = bench.data().join("snapshots").join("12.new");
    fs::create_dir(&half).unwrap();
    fs::write(half.join("wrike.sqlite"), "half").unwrap();
    let (_accounts, backend) = bench.start();
    assert_eq!(list(&backend), [snapshot]);
    assert!(!half.exists());
}

#[test]
fn a_snapshot_of_another_database_is_not_offered() {
    let bench = Bench::new();
    let (_accounts, backend) = bench.synced();
    let (one, two) = (take(&backend, "One", TakenBy::User), take(&backend, "Two", TakenBy::User));
    let about = place(&bench, one.id).join("about.json");
    let text = fs::read_to_string(&about).unwrap();
    let mut value: serde_json::Value = serde_json::from_str(&text).unwrap();
    value["origin"] = "somewhere else".into();
    fs::write(&about, value.to_string()).unwrap();
    assert_eq!(list(&backend), [two]);
    assert!(matches!(wait(backend.open_snapshot(one.id)), Err(BackendError::NotFound)));
}

#[test]
fn many_can_ask_at_the_same_time() {
    let bench = Bench::new();
    let (_accounts, backend) = bench.synced();
    let taking: Vec<_> =
        (0..4).map(|_| backend.take_snapshot(String::new(), TakenBy::User)).collect();
    let mut ids: Vec<SnapshotId> = taking.into_iter().map(|one| wait(one).unwrap().id).collect();
    ids.dedup();
    assert_eq!(ids.len(), 4);
    let opening: Vec<_> = ids.iter().chain(&ids).map(|id| backend.open_snapshot(*id)).collect();
    for one in opening {
        assert_eq!(boats(&*wait(one).unwrap()), boats(&backend));
    }
}
