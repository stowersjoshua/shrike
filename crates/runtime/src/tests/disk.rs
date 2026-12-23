//! Killed processes, full disks and damaged databases. What was answered must be there afterward.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use model::{Backend, BackendError, Edit, EditBatch, Scope, SyncPhase};

use super::accounts::{Office, TOKEN};
use super::{
    Bench, engine, eventually, find, folder, is_failed, new_task, pause, ready, submit, until,
    until_within, wait,
};
use crate::account::start_with;
use crate::{AccountError, LocalBackend, Settings, Start};

const DIR: &str = "RUNTIME_DISK_TEST_DIR";

fn this_test(name: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args(["--ignored", "--exact", "--nocapture"]).arg(format!("tests::disk::{name}"));
    command
}

/// Creates tasks and says so, until it is killed.
#[test]
#[ignore = "started by the test below"]
fn the_process_that_is_killed() {
    let Some(dir) = std::env::var_os(DIR) else { return };
    let server = std::env::var("SERVER").unwrap();
    let settings = Settings::in_dir(dir.as_ref()).with_simulator(&server, "sim-token").unwrap();
    let (_accounts, backend) = ready(wait(start_with(settings, engine)).unwrap());
    let boatyard = folder(&backend, "Boatyard");
    let round = std::env::var("ROUND").unwrap();
    for number in 0..=u32::MAX {
        let title = format!("Rope {round}.{number}");
        submit(&backend, new_task(boatyard, &title));
        println!("\nsaved {title}");
        std::io::stdout().flush().unwrap();
    }
}

#[test]
fn what_was_answered_survives_when_the_process_is_killed() {
    let bench = Bench::new();
    let (accounts, backend) = bench.synced();
    wait(accounts.close()).unwrap();
    drop((accounts, backend));
    let mut saved = Vec::new();
    for round in 0..6_u64 {
        let mut child = this_test("the_process_that_is_killed")
            .env(DIR, bench.dir.path())
            .env("SERVER", format!("http://127.0.0.1:{}", bench.port))
            .env("ROUND", round.to_string())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut title = || {
            let line = lines.by_ref().map_while(Result::ok).find(|line| line.starts_with("saved "));
            line.map(|line| line["saved ".len()..].to_owned())
        };
        saved.extend((0..5 + round).map(|_| title().expect("it runs until it is killed")));
        pause(round);
        child.kill().unwrap();
        child.wait().unwrap();
        saved.extend(std::iter::from_fn(title));
    }
    let (_accounts, backend) = bench.start();
    let set = wait(backend.tasks(Scope::Folder(folder(&backend, "Boatyard")))).unwrap();
    for title in &saved {
        assert!(set.tasks.iter().any(|task| &task.title == title), "{title} is lost");
    }
    // Then Wrike gets each of them once. One that was on its way when the process was killed is not
    // sent again for a minute, because it may still arrive.
    until_within(Duration::from_secs(90), &backend, "all sent", || backend.unsent() == 0);
    let sim = bench.sim();
    let there: Vec<_> = sim.world().tasks().into_iter().filter_map(|task| task.title).collect();
    for title in &saved {
        assert_eq!(there.iter().filter(|other| *other == title).count(), 1, "{title}");
    }
}

/// Fills its disk, a small one, until nothing fits any more.
#[test]
#[ignore = "started by the test below"]
fn the_process_with_a_full_disk() {
    let Some(dir) = std::env::var_os(DIR) else { return };
    let dir: &Path = dir.as_ref();
    let server = std::env::var("SERVER").unwrap();
    let settings = || Settings::in_dir(dir).with_simulator(&server, "sim-token").unwrap();
    let (accounts, backend) = ready(wait(start_with(settings(), engine)).unwrap());
    until(&backend, "synced", || backend.sync_status().last_success.is_some());
    let boatyard = folder(&backend, "Boatyard");
    let create = |title: &str| {
        let batch = EditBatch::one("Test", new_task(boatyard, title));
        wait(backend.submit(batch))
    };

    let mut ballast = fs::File::create(dir.join("ballast")).unwrap();
    while ballast.write_all(&[1; 4096]).is_ok() {}
    let mut saved = Vec::new();
    let mut refused = 0;
    for number in 0..3000 {
        let title = format!("Rope {number}");
        match create(&title) {
            Ok(_) => saved.push(title),
            Err(BackendError::Storage(_)) => refused += 1,
            Err(other) => panic!("{other:?}"),
        }
        if refused > 5 {
            break;
        }
    }
    assert!(refused > 5, "the disk is full");
    assert!(wait(backend.keep_file("a.png".into(), vec![1; 1 << 16])).is_err());
    assert!(all_files(&dir.join("data"), "a.png").is_empty(), "half a file is of no use");

    drop(ballast);
    fs::remove_file(dir.join("ballast")).unwrap();
    submit(&backend, new_task(boatyard, "There is space again"));
    saved.push("There is space again".into());
    until(&backend, "all sent", || backend.unsent() == 0);
    wait(accounts.close()).unwrap();
    drop((accounts, backend));

    let (accounts, backend) = ready(wait(start_with(settings(), engine)).unwrap());
    for title in &saved {
        assert!(find(&backend, title).is_some(), "{title} is lost");
    }
    wait(accounts.close()).unwrap();
    drop((accounts, backend));

    // Full from the beginning.
    let mut ballast = fs::File::create(dir.join("ballast")).unwrap();
    // The database removed a file when it closed, and the system gives its space back a bit later.
    let mut tries_without_space = 0;
    while tries_without_space < 10 {
        tries_without_space += 1;
        for size in [4096, 1] {
            while ballast.write_all(&vec![1; size]).is_ok() {
                tries_without_space = 0;
            }
        }
        pause(10);
    }
    let error = wait(start_with(settings(), engine)).unwrap_err();
    assert!(matches!(error, AccountError::DiskFull(_)), "{error:?}");
    fs::remove_file(dir.join("ballast")).unwrap();
    drop(ballast);
    ready(wait(start_with(settings(), engine)).unwrap());
    println!("\nfine: {} saved", saved.len());
}

fn all_files(dir: &Path, name: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).into_iter().flatten() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(all_files(&path, name));
        } else if path.file_name().unwrap() == name {
            found.push(path);
        }
    }
    found
}

#[test]
fn a_full_disk_is_no_reason_to_forget_or_to_claim_anything() {
    let may = Command::new("unshare").args(["--map-root-user", "--mount", "true"]).output();
    if !may.is_ok_and(|output| output.status.success()) {
        println!("skipped: this system does not let a test have a small disk of its own");
        return;
    }
    let bench = Bench::new();
    let test = this_test("the_process_with_a_full_disk");
    let output = Command::new("unshare")
        .args(["--map-root-user", "--mount", "sh", "-c"])
        .arg(format!("mount -t tmpfs -o size=4m tmpfs \"${DIR}\" && exec \"$@\""))
        .arg("sh")
        .arg(test.get_program())
        .args(test.get_args())
        .env(DIR, bench.dir.path())
        .env("SERVER", format!("http://127.0.0.1:{}", bench.port))
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success() && text.contains("fine: "), "{text}\n{errors}");
}

#[test]
fn an_edit_in_a_deleted_database_is_not_called_saved() {
    let whole = ["wrike.sqlite", "wrike.sqlite-wal", "wrike.sqlite-shm"];
    for names in [&whole[..], &whole[1..2]] {
        let mut bench = Bench::new();
        let (accounts, backend) = bench.synced();
        let _sim = bench.disconnect();
        until(&backend, "offline", || backend.sync_status().phase == SyncPhase::Offline);
        let task = find(&backend, "Buy paint").unwrap();
        let path = wait(backend.keep_file("Pasted.png".into(), b"a picture".to_vec())).unwrap();
        submit(&backend, Edit::AddAttachment { task, path: path.clone() });
        for name in names {
            fs::remove_file(bench.data().join(name)).unwrap();
        }
        for title in ["Buy tar", "Buy more tar"] {
            let edit = EditBatch::one("Test", Edit::SetTitle(task, title.into()));
            let saved = wait(backend.submit(edit));
            assert!(saved.is_err(), "it is in a file that nobody finds again: {names:?}");
        }
        let message = is_failed(&backend).unwrap();
        assert!(message.contains("nothing can be saved"), "{message}");
        assert!(path.exists(), "nobody knows whether Wrike has it");
        wait(accounts.close()).unwrap();
        drop((accounts, backend));

        if names.len() == whole.len() {
            // Nothing is made up in its place before the user has heard of it.
            let error = wait(start_with(bench.settings(), engine)).unwrap_err();
            assert_eq!(error, AccountError::Missing);
            wait(crate::set_aside(bench.settings())).unwrap();
        }
        let (_accounts, backend) = bench.start();
        assert_eq!(is_failed(&backend), None);
        assert_eq!(wait(backend.save_local("stars".into(), "1".into())), Ok(()));
    }
}

#[test]
fn trying_again_at_once_after_a_failed_start_is_possible() {
    let bench = Bench::new();
    let (accounts, backend) = bench.synced();
    wait(accounts.close()).unwrap();
    drop((accounts, backend));
    fs::write(bench.data().join("wrike.sqlite"), "not a database, but long enough to be one")
        .unwrap();
    for _ in 0..200 {
        match wait(start_with(bench.settings(), engine)) {
            Err(_) => {}
            Ok(Start::AlreadyRunning) => panic!("it is only the last attempt that still ends"),
            Ok(other) => panic!("{other:?}"),
        }
    }
}

/// An account whose database is damaged, with an edit in it and a file.
fn damaged(office: &Office) -> PathBuf {
    let (accounts, backend) = office.signed_in();
    let (task, file) = notes_of(&backend);
    wait(backend.attachment_file(file)).unwrap();
    office.server.sim().faults().rates(sim::Rates { not_sent: 1.0, ..sim::Rates::default() });
    let path = wait(backend.keep_file("Pasted.png".into(), b"a picture".to_vec())).unwrap();
    submit(&backend, Edit::AddAttachment { task, path });
    wait(accounts.close()).unwrap();
    drop((accounts, backend));
    office.server.sim().faults().stop();
    let database = office.account_dir().join("wrike.sqlite");
    fs::write(&database, "not a database, but long enough to be taken for one, and damaged")
        .unwrap();
    let error = wait(start_with(office.settings(), engine)).unwrap_err();
    assert!(matches!(error, AccountError::Damaged(_)), "{error:?}");
    database
}

fn notes_of(backend: &LocalBackend) -> (model::TaskId, model::AttachmentId) {
    let task = find(backend, "Sand the hull").unwrap();
    backend.set_viewing(None, Some(task));
    let files = || wait(backend.detail(task)).unwrap().attachments;
    until(backend, "the file is known", || !files().is_empty());
    (task, files()[0].id)
}

fn assert_kept(office: &Office, database: &Path, place: &Path) {
    let name = database.file_name().unwrap();
    assert!(fs::read(place.join(name)).unwrap().starts_with(b"not a database"));
    let pasted = all_files(place, "Pasted.png");
    assert_eq!(pasted.len(), 1, "the only copy of what the user pasted");
    assert_eq!(fs::read(&pasted[0]).unwrap(), b"a picture");
    super::accounts::assert_no_file_has(office.dir.path(), TOKEN);
}

#[test]
fn damaged_data_can_be_set_aside() {
    let office = Office::new();
    let database = damaged(&office);
    let place = wait(crate::set_aside(office.settings())).unwrap();
    assert_kept(&office, &database, &place);

    let (accounts, backend) = ready(office.start());
    until(&backend, "loaded again", || backend.sync_status().last_success.is_some());
    assert!(find(&backend, "Buy paint").is_some());
    assert_eq!(wait(accounts.kept_aside()).unwrap(), std::slice::from_ref(&place));
    // Damaged a second time, and on the same day.
    wait(accounts.close()).unwrap();
    drop((accounts, backend));
    let second = wait(crate::set_aside(office.settings())).unwrap();
    assert_ne!(second, place);

    let (accounts, _backend) = ready(office.start());
    wait(accounts.sign_out()).unwrap();
    assert_eq!(wait(accounts.kept_aside()).unwrap(), [place.clone(), second]);
    assert_kept(&office, &database, &place);
}

#[test]
fn signing_out_works_with_damaged_data() {
    let office = Office::new();
    let database = damaged(&office);
    // Without the keyring nothing happens.
    office.keyring.lock(false);
    let refused = wait(crate::sign_out_and_set_aside(office.settings()));
    assert_eq!(refused, Err(AccountError::KeyringLocked));
    assert!(database.exists());
    office.keyring.lock(true);
    let place = wait(crate::sign_out_and_set_aside(office.settings())).unwrap();
    assert_kept(&office, &database, &place);
    assert_eq!(office.keyring.secrets(), Vec::<String>::new());
    assert!(all_files(&office.dir.path().join("cache"), "notes.txt").is_empty());

    let accounts = office.signed_out();
    assert!(wait(crate::set_aside(office.settings())).is_err(), "not while it is running");
    let backend = office.connect(&accounts, TOKEN).unwrap();
    until(&backend, "synced", || backend.sync_status().last_success.is_some());
}

#[test]
fn an_account_that_nobody_can_read_is_set_aside_and_its_token_removed() {
    let office = Office::new();
    let database = damaged(&office);
    fs::write(database.with_file_name("account.json"), "{").unwrap();
    let error = wait(start_with(office.settings(), engine)).unwrap_err();
    assert!(matches!(error, AccountError::Damaged(_)), "{error:?}");
    let place = wait(crate::set_aside(office.settings())).unwrap();
    assert_kept(&office, &database, &place);
    let accounts = office.signed_out();
    eventually("the token is gone", || office.keyring.secrets().is_empty());
    assert!(wait(crate::set_aside(office.settings())).is_err(), "there is nothing left");
    drop(accounts);
}

#[test]
fn closing_leaves_one_complete_file_even_if_a_view_is_still_asking() {
    let bench = Bench::new();
    let (accounts, backend) = bench.synced();
    let (begun, begins) = std::sync::mpsc::channel();
    let (_never, nothing) = std::sync::mpsc::channel::<()>();
    let _answer = backend.readers().ask(move |_| {
        begun.send(()).unwrap();
        let _ = nothing.recv_timeout(Duration::from_millis(200));
        Ok(())
    });
    begins.recv().unwrap();
    wait(accounts.close()).unwrap();
    let database = bench.data().join("wrike.sqlite");
    assert!(database.exists());
    // Otherwise the last edits would be missing in a copy of it.
    assert!(!database.with_file_name("wrike.sqlite-wal").exists());
}

#[test]
fn data_that_is_cut_off_or_newer_can_be_set_aside() {
    let bench = Bench::new();
    let (accounts, backend) = bench.synced();
    wait(accounts.close()).unwrap();
    drop((accounts, backend));
    let database = bench.data().join("wrike.sqlite");
    let whole = fs::read(&database).unwrap();
    let mut newer = whole.clone();
    // Where SQLite has the number that the store counts its versions with.
    newer[60..64].copy_from_slice(&99_u32.to_be_bytes());
    let cut = |length: usize| whole[..length].to_vec();
    let (half, page) = (whole.len() / 2, whole.len() - 4096);
    for (number, content) in [newer, cut(50), cut(4096), cut(half), cut(page)].iter().enumerate() {
        fs::write(&database, content).unwrap();
        let error = wait(start_with(bench.settings(), engine)).unwrap_err();
        match number {
            0 => assert!(matches!(error, AccountError::Newer(_)), "{error:?}"),
            _ => assert!(matches!(error, AccountError::Damaged(_)), "{number}: {error:?}"),
        }
        let place = wait(crate::set_aside(bench.settings())).unwrap();
        assert!(place.join("wrike.sqlite").exists());
        let (accounts, backend) = bench.synced();
        assert!(find(&backend, "Buy paint").is_some());
        wait(accounts.close()).unwrap();
    }
}

#[test]
fn a_database_that_is_gone_is_not_replaced_without_a_word() {
    let office = Office::new();
    let (accounts, backend) = office.signed_in();
    wait(accounts.close()).unwrap();
    drop((accounts, backend));
    let dir = office.account_dir();
    let [database, log, shared] = store::Store::files(&dir);
    // The log is still there if a reader was the last to close the database.
    let whole = [&database, &log].map(|file| fs::read(file).unwrap_or_default());
    let set = |file: &Path, content: Option<&[u8]>| match content {
        Some(content) => fs::write(file, content).unwrap(),
        None if file.exists() => fs::remove_file(file).unwrap(),
        None => {}
    };
    // As SQLite makes it before the first table is there.
    let mut no_tables = whole[0][..4096].to_vec();
    no_tables[60..64].fill(0);
    // A log can have edits, and SQLite would delete it together with an empty database.
    let edits = Some(&b"the last edits"[..]);
    let cases = [(None, edits), (Some(&[][..]), edits), (Some(&no_tables[..]), None)];
    for (left, left_log) in cases {
        set(&shared, None);
        set(&database, left);
        set(&log, left_log);
        for _ in 0..2 {
            let error = wait(start_with(office.settings(), engine)).unwrap_err();
            assert_eq!(error, AccountError::Missing);
            assert_eq!(fs::read(&database).ok().as_deref(), left, "nothing has been made");
            assert_eq!(fs::read(&log).ok().as_deref(), left_log, "nothing has been deleted");
        }
        // The user finds a copy, and everything is there again.
        set(&database, Some(&whole[0]));
        set(&log, Some(&whole[1]));
        let (accounts, backend) = ready(office.start());
        assert!(find(&backend, "Buy paint").is_some());
        wait(accounts.close()).unwrap();
    }

    set(&database, None);
    set(&log, edits);
    let place = wait(crate::set_aside(office.settings())).unwrap();
    assert_eq!(fs::read(place.join(log.file_name().unwrap())).unwrap(), b"the last edits");
    // There is no database now either, but that is as it should be. The token is still there.
    let (_accounts, backend) = ready(office.start());
    until(&backend, "loaded again", || backend.sync_status().last_success.is_some());
    assert!(find(&backend, "Buy paint").is_some());
}

#[test]
fn a_disk_or_a_folder_that_cannot_be_used_is_told_apart() {
    let kind = |number| AccountError::from(std::io::Error::from_raw_os_error(number));
    // As Linux numbers them: ENOSPC and EDQUOT, EPERM, EACCES and EROFS, EIO.
    for number in [28, 122] {
        assert!(matches!(kind(number), AccountError::DiskFull(_)), "{number}");
    }
    for number in [1, 13, 30] {
        assert!(matches!(kind(number), AccountError::NotAllowed(_)), "{number}");
    }
    assert!(matches!(kind(5), AccountError::Storage(_)));
}

#[test]
#[ignore = "started by the test below"]
fn the_process_without_a_home() {
    if std::env::var_os(DIR).is_some() {
        assert_eq!(Settings::from_env().unwrap_err(), AccountError::NoHome);
        println!("\nfine");
    }
}

#[test]
fn a_missing_home_directory_is_told_apart() {
    let mut process = this_test("the_process_without_a_home");
    for place in ["XDG_DATA_HOME", "XDG_CACHE_HOME", "XDG_STATE_HOME"] {
        process.env_remove(place);
    }
    // Without the variable the system would be asked, which knows one.
    let output = process.env(DIR, "").env("HOME", "nowhere").output().unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success() && text.contains("fine"), "{text}");
}
