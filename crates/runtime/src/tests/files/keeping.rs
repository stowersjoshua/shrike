//! How long files stay, and how much space they may take.

use std::fs::{self, File, FileTimes};
use std::time::SystemTime;

use jiff::{SignedDuration, Timestamp};
use model::FileUse;

use super::*;
use crate::clock;
use crate::files::LOOKED;

const NOTES: u64 = 25;

fn days_ago(days: i64) -> Timestamp {
    clock::now() - SignedDuration::from_hours(24 * days)
}

/// Makes everything below look as if it had been used that long ago.
fn age(dir: &Path, days: i64) {
    let time = SystemTime::try_from(days_ago(days)).unwrap();
    for entry in fs::read_dir(dir).into_iter().flatten() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            age(&path, days);
        } else {
            File::open(&path).unwrap().set_times(FileTimes::new().set_modified(time)).unwrap();
        }
    }
}

fn restart(bench: &Bench, running: (Accounts, LocalBackend)) -> (Accounts, LocalBackend) {
    end(running);
    bench.synced()
}

fn end((accounts, backend): (Accounts, LocalBackend)) {
    backend.set_viewing(None, None);
    wait(accounts.close()).unwrap();
}

/// A synced backend where the notes were opened and a picture was only fetched ahead.
fn one_of_each(bench: &Bench) -> ((Accounts, LocalBackend), AttachmentId, AttachmentId) {
    attach(bench, "ahead.png", 1000);
    let (accounts, backend) = bench.synced();
    let (task, notes) = notes(&backend, bench);
    let picture = named(&backend, task, "ahead.png");
    wait_for_files(bench, 2);
    wait(backend.attachment_file(notes)).unwrap();
    ((accounts, backend), notes, picture)
}

#[test]
fn cap_attachments__forget_what_nobody_opened_after_a_week_and_the_rest_after_a_month() {
    let bench = Bench::new();
    let (running, notes, picture) = one_of_each(&bench);
    let cache = cache(&bench);
    end(running);
    age(&cache, 6);
    let running = bench.synced();
    end(running);
    wait_for_files(&bench, 2);

    age(&cache, 8);
    let (accounts, backend) = bench.synced();
    // Whether somebody opened it has survived the restarts.
    wait_for_files(&bench, 1);
    let before = asked(&bench).len();
    wait(backend.attachment_file(notes)).unwrap();
    assert_eq!(asked(&bench).len(), before, "the one that was opened is still here");

    end((accounts, backend));
    age(&cache, 31);
    let (_accounts, backend) = bench.synced();
    wait_for_files(&bench, 0);
    assert!(bench.sim().world().attachment_bytes(&bench.ids.notes).is_some(), "Wrike has it");
    for file in [notes, picture] {
        assert!(wait(backend.attachment_file(file)).unwrap().is_file(), "it comes back");
    }
}

#[test]
fn cap_attachments__forget_large_files_after_a_week() {
    let bench = Bench::new();
    attach(&bench, "video.mp4", 25_000_001);
    let ((accounts, backend), notes, _) = one_of_each(&bench);
    let task = find(&backend, "Sand the hull").unwrap();
    let video = wait(backend.attachment_file(named(&backend, task, "video.mp4"))).unwrap();
    let notes = wait(backend.attachment_file(notes)).unwrap();
    end((accounts, backend));
    age(&cache(&bench), 8);
    let _running = bench.synced();
    eventually("it is gone", || !video.exists());
    assert!(notes.exists());
}

#[test]
fn cap_attachments__forget_every_day_but_not_the_files_of_the_open_task() {
    let bench = Bench::new();
    let other = bench.sim().outside().attach(&bench.ids.paint, "paint.png", 1000).unwrap();
    let settings = bench.settings().with_glance(Duration::from_millis(10));
    let (_accounts, backend) = ready(wait(start_with(settings, engine)).unwrap());
    until(&backend, "synced", || backend.sync_status().last_success.is_some());
    let paint = find(&backend, "Paint the hull").unwrap();
    backend.set_viewing(None, Some(paint));
    wait_for_files(&bench, 1);
    open_sand(&backend, &bench);
    wait_for_files(&bench, 2);
    let looked = || wait(backend.load_local(LOOKED.to_owned())).unwrap();
    eventually("the first look is over", || looked().is_some());
    let first = looked();
    age(&cache(&bench), 8);
    pause(100);
    assert_eq!(all_files(&cache(&bench)), 2, "a day has not passed");
    assert_eq!(looked(), first);

    let long_ago = days_ago(2).to_string();
    wait(backend.save_local(LOOKED.to_owned(), long_ago.clone())).unwrap();
    wait_for_files(&bench, 1);
    let ahead = cache(&bench).join("ahead");
    assert!(ahead.join(bench.ids.notes.as_str()).exists(), "its task is open");
    assert!(!ahead.join(other.as_str()).exists());
    eventually("it is noted", || looked().unwrap() > long_ago);
}

#[test]
fn cap_attachments__forget_not_everything_because_the_clock_jumped() {
    let bench = Bench::new();
    let (running, ..) = one_of_each(&bench);
    // Everything was used a year ago, and so was the application, as far as the clock knows.
    wait(running.1.save_local(LOOKED.to_owned(), days_ago(365).to_string())).unwrap();
    end(running);
    age(&cache(&bench), 365);
    let (_accounts, backend) = bench.synced();
    let looked = || wait(backend.load_local(LOOKED.to_owned())).unwrap().unwrap();
    eventually("it has looked", || looked() > days_ago(1).to_string());
    assert_eq!(all_files(&cache(&bench)), 2);
}

#[test]
fn cap_attachments__forget_keeps_the_files_of_version_0_2_0() {
    let bench = Bench::new();
    let running = bench.synced();
    let (_, file) = notes(&running.1, &bench);
    wait_for_files(&bench, 1);
    end(running);
    let cache = cache(&bench);
    fs::remove_dir_all(cache.join("ahead")).unwrap();
    let place = cache.join("files").join(bench.ids.notes.as_str());
    fs::create_dir_all(&place).unwrap();
    fs::write(place.join("notes.txt"), "from before").unwrap();
    age(&cache, 20);
    let settings = bench.settings().with_glance(Duration::from_millis(10));
    let (_accounts, backend) = ready(wait(start_with(settings, engine)).unwrap());
    let looked = || wait(backend.load_local(LOOKED.to_owned())).unwrap().unwrap();
    let long_ago = days_ago(2).to_string();
    wait(backend.save_local(LOOKED.to_owned(), long_ago.clone())).unwrap();
    eventually("it has looked", || looked() > long_ago);
    let path = wait(backend.attachment_file(file)).unwrap();
    assert_eq!(fs::read(path).unwrap(), b"from before", "nobody asked Wrike again");
}

#[test]
fn cap_attachments__forget_all_at_once_but_never_what_wrike_does_not_have() {
    let bench = Bench::new();
    let ((_accounts, backend), notes, picture) = one_of_each(&bench);
    let kept = wait(backend.keep_file("Pasted.png".into(), b"a picture".to_vec())).unwrap();
    let limit = wait(backend.file_use()).unwrap().limit;
    let left = wait(backend.forget_files()).unwrap();
    let use_of_notes = FileUse { files: 1, bytes: NOTES, limit };
    assert_eq!(left, use_of_notes, "a program may be about to open the notes");
    age(&cache(&bench), 1);
    let nothing = FileUse { files: 0, bytes: 0, limit };
    assert_eq!(wait(backend.forget_files()), Ok(nothing));
    assert_eq!(wait(backend.set_file_limit(0)).unwrap().files, 0);
    assert_eq!(fs::read(kept).unwrap(), b"a picture");
    wait(backend.set_file_limit(limit)).unwrap();
    for file in [notes, picture] {
        assert!(wait(backend.attachment_file(file)).unwrap().is_file(), "it comes back");
    }
}

#[test]
fn cap_attachments__limit_tells_what_files_take_and_survives_a_restart() {
    let bench = Bench::new();
    let ((accounts, backend), _, picture) = one_of_each(&bench);
    let all = FileUse { files: 2, bytes: NOTES + 1000, limit: 500_000_000 };
    assert_eq!(wait(backend.file_use()), Ok(all));
    let preview = wait(backend.attachment_preview(picture)).unwrap();
    let size = fs::metadata(preview).unwrap().len();
    let with_preview = FileUse { files: 3, bytes: all.bytes + size, ..all };
    assert_eq!(wait(backend.file_use()), Ok(with_preview), "small pictures count as well");
    age(&cache(&bench), 1);

    let small = FileUse { files: 1, bytes: NOTES, limit: 100 };
    assert_eq!(wait(backend.set_file_limit(100)), Ok(small), "what somebody opened goes last");
    let (_accounts, backend) = restart(&bench, (accounts, backend));
    assert_eq!(wait(backend.file_use()), Ok(small));
}

#[test]
fn cap_attachments__limit_is_not_reached_by_fetching_ahead() {
    let bench = Bench::new();
    let first = attach(&bench, "1.png", 1000);
    attach(&bench, "2.png", 2000);
    let (_accounts, backend) = bench.synced();
    wait(backend.set_file_limit(2000)).unwrap();
    let task = open_sand(&backend, &bench);
    wait_for_files(&bench, 2);
    pause(100);
    let expected = [bench.ids.notes.clone(), first];
    assert_eq!(asked(&bench), expected);
    // The user may open whatever they want, and then what nobody opened makes room.
    let path = wait(backend.attachment_file(named(&backend, task, "2.png"))).unwrap();
    wait_for_files(&bench, 1);
    assert!(path.exists());
    pause(50);
    assert_eq!(asked(&bench).len(), 3, "what the limit took away is not fetched again");
}
