//! Attachments in both directions.
#![expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]

mod keeping;
mod pictures;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use api::wire::AttachmentType;
use api::{Id, Request};
use model::{AttachmentId, Backend, BackendError, Edit, SyncPhase, TaskId};
use sim::{Call, Fault};

use super::buses::{FakeSystem, PrivateBus};
use super::{Bench, engine, eventually, find, pause, ready, submit, until, wait};
use crate::account::start_with;
use crate::settings::Bus;
use crate::{Accounts, LocalBackend};

/// More than what is fetched ahead.
const LARGE: usize = 3_000_000;
/// Between two parts of a file that never arrives while a test waits.
const FOREVER: Duration = Duration::from_secs(600);

/// The file on the task that has one.
pub(super) fn notes(backend: &LocalBackend, bench: &Bench) -> (TaskId, AttachmentId) {
    let title = bench.sim().world().task(&bench.ids.sand).unwrap().title.unwrap();
    let task = find(backend, &title).unwrap();
    backend.set_viewing(None, Some(task));
    let files = || wait(backend.detail(task)).unwrap().attachments;
    until(backend, "the file is known", || !files().is_empty());
    (task, files()[0].id)
}

fn downloads(bench: &Bench) -> usize {
    let sim = bench.sim();
    let is_download = |call: &Call| {
        use Request::{DownloadAttachment, DownloadPreview};
        matches!(call, Call::Client(DownloadAttachment { .. } | DownloadPreview { .. }))
    };
    sim.log().entries().iter().filter(|entry| is_download(&entry.call)).count()
}

/// Every file that was asked for, in this order, whether it was handed out or not.
fn asked(bench: &Bench) -> Vec<Id> {
    let sim = bench.sim();
    let id = |call: &Call| match call {
        Call::Client(Request::DownloadAttachment { id, .. }) => Some(id.clone()),
        _ => None,
    };
    sim.log().entries().iter().filter_map(|entry| id(&entry.call)).collect()
}

fn finished(bench: &Bench) -> Vec<Id> {
    let sim = bench.sim();
    let id = |call: &Call| match call {
        Call::Client(Request::DownloadAttachment { id, .. }) => Some(id.clone()),
        _ => None,
    };
    let good = sim.log().entries().iter().filter(|entry| entry.result.is_ok());
    good.filter_map(|entry| id(&entry.call)).collect()
}

/// Adds a file to the task that has the notes.
fn attach(bench: &Bench, name: &str, size: usize) -> Id {
    bench.sim().outside().attach(&bench.ids.sand, name, size).unwrap()
}

/// Opens the task that has the notes. Its files may not be known yet.
fn open_sand(backend: &LocalBackend, bench: &Bench) -> TaskId {
    let title = bench.sim().world().task(&bench.ids.sand).unwrap().title.unwrap();
    let task = find(backend, &title).unwrap();
    backend.set_viewing(None, Some(task));
    task
}

fn named(backend: &LocalBackend, task: TaskId, name: &str) -> AttachmentId {
    let file = || {
        let files = wait(backend.detail(task)).unwrap().attachments;
        files.iter().find(|file| file.name == name).map(|file| file.id)
    };
    until(backend, "the file is known", || file().is_some());
    file().unwrap()
}

/// The directory of the only account.
fn cache(bench: &Bench) -> PathBuf {
    bench.dir.path().join("cache").join(bench.data().file_name().unwrap())
}

fn wait_for_files(bench: &Bench, count: usize) {
    eventually("the files are here", || {
        all_files(&cache(bench).join("ahead")) + all_files(&cache(bench).join("files")) == count
    });
}

#[test]
fn cap_attachments__open_downloads_once_and_works_offline() {
    let mut bench = Bench::new();
    let (_accounts, backend) = bench.synced();
    let (_, file) = notes(&backend, &bench);
    let expected = bench.sim().world().attachment_bytes(&bench.ids.notes).unwrap().to_vec();

    // A double click, and a view that wants it as well.
    let answers: Vec<_> = (0..5).map(|_| backend.attachment_file(file)).collect();
    let paths: Vec<_> = answers.into_iter().map(|answer| wait(answer).unwrap()).collect();
    assert_eq!(downloads(&bench), 1);
    assert!(paths.iter().all(|path| path == &paths[0]));
    assert_eq!(paths[0].file_name().unwrap(), "notes.txt", "programs show the name");
    assert_eq!(std::fs::read(&paths[0]).unwrap(), expected);
    let mode = std::fs::metadata(&paths[0]).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o400, "changes to the copy would be lost");

    bench.disconnect();
    assert_eq!(wait(backend.attachment_file(file)).unwrap(), paths[0]);
    std::fs::remove_file(&paths[0]).unwrap();
    assert_eq!(wait(backend.attachment_file(file)), Err(BackendError::Offline));
}

#[test]
fn a_file_can_be_opened_right_after_the_start() {
    let bench = Bench::new();
    let (accounts, backend) = bench.synced();
    let (_, file) = notes(&backend, &bench);
    wait(accounts.close()).unwrap();
    drop((accounts, backend));
    let (_accounts, backend) = bench.synced();
    // Its name comes from Wrike, because no view has asked for the task yet.
    let path = wait(backend.attachment_file(file)).unwrap();
    assert_eq!(path.file_name().unwrap(), "notes.txt");
}

#[test]
fn a_failed_download_leaves_nothing_behind() {
    let bench = Bench::new();
    let photo = attach(&bench, "photo.jpg", LARGE);
    let (_accounts, backend) = bench.synced();
    let task = open_sand(&backend, &bench);
    let file = named(&backend, task, "photo.jpg");
    // The small one was fetched ahead.
    wait_for_files(&bench, 1);
    let cache = bench.dir.path().join("cache");
    bench.sim().faults().next_download(Fault::AnswerLost);
    assert_eq!(wait(backend.attachment_file(file)), Err(BackendError::Offline));
    assert_eq!(all_files(&cache), 1);
    wait(backend.attachment_file(file)).unwrap();
    assert_eq!(all_files(&cache), 2);
    assert_eq!(finished(&bench).last(), Some(&photo));
}

fn all_files(dir: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
    entries
        .map(|entry| entry.unwrap().path())
        .map(|path| if path.is_dir() { all_files(&path) } else { 1 })
        .sum()
}

#[test]
fn unknown_files_and_missing_previews_are_not_found() {
    let bench = Bench::new();
    let (_accounts, backend) = bench.synced();
    let unknown = AttachmentId(987_654);
    assert_eq!(wait(backend.attachment_file(unknown)), Err(BackendError::NotFound));
    let (_, file) = notes(&backend, &bench);
    match wait(backend.attachment_preview(file)) {
        Ok(path) => assert!(path.is_file()),
        Err(error) => assert_eq!(error, BackendError::NotFound),
    }
}

#[test]
fn cap_attachments__add_a_pasted_file_that_goes_when_wrike_has_it() {
    let bench = Bench::new();
    let (_accounts, backend) = bench.synced();
    let (task, _) = notes(&backend, &bench);
    let kept = wait(backend.keep_file("Pasted.png".into(), b"a picture".to_vec())).unwrap();
    assert!(kept.starts_with(bench.data()), "with the data, because it is the only copy");
    // The upload arrives, but the answer does not: the file must stay until that is known.
    bench.sim().faults().next_write(Fault::AnswerLost);
    submit(&backend, Edit::AddAttachment { task, path: kept.clone() });

    until(&backend, "uploaded", || backend.unsent() == 0);
    until(&backend, "deleted", || !kept.exists());
    let sim = bench.sim();
    let uploaded: Vec<_> = sim
        .world()
        .attachments()
        .into_iter()
        .filter(|file| file.name.as_deref() == Some("Pasted.png"))
        .collect();
    let [uploaded] = &uploaded[..] else { panic!("sent {} times", uploaded.len()) };
    assert_eq!(sim.world().attachment_bytes(&uploaded.id).unwrap(), b"a picture");
    drop(sim);
    let detail = wait(backend.detail(task)).unwrap();
    let id = detail.attachments.iter().find(|file| file.name == "Pasted.png").unwrap().id;
    let again = wait(backend.attachment_file(id)).unwrap();
    assert_eq!(std::fs::read(again).unwrap(), b"a picture", "from now on it comes from Wrike");
}

#[test]
fn a_pasted_file_survives_undo_and_redo() {
    let mut bench = Bench::new();
    let (_accounts, backend) = bench.synced();
    let (task, _) = notes(&backend, &bench);
    let sim = bench.disconnect();
    until(&backend, "offline", || backend.sync_status().phase == SyncPhase::Offline);
    let kept = wait(backend.keep_file("Pasted.png".into(), b"a picture".to_vec())).unwrap();
    let receipt = submit(&backend, Edit::AddAttachment { task, path: kept.clone() });
    let undone = wait(backend.undo(receipt.undo)).unwrap();
    assert_eq!(backend.unsent(), 0);
    assert!(kept.exists());
    wait(backend.undo(undone.undo)).unwrap();
    assert_eq!(backend.unsent(), 1);
    bench.reconnect(sim);
    until(&backend, "uploaded", || backend.unsent() == 0 && !kept.exists());
}

#[test]
fn a_file_that_is_called_like_an_unfinished_download_is_kept_too() {
    let mut bench = Bench::new();
    let (_accounts, backend) = bench.synced();
    let (task, _) = notes(&backend, &bench);
    let kept = wait(backend.keep_file("Hull.part".into(), b"steel".to_vec())).unwrap();
    submit(&backend, Edit::AddAttachment { task, path: kept });
    until(&backend, "uploaded", || backend.unsent() == 0);
    let files = wait(backend.detail(task)).unwrap().attachments;
    let id = files.iter().find(|file| file.name == "Hull.part").unwrap().id;
    let path = wait(backend.attachment_file(id)).unwrap();
    bench.disconnect();
    assert_eq!(wait(backend.attachment_file(id)), Ok(path));
}

#[test]
fn the_rest_of_a_download_goes_when_the_application_ends() {
    let bench = Bench::new();
    let (accounts, backend) = bench.synced();
    let (_, file) = notes(&backend, &bench);
    wait(backend.attachment_file(file)).unwrap();
    wait(accounts.close()).unwrap();
    drop((accounts, backend));
    // As after a crash.
    let cache = bench.dir.path().join("cache").join(bench.data().file_name().unwrap());
    let rest = cache.join("partial/7");
    std::fs::create_dir_all(&rest).unwrap();
    std::fs::write(rest.join("notes.txt.part"), "half").unwrap();
    let _running = bench.start();
    assert_eq!(all_files(&cache), 1, "only the complete one");
}

#[test]
fn cap_attachments__ahead_small_files_open_at_once_and_offline() {
    let mut bench = Bench::new();
    let mut expected = vec![bench.ids.notes.clone()];
    // The largest first, but they come in the order of their size.
    let large = attach(&bench, "video.mp4", LARGE);
    let small: Vec<_> =
        (1..=10).rev().map(|n| attach(&bench, &format!("{n}.png"), n * 50_000)).collect();
    expected.extend(small.into_iter().rev());
    for (name, kind) in [("Plan", AttachmentType::Google), ("Board", AttachmentType::Whiteboard)] {
        bench.sim().outside().attach_link(&bench.ids.sand, name, kind).unwrap();
    }
    let (_accounts, backend) = bench.synced();
    let task = open_sand(&backend, &bench);
    wait_for_files(&bench, 11);
    assert_eq!(finished(&bench), expected);

    // Whatever comes next would come before this one.
    let video = named(&backend, task, "video.mp4");
    wait(backend.attachment_file(video)).unwrap();
    expected.push(large);
    assert_eq!(asked(&bench), expected);

    bench.disconnect();
    for file in wait(backend.detail(task)).unwrap().attachments {
        if let Some(size) = file.size {
            let path = wait(backend.attachment_file(file.id)).unwrap();
            assert_eq!(path.file_name().unwrap(), &*file.name);
            assert_eq!(std::fs::metadata(path).unwrap().len(), size);
        }
    }
}

#[test]
fn cap_attachments__ahead_also_what_is_added_while_the_task_is_open() {
    let bench = Bench::new();
    let (_accounts, backend) = bench.synced();
    let task = open_sand(&backend, &bench);
    wait_for_files(&bench, 1);
    let later = attach(&bench, "later.png", 1000);
    backend.sync_now();
    named(&backend, task, "later.png");
    wait_for_files(&bench, 2);
    assert_eq!(finished(&bench), [bench.ids.notes.clone(), later]);
}

#[test]
fn cap_attachments__ahead_not_more_than_20_mb_for_one_task() {
    let bench = Bench::new();
    let files: Vec<_> = (0..11).map(|n| attach(&bench, &format!("{n}.png"), 1_900_000)).collect();
    let (_accounts, backend) = bench.synced();
    let task = open_sand(&backend, &bench);
    wait_for_files(&bench, 11);
    let last = asked(&bench);
    assert_eq!(last.len(), 11, "the notes and ten pictures have 19 MB");
    let left = files.iter().position(|file| !last.contains(file)).unwrap();
    wait(backend.attachment_file(named(&backend, task, &format!("{left}.png")))).unwrap();
    assert_eq!(asked(&bench).len(), 12, "nothing else was fetched meanwhile");
}

#[test]
fn cap_attachments__ahead_stops_when_another_task_is_opened() {
    let bench = Bench::new();
    let slow = attach(&bench, "slow.png", 1_000_000);
    let other = bench.sim().outside().attach(&bench.ids.paint, "paint.png", 1000).unwrap();
    let (_accounts, backend) = bench.synced();
    bench.sim().quirks().download_pause = FOREVER;
    // The notes fit into the first part and arrive, but the next one does not.
    open_sand(&backend, &bench);
    let partial = cache(&bench).join("partial");
    eventually("it began", || asked(&bench).len() == 2 && all_files(&partial) == 1);
    bench.sim().quirks().download_pause = Duration::ZERO;
    let paint = find(&backend, "Paint the hull").unwrap();
    backend.set_viewing(None, Some(paint));
    wait_for_files(&bench, 2);
    eventually("nothing half-downloaded stays", || all_files(&partial) == 0);
    assert_eq!(asked(&bench), [bench.ids.notes.clone(), slow.clone(), other]);
    assert!(!cache(&bench).join("ahead").join(slow.as_str()).exists());
}

#[test]
fn cap_attachments__ahead_never_on_a_metered_connection() {
    let (bus, bench) = (PrivateBus::new(), Bench::new());
    let system = FakeSystem::start(&bus);
    system.metered(&bus, 1);
    let settings = bench.settings().with_buses(Bus::None, bus.bus());
    let (_accounts, backend) = ready(wait(start_with(settings, engine)).unwrap());
    until(&backend, "synced", || backend.sync_status().last_success.is_some());
    let (_, file) = notes(&backend, &bench);
    pause(100);
    assert_eq!(asked(&bench), []);
    // What the user asks for comes all the same.
    wait(backend.attachment_file(file)).unwrap();
    assert_eq!(asked(&bench).len(), 1);
    attach(&bench, "later.png", 1000);
    system.metered(&bus, 4);
    backend.sync_now();
    wait_for_files(&bench, 2);
}

#[test]
fn cap_attachments__ahead_waits_for_what_the_user_asked_for() {
    let bench = Bench::new();
    attach(&bench, "video.mp4", LARGE);
    let (_accounts, backend) = bench.synced();
    let task = open_sand(&backend, &bench);
    let video = named(&backend, task, "video.mp4");
    wait_for_files(&bench, 1);
    bench.sim().quirks().download_pause = FOREVER;
    let answer = backend.attachment_file(video);
    until(&backend, "it began", || asked(&bench).len() == 2);
    attach(&bench, "later.png", 1000);
    backend.sync_now();
    named(&backend, task, "later.png");
    pause(100);
    assert_eq!(asked(&bench).len(), 2);
    bench.sim().quirks().download_pause = Duration::ZERO;
    drop(answer);
    wait_for_files(&bench, 2);
}

#[test]
fn cap_attachments__ahead_a_failure_is_silent_and_not_repeated() {
    let bench = Bench::new();
    let good = attach(&bench, "good.png", 1000);
    bench.sim().faults().next_download(Fault::ServerError { code: 500, applied: false });
    let (_accounts, backend) = bench.synced();
    let (_, file) = notes(&backend, &bench);
    wait_for_files(&bench, 1);
    let both = [bench.ids.notes.clone(), good];
    assert_eq!(asked(&bench), both, "the next one is fetched all the same");
    assert_eq!(backend.sync_status().phase, SyncPhase::Idle);
    // Something new makes it look again, but the one that failed would come first.
    attach(&bench, "later.png", 2000);
    backend.sync_now();
    wait_for_files(&bench, 2);
    assert_eq!(asked(&bench).len(), 3);
    wait(backend.attachment_file(file)).unwrap();
    assert_eq!(asked(&bench).len(), 4, "opening it tries again");
}

#[test]
fn cap_attachments__large_shows_how_far_it_is() {
    let bench = Bench::new();
    attach(&bench, "video.mp4", LARGE);
    let (_accounts, backend) = bench.synced();
    let task = open_sand(&backend, &bench);
    let video = named(&backend, task, "video.mp4");
    assert!(wait(backend.attachment_progress(video).recv()).is_err(), "there is no download");
    bench.sim().quirks().download_pause = Duration::from_millis(2);
    let answer = backend.attachment_file(video);
    let progress = backend.attachment_progress(video);
    let mut seen = Vec::new();
    while let Ok(now) = wait(progress.recv()) {
        assert_eq!(now.total, Some(LARGE as u64));
        seen.push(now.done);
    }
    assert!(seen.len() > 3 && seen.is_sorted(), "{seen:?}");
    assert_eq!(seen.last(), Some(&(LARGE as u64)));
    let path = wait(answer).unwrap();
    assert_eq!(std::fs::metadata(path).unwrap().len(), LARGE as u64);
    assert!(wait(backend.attachment_progress(video).recv()).is_err());
}

/// Opens a file that never arrives, and waits until its first part is here.
fn begin(
    backend: &LocalBackend,
    bench: &Bench,
    file: AttachmentId,
) -> (model::Reply<PathBuf>, async_channel::Receiver<model::DownloadProgress>) {
    bench.sim().quirks().download_pause = FOREVER;
    let answer = backend.attachment_file(file);
    let progress = backend.attachment_progress(file);
    while wait(progress.recv()).unwrap().done == 0 {}
    (answer, progress)
}

#[test]
fn cap_attachments__large_can_be_given_up() {
    let bench = Bench::new();
    attach(&bench, "video.mp4", LARGE);
    let (_accounts, backend) = bench.synced();
    let task = open_sand(&backend, &bench);
    let video = named(&backend, task, "video.mp4");
    wait_for_files(&bench, 1);
    let (answer, progress) = begin(&backend, &bench, video);
    drop(answer);
    while wait(progress.recv()).is_ok() {}
    let partial = cache(&bench).join("partial");
    eventually("nothing half-downloaded stays", || all_files(&partial) == 0);
    assert_eq!(wait(backend.file_use()).unwrap().files, 1);
    // It can be opened again, from the beginning.
    bench.sim().quirks().download_pause = Duration::ZERO;
    let path = wait(backend.attachment_file(video)).unwrap();
    assert_eq!(std::fs::metadata(path).unwrap().len(), LARGE as u64);
}

#[test]
fn cap_attachments__large_goes_on_while_somebody_else_waits() {
    let bench = Bench::new();
    attach(&bench, "video.mp4", LARGE);
    let (_accounts, backend) = bench.synced();
    let task = open_sand(&backend, &bench);
    let video = named(&backend, task, "video.mp4");
    wait_for_files(&bench, 1);
    bench.sim().quirks().download_pause = Duration::from_millis(5);
    let (first, second) = (backend.attachment_file(video), backend.attachment_file(video));
    let progress = backend.attachment_progress(video);
    while wait(progress.recv()).unwrap().done == 0 {}
    drop(first);
    assert!(wait(second).unwrap().is_file());
    assert_eq!(asked(&bench).len(), 2, "the notes and the video");
}

#[test]
fn a_file_that_is_being_fetched_ahead_is_not_asked_for_again() {
    let bench = Bench::new();
    let slow = attach(&bench, "slow.png", 1_000_000);
    let (_accounts, backend) = bench.synced();
    bench.sim().quirks().download_pause = Duration::from_millis(20);
    let task = open_sand(&backend, &bench);
    until(&backend, "it began", || asked(&bench).last() == Some(&slow));
    let file = named(&backend, task, "slow.png");
    let answer = backend.attachment_file(file);
    // Closing the task does not take it away from the user.
    backend.set_viewing(None, None);
    let path = wait(answer).unwrap();
    assert!(path.starts_with(cache(&bench).join("files")), "it counts as opened");
    assert_eq!(asked(&bench).len(), 2);
}
