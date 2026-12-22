//! Attachments in both directions.
#![expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use api::Request;
use model::{AttachmentId, Backend, BackendError, Edit, SyncPhase, TaskId};
use sim::{Call, Fault};

use super::{Bench, find, submit, until, wait};
use crate::LocalBackend;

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
    let (_accounts, backend) = bench.synced();
    let (_, file) = notes(&backend, &bench);
    let cache = bench.dir.path().join("cache");
    // Whichever request comes next, so stop the others.
    backend.set_viewing(None, None);
    bench.sim().faults().rates(sim::Rates { answer_lost: 1.0, ..sim::Rates::default() });
    assert_eq!(wait(backend.attachment_file(file)), Err(BackendError::Offline));
    assert_eq!(all_files(&cache), 0);
    bench.sim().faults().stop();
    wait(backend.attachment_file(file)).unwrap();
    assert_eq!(all_files(&cache), 1);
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
