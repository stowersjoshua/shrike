//! What a view can rely on when it creates, renames and deletes folders in the demo. What every
//! backend promises about them is in `model::conformance`.
#![expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]
#![expect(clippy::unwrap_used, reason = "helpers outside test functions fail the test, too")]

mod support;

use demo::known::{folders, people, statuses, tasks};
use demo::{Clock, DataSet, DemoBackend, Options, Sending};
use model::{
    AttentionItem, Backend, BackendError, Edit, EditBatch, Event, FolderId, Importance, NewFolder,
    NewTask, Problem, Receipt, Resolution, Schedule, Scope, SyncPhase, SyncState, TaskId,
};
use support::{drain, wait};

const OPEN: FolderId = folders::HARBOR_DRONE;
/// Directly in the open folder. Subtasks are there only through their parent.
const MOVED: [TaskId; 2] = [tasks::OPERATOR_CONSOLE, tasks::PILOT_REVIEW];

fn with(sending: Sending) -> DemoBackend {
    let clock = Clock::fixed();
    DemoBackend::with(DataSet::new(&clock), clock, Options { sending, ..Options::default() })
}

fn submit(backend: &DemoBackend, edits: Vec<Edit>) -> Receipt {
    wait(backend.submit(EditBatch { label: "Test".to_owned(), edits })).unwrap()
}

fn new_folder(title: &str, parent: FolderId) -> Edit {
    Edit::CreateFolder(NewFolder { title: title.to_owned(), parent })
}

fn create(backend: &DemoBackend, title: &str, parent: FolderId) -> FolderId {
    submit(backend, vec![new_folder(title, parent)]).folders[0]
}

fn new_task(title: &str, folder: FolderId) -> NewTask {
    NewTask {
        title: title.to_owned(),
        folder: Some(folder),
        parent: None,
        status: None,
        schedule: Schedule::UNSCHEDULED,
        assignees: Vec::new(),
        importance: Importance::Normal,
        description: String::new(),
        place: None,
    }
}

/// What "Move to New Folder" submits.
fn collect(backend: &DemoBackend) -> Receipt {
    let mut edits = vec![new_folder("Sea trials", folders::PROGRAMS)];
    for task in MOVED {
        edits.push(Edit::AddFolder(task, FolderId::in_batch(0)));
        edits.push(Edit::RemoveFolder(task, OPEN));
    }
    submit(backend, edits)
}

fn title(backend: &DemoBackend, folder: FolderId) -> Option<String> {
    backend.catalog().folders.get(&folder).map(|folder| folder.title.clone())
}

fn is_in(backend: &DemoBackend, folder: FolderId) -> [bool; 2] {
    let set = wait(backend.tasks(Scope::Folder(folder))).unwrap();
    MOVED.map(|id| set.tasks.iter().any(|task| task.id == id))
}

/// Without those that the data set starts with.
fn attention(backend: &DemoBackend) -> Vec<AttentionItem> {
    wait(backend.attention()).unwrap().split_off(4)
}

fn why<T: std::fmt::Debug>(answer: Result<T, BackendError>) -> String {
    let Err(BackendError::Invalid(why)) = answer else { panic!("not refused: {answer:?}") };
    why
}

#[test]
fn cap_folders__collect_moves_tasks_into_a_new_folder_with_one_undo() {
    for sending in [Sending::AtOnce, Sending::OnRequest] {
        let backend = with(sending);
        let pending = backend.sync_status().pending;
        let receipt = collect(&backend);
        let id = receipt.folders[0];
        assert_eq!((is_in(&backend, id), is_in(&backend, OPEN)), ([true; 2], [false; 2]));
        backend.sync_now();
        assert_eq!(backend.sync_status().pending, pending, "all of it reached Wrike");
        assert_eq!((is_in(&backend, id), is_in(&backend, OPEN)), ([true; 2], [false; 2]));

        let undone = wait(backend.undo(receipt.undo)).unwrap();
        backend.sync_now();
        assert_eq!(title(&backend, id), None);
        assert_eq!(is_in(&backend, OPEN), [true; 2]);

        wait(backend.undo(undone.undo)).unwrap();
        backend.sync_now();
        assert_eq!(title(&backend, id).as_deref(), Some("Sea trials"));
        assert_eq!((is_in(&backend, id), is_in(&backend, OPEN)), ([true; 2], [false; 2]));
        assert_eq!(attention(&backend), []);
    }
}

#[test]
fn cap_folders__rename_shows_at_once_and_reaches_wrike() {
    let backend = with(Sending::OnRequest);
    let events = backend.subscribe();
    let pending = backend.sync_status().pending;
    let receipt = submit(&backend, vec![Edit::RenameFolder(OPEN, " Harbor Drone 2 ".to_owned())]);
    assert_eq!(title(&backend, OPEN).as_deref(), Some("Harbor Drone 2"));
    assert_eq!(backend.sync_status().pending, pending + 1);
    let told = drain(&events);
    assert!(matches!(told[..], [Event::CatalogChanged, Event::Sync(_)]), "{told:?}");

    backend.sync_now();
    assert_eq!(backend.sync_status().pending, pending);
    assert_eq!(title(&backend, OPEN).as_deref(), Some("Harbor Drone 2"));
    assert!(!drain(&events).contains(&Event::CatalogChanged), "nothing new to see");
    wait(backend.undo(receipt.undo)).unwrap();
    assert_eq!(title(&backend, OPEN).as_deref(), Some("Harbor Drone"));
}

#[test]
fn renaming_what_a_colleague_renamed_is_a_conflict() {
    for how in [Resolution::UseMine, Resolution::Discard] {
        let backend = with(Sending::OnRequest);
        submit(&backend, vec![Edit::RenameFolder(OPEN, "Mine".to_owned())]);
        backend.colleague(people::INES, &Edit::RenameFolder(OPEN, "Theirs".to_owned())).unwrap();
        assert_eq!(title(&backend, OPEN).as_deref(), Some("Mine"), "an unsent edit stays on top");
        backend.sync_now();
        assert_eq!(title(&backend, OPEN).as_deref(), Some("Theirs"));

        let item = attention(&backend).pop().unwrap();
        assert!(item.is_about_folder());
        assert_eq!((item.task, item.edit.folder()), (None, Some(OPEN)));
        assert_eq!(item.task_title, "Theirs");
        let problem = Problem::Conflict { mine: "Mine".into(), theirs: "Theirs".into() };
        assert_eq!(item.problem, problem);
        wait(backend.resolve(item.id, how)).unwrap();
        backend.sync_now();
        let expected = if how == Resolution::UseMine { "Mine" } else { "Theirs" };
        assert_eq!(title(&backend, OPEN).as_deref(), Some(expected));
    }
}

#[test]
fn cap_folders__empty_only_says_what_is_still_in_the_folder() {
    let backend = with(Sending::OnRequest);
    let refuse =
        |folder| why(wait(backend.submit(EditBatch::one("Delete", Edit::DeleteFolder(folder)))));
    assert_eq!(
        refuse(folders::ARCHIVE),
        "“Archive” still has 2 folders in it. Move or delete them first."
    );
    let receipt = submit(&backend, vec![new_folder("Lab", folders::ARCHIVE)]);
    let lab = receipt.folders[0];
    let new = submit(&backend, vec![Edit::CreateTask(new_task("Waits", lab))]);
    let expected = "“Lab” still has 1 task in it. Move or delete it first.";
    assert_eq!(refuse(lab), expected, "a new task that Wrike does not have");
    assert_eq!(why(wait(backend.undo(receipt.undo))), expected);
    assert_eq!(title(&backend, lab).as_deref(), Some("Lab"));

    wait(backend.undo(new.undo)).unwrap();
    wait(backend.undo(receipt.undo)).unwrap();
    assert_eq!(title(&backend, lab), None);
}

#[test]
fn cap_folders__empty_only_counts_what_a_colleague_puts_in() {
    let backend = with(Sending::OnRequest);
    submit(&backend, vec![Edit::DeleteFolder(folders::EMPTY)]);
    assert_eq!(title(&backend, folders::EMPTY), None);
    let theirs = Edit::CreateTask(new_task("Survey the pier", folders::EMPTY));
    let id = backend.colleague(people::INES, &theirs).unwrap()[0];
    assert!(title(&backend, folders::EMPTY).is_some(), "it must not hide the new task");

    backend.sync_now();
    let item = attention(&backend).pop().unwrap();
    assert_eq!(item.edit, Edit::DeleteFolder(folders::EMPTY));
    assert!(matches!(item.problem, Problem::Rejected { message } if message.contains("1 task")));
    let set = wait(backend.tasks(Scope::Folder(folders::EMPTY))).unwrap();
    assert_eq!(set.tasks.iter().map(|task| task.id).collect::<Vec<_>>(), [id]);
    wait(backend.resolve(item.id, Resolution::Discard)).unwrap();
    assert_eq!(attention(&backend), []);
}

#[test]
fn a_folder_with_a_folder_and_a_task_in_it_is_sent_in_order() {
    let backend = DemoBackend::new();
    backend.set_phase(SyncPhase::Offline);
    let pending = backend.sync_status().pending;
    let outer = create(&backend, "Outer", folders::OPERATIONS);
    let inner = create(&backend, "Inner", outer);
    let task = submit(&backend, vec![Edit::CreateTask(new_task("Task", inner))]).created[0];
    assert_eq!(backend.sync_status().pending, pending + 3);
    assert_eq!(backend.catalog().location(inner), "Operations / Outer / Inner");
    assert_eq!(backend.catalog().folders[&outer].permalink, None);

    backend.set_phase(SyncPhase::Idle);
    assert_eq!(backend.sync_status().pending, pending);
    assert!(backend.catalog().folders[&inner].permalink.is_some());
    let row = wait(backend.detail(task)).unwrap().task;
    assert_eq!((&row.folders[..], row.sync), (&[inner][..], SyncState::Synced));
    assert_eq!(row.status, statuses::REQUESTED, "the workflow comes from above");
}

#[test]
fn a_refused_folder_keeps_what_was_moved_into_it_until_the_user_decides() {
    for how in [Resolution::UseMine, Resolution::Discard] {
        let backend = with(Sending::OnRequest);
        let pending = backend.sync_status().pending;
        let id = collect(&backend).folders[0];
        backend.refuse_next("You may not create folders here.");
        backend.sync_now();
        let item = attention(&backend).pop().unwrap();
        assert!(item.is_about_folder());
        assert_eq!((item.task, item.task_title.as_str()), (None, "Sea trials"));
        assert!(matches!(item.problem, Problem::Rejected { .. }));
        assert_eq!(is_in(&backend, id), [true; 2], "nothing disappears");
        assert_eq!(backend.sync_status().pending, pending + 4, "and nothing leaves without it");

        wait(backend.resolve(item.id, how)).unwrap();
        backend.sync_now();
        let is_kept = how == Resolution::UseMine;
        assert_eq!(title(&backend, id).is_some(), is_kept);
        assert_eq!(is_in(&backend, OPEN), [!is_kept; 2]);
        assert_eq!((attention(&backend), backend.sync_status().pending), (vec![], pending));
    }
}

#[test]
fn a_refused_folder_with_a_new_task_in_it_is_not_given_up() {
    let backend = with(Sending::OnRequest);
    let id = collect(&backend).folders[0];
    let new = submit(&backend, vec![Edit::CreateTask(new_task("Typed", id))]);
    backend.refuse_next("You may not create folders here.");
    backend.sync_now();
    let item = attention(&backend).pop().unwrap();
    let why = why(wait(backend.resolve(item.id, Resolution::Discard)));
    assert_eq!(why, "“Sea trials” still has 1 task in it. Move or delete it first.");
    assert_eq!(is_in(&backend, id), [true; 2], "not even half of it was given up");

    wait(backend.undo(new.undo)).unwrap();
    wait(backend.resolve(item.id, Resolution::Discard)).unwrap();
    assert_eq!((title(&backend, id), is_in(&backend, OPEN)), (None, [true; 2]));
}

#[test]
fn moving_into_a_folder_that_a_colleague_deleted_loses_no_task() {
    for how in [Resolution::UseMine, Resolution::Discard] {
        let backend = with(Sending::OnRequest);
        let task = MOVED[0];
        submit(
            &backend,
            vec![Edit::AddFolder(task, folders::EMPTY), Edit::RemoveFolder(task, OPEN)],
        );
        backend.colleague(people::INES, &Edit::DeleteFolder(folders::EMPTY)).unwrap();
        backend.sync_now();
        let item = attention(&backend).pop().unwrap();
        assert_eq!(item.task, Some(task));
        let gone = Problem::FolderGone { title: "Autumn surveys".to_owned() };
        assert_eq!(item.problem, gone);
        assert!(is_in(&backend, OPEN)[0], "the task stays where it was");

        wait(backend.resolve(item.id, how)).unwrap();
        backend.sync_now();
        let row = wait(backend.detail(task)).unwrap().task;
        let expected = if how == Resolution::UseMine { folders::EMPTY } else { OPEN };
        assert_eq!((&row.folders[..], row.sync), (&[expected][..], SyncState::Synced));
        assert_eq!(title(&backend, folders::EMPTY).is_some(), how == Resolution::UseMine);
    }
}

#[test]
fn a_move_in_trouble_does_not_stop_a_later_one() {
    let backend = with(Sending::OnRequest);
    let task = MOVED[0];
    submit(&backend, vec![Edit::AddFolder(task, folders::EMPTY)]);
    backend.refuse_next("No.");
    backend.sync_now();
    let edits = vec![Edit::AddFolder(task, folders::TELEMETRY), Edit::RemoveFolder(task, OPEN)];
    submit(&backend, edits);
    let folders = || wait(backend.detail(task)).unwrap().task.folders;
    assert_eq!(folders(), [folders::TELEMETRY]);
    backend.sync_now();
    assert_eq!(folders(), [folders::TELEMETRY]);
    assert_eq!(attention(&backend).len(), 1);
}

#[test]
fn a_deleted_folder_comes_back_only_if_there_is_a_place_for_it() {
    for sending in [Sending::AtOnce, Sending::OnRequest] {
        let backend = with(sending);
        let outer = create(&backend, "Outer", folders::OPERATIONS);
        let inner = create(&backend, "Inner", outer);
        submit(&backend, vec![Edit::RenameFolder(inner, "Better".to_owned())]);
        let first = submit(&backend, vec![Edit::DeleteFolder(inner)]);
        let second = submit(&backend, vec![Edit::DeleteFolder(outer)]);
        let answer = why(wait(backend.undo(first.undo)));
        assert_eq!(answer, "The folder that “Better” was in was deleted.");
        assert_eq!(title(&backend, inner), None);
        let restore = EditBatch::one("Restore", Edit::RestoreFolder(inner));
        assert_eq!(why(wait(backend.submit(restore))), answer);

        wait(backend.undo(second.undo)).unwrap();
        wait(backend.undo(first.undo)).unwrap();
        assert_eq!(backend.catalog().location(inner), "Operations / Outer / Better");
    }
}

#[test]
fn a_new_folder_returns_with_the_name_it_had_last() {
    let backend = DemoBackend::new();
    let receipt = submit(&backend, vec![new_folder("First", folders::OPERATIONS)]);
    let id = receipt.folders[0];
    submit(&backend, vec![Edit::RenameFolder(id, "Second".to_owned())]);
    let undone = wait(backend.undo(receipt.undo)).unwrap();
    assert_eq!(title(&backend, id), None);
    wait(backend.undo(undone.undo)).unwrap();
    assert_eq!(title(&backend, id).as_deref(), Some("Second"));
}
