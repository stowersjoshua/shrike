//! Runs the conformance suite against a small backend, and against broken versions of it to see
//! that the suite notices.

mod answers;
#[expect(dead_code, reason = "uses only a part of the shared test data")]
#[path = "../common/mod.rs"]
mod common;

use std::collections::{BTreeMap, HashMap};
use std::future::ready;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use jiff::Timestamp;
use model::replay::{self, Effect};
use model::{
    Attachment, AttachmentId, Backend, BackendError, Catalog, Changes, Comment, CommentId, Edit,
    Event, FolderId, FolderKind, Link, LinkId, Reply, Scope, Snapshot, SnapshotId, StatusGroup,
    SyncState, Task, TaskId, UndoToken,
};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Fault {
    None,
    KeepsPartOfARefusedBatch,
    AcceptsEverything,
    SaysNothing,
    TellsOnlyOneSubscriber,
    ForgetsAbsentTasks,
    ForgetsSubtasks,
    UndoesEverythingSince,
    UndoesOneEditOnly,
    ReversesComments,
    IgnoresTheLimit,
    IgnoresThePlace,
    KeepsCompletedWork,
    CountsEveryPlace,
    KeepsOneFileOfEachName,
    TrustsFileNames,
    TellsWhatTheUserDid,
    LosesFullFolders,
    HidesNewsOfFolders,
    NamesNoFolders,
    StoresStandIns,
    ShowsNowInsteadOfThen,
    WritesIntoThePast,
    EmptiesTheBin,
    ForgetsTheUsersSnapshots,
}

#[derive(Clone, Debug, PartialEq)]
struct Item {
    task: Task,
    description: String,
    comments: Vec<Comment>,
    files: Vec<(AttachmentId, PathBuf)>,
    deleted: bool,
}

impl Item {
    fn new(task: Task, description: String) -> Self {
        Self { task, description, comments: Vec::new(), files: Vec::new(), deleted: false }
    }

    fn row(&self) -> Task {
        Task { comment_count: self.comments.len() as u32, ..self.task.clone() }
    }
}

#[derive(Clone, Debug, Default)]
struct State {
    generation: u64,
    catalog: Arc<Catalog>,
    /// Deleted folders.
    bin: BTreeMap<FolderId, model::Folder>,
    items: BTreeMap<TaskId, Item>,
    links: Vec<Link>,
    next_id: i64,
}

#[derive(Debug, Default)]
struct Inner {
    state: State,
    /// The state before and after each batch.
    batches: Vec<(State, State)>,
    local: HashMap<String, String>,
    subscribers: Vec<async_channel::Sender<Event>>,
    kept: usize,
    snapshots: Vec<(Snapshot, State)>,
    /// Latest first.
    opened: Vec<SnapshotId>,
}

#[derive(Debug)]
struct MemoryBackend {
    fault: Fault,
    dir: Folder,
    inner: Mutex<Inner>,
}

/// A new folder that goes with the backend.
#[derive(Debug)]
struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let number = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("model-conformance-{}-{number}", std::process::id());
        Self(std::env::temp_dir().join(name))
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn reply<T: Send + 'static>(value: Result<T, BackendError>) -> Reply<T> {
    Box::pin(ready(value))
}

fn backend(fault: Fault) -> Arc<dyn Backend> {
    let mut catalog = common::catalog();
    let id = FolderId(4);
    let mut separate = catalog.folders[&FolderId(1)].clone();
    separate.id = id;
    separate.kind = FolderKind::Space;
    separate.children.clear();
    catalog.folders.insert(id, separate);
    catalog.spaces.push(id);
    let field = model::Field {
        id: model::FieldId(3),
        title: "Note".to_owned(),
        kind: model::FieldKind::Text,
        read_only: false,
    };
    catalog.fields.insert(field.id, field);
    let items =
        common::tasks(60, 7).into_iter().map(|task| (task.id, Item::new(task, String::new())));
    let catalog = Arc::new(catalog);
    let state = State { catalog, items: items.collect(), next_id: 1_000, ..State::default() };
    let inner = Inner { state, ..Inner::default() };
    Arc::new(MemoryBackend { fault, dir: Folder::new(), inner: Mutex::new(inner) })
}

impl MemoryBackend {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Tells everyone about the difference to the old state.
    fn publish(&self, inner: &mut Inner, old: State) -> UndoToken {
        inner.state.generation = old.generation + 1;
        let new = inner.state.clone();
        let mut tasks: Vec<TaskId> = new.items.keys().chain(old.items.keys()).copied().collect();
        tasks.sort_unstable();
        tasks.dedup();
        let links_of = |state: &State, id: TaskId| -> Vec<Link> {
            let touches = |l: &&Link| l.predecessor == id || l.successor == id;
            state.links.iter().filter(touches).copied().collect()
        };
        tasks.retain(|id| {
            old.items.get(id) != new.items.get(id) || links_of(&old, *id) != links_of(&new, *id)
        });
        let is_new = *old.catalog != *new.catalog && self.fault != Fault::HidesNewsOfFolders;
        inner.batches.push((old, new));
        let changes = Changes { generation: inner.state.generation, tasks, reset: false };
        let count = match self.fault {
            Fault::SaysNothing => 0,
            Fault::TellsOnlyOneSubscriber => 1,
            _ => usize::MAX,
        };
        inner.subscribers.retain(|s| !s.is_closed());
        for subscriber in inner.subscribers.iter().take(count) {
            if is_new {
                let _ = subscriber.try_send(Event::CatalogChanged);
            }
            let _ = subscriber.try_send(Event::Changed(changes.clone()));
        }
        UndoToken(i64::try_from(inner.batches.len()).unwrap_or(0) - 1)
    }

    fn in_scope(&self, inner: &Inner, scope: Scope, id: TaskId) -> bool {
        let Some(item) = inner.state.items.get(&id).filter(|item| !item.deleted) else {
            return false;
        };
        let catalog = &inner.state.catalog;
        match scope {
            Scope::MyWork => {
                catalog.me.is_some_and(|me| item.task.assignees.contains(&me))
                    && (self.fault == Fault::KeepsCompletedWork
                        || catalog.status_group(item.task.status) == StatusGroup::Active)
            }
            Scope::Folder(folder) => {
                let folders = catalog.folders_under(folder);
                let mut open = vec![id];
                let mut seen = open.clone();
                while let Some(id) = open.pop() {
                    let Some(item) = inner.state.items.get(&id).filter(|item| !item.deleted) else {
                        continue;
                    };
                    if item.task.folders.iter().any(|f| folders.contains(f)) {
                        return true;
                    }
                    if self.fault == Fault::ForgetsSubtasks {
                        return false;
                    }
                    for parent in &item.task.parents {
                        if !seen.contains(parent) {
                            seen.push(*parent);
                            open.push(*parent);
                        }
                    }
                }
                false
            }
        }
    }

    /// Refuses what the folders do not allow.
    fn check_folder(&self, state: &State, edit: &Edit) -> Result<(), BackendError> {
        let inside = |item: &&Item| {
            !item.deleted && edit.folder().is_some_and(|id| item.task.folders.contains(&id))
        };
        let tasks = state.items.values().filter(inside).count();
        match replay::check_folder(&state.catalog, edit, tasks) {
            Err(BackendError::Invalid(why)) if why.contains(" still has ") => {
                if self.fault == Fault::LosesFullFolders {
                    Ok(())
                } else {
                    Err(BackendError::Invalid(why))
                }
            }
            _ if self.fault == Fault::AcceptsEverything => Ok(()),
            other => other,
        }
    }

    fn apply_to_folders(
        &self,
        state: &mut State,
        edit: &Edit,
        fresh: FolderId,
    ) -> Result<(), BackendError> {
        self.check_folder(state, edit)?;
        let catalog = Arc::make_mut(&mut state.catalog);
        match edit {
            Edit::CreateFolder(new) => catalog.put_folder(replay::create_folder(fresh, new)),
            Edit::RenameFolder(id, title) => _ = catalog.rename_folder(*id, title),
            Edit::DeleteFolder(id) => {
                let old = catalog.remove_folder(*id);
                state.bin.extend(old.map(|old| (old.id, old)));
            }
            Edit::RestoreFolder(id) => {
                catalog.put_folder(state.bin.remove(id).ok_or(BackendError::NotFound)?);
            }
            _ => {}
        }
        Ok(())
    }

    /// Puts back the folders that a batch changed.
    fn put_folders_back(
        &self,
        now: &mut State,
        before: &State,
        after: &State,
    ) -> Result<(), BackendError> {
        let (old, new) = (&before.catalog.folders, &after.catalog.folders);
        let mut ids: Vec<FolderId> = old.keys().chain(new.keys()).copied().collect();
        ids.sort_unstable();
        ids.dedup();
        // What is in another folder has a higher id, because it was made later.
        for id in ids.iter().rev().filter(|id| !old.contains_key(id)) {
            self.apply_to_folders(now, &Edit::DeleteFolder(*id), *id)?;
        }
        let catalog = Arc::make_mut(&mut now.catalog);
        for id in ids {
            match (old.get(&id), new.get(&id)) {
                (Some(old), None) => {
                    catalog.put_folder(model::Folder { children: Vec::new(), ..old.clone() });
                }
                (Some(old), Some(new)) if old.title != new.title => {
                    catalog.rename_folder(id, &old.title);
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn apply(&self, state: &mut State, edit: &Edit) -> Result<Option<TaskId>, BackendError> {
        let catalog = &*Arc::clone(&state.catalog);
        if self.fault != Fault::AcceptsEverything {
            replay::check(edit)?;
        }
        let at =
            Timestamp::constant(1_900_000_000 + i64::try_from(state.generation).unwrap_or(0), 0);
        state.next_id += 1;
        let fresh = state.next_id;
        let rank = match edit {
            Edit::MoveNextTo { task, anchor, side } => {
                let anchor = &state.items.get(anchor).ok_or(BackendError::NotFound)?.task.rank;
                let others = state.items.values().filter(|i| i.task.id != *task);
                let others = others.map(|i| i.task.rank.as_str());
                Some(replay::rank_next_to(anchor, *side, others))
            }
            Edit::CreateTask(new) => {
                let ranks = || state.items.values().map(|i| i.task.rank.as_str());
                let place = new.place.filter(|_| self.fault != Fault::IgnoresThePlace);
                let anchor = place.and_then(|(id, side)| Some((state.items.get(&id)?, side)));
                Some(match anchor {
                    Some((item, side)) => replay::rank_next_to(&item.task.rank, side, ranks()),
                    None => replay::rank_between(None, ranks().max()),
                })
            }
            _ => None,
        };
        let cx = replay::Context { catalog, at, rank: rank.as_deref() };
        match edit {
            Edit::CreateFolder(_)
            | Edit::RenameFolder(..)
            | Edit::DeleteFolder(_)
            | Edit::RestoreFolder(_) => {
                self.apply_to_folders(state, edit, FolderId(fresh))?;
            }
            Edit::CreateTask(new) => {
                let parent = new.parent.and_then(|id| state.items.get(&id)).map(|i| &i.task);
                let task = replay::create(TaskId(fresh), new, parent, &cx);
                let description = new.description.clone();
                state.items.insert(TaskId(fresh), Item::new(task, description));
                return Ok(Some(TaskId(fresh)));
            }
            Edit::AddLink { predecessor, successor, kind, .. } => {
                let get = |id| state.items.get(id).ok_or(BackendError::NotFound);
                let (from, to) = (get(predecessor)?, get(successor)?);
                replay::check_link(&state.links, &from.task, &to.task, *kind)?;
                replay::apply_to_links(&mut state.links, edit, LinkId(fresh));
            }
            Edit::ChangeLink { .. } | Edit::RemoveLink(_) => {
                replay::apply_to_links(&mut state.links, edit, LinkId(fresh));
            }
            Edit::ChangeComment { comment, markup } => {
                for found in state.items.values_mut().flat_map(|i| &mut i.comments) {
                    if found.id == *comment {
                        found.markup.clone_from(markup);
                        found.edited = true;
                    }
                }
            }
            Edit::DeleteComment(comment) => {
                for item in state.items.values_mut() {
                    item.comments.retain(|c| c.id != *comment);
                }
            }
            _ => {
                let id = edit.task().ok_or(BackendError::NotFound)?;
                let item = state.items.get_mut(&id).ok_or(BackendError::NotFound)?;
                match replay::apply(&mut item.task, edit, &cx) {
                    Effect::Deleted => item.deleted = true,
                    Effect::Restored => item.deleted = false,
                    Effect::Changed | Effect::Unchanged => {}
                }
                match edit {
                    Edit::SetDescription(_, text) => item.description.clone_from(text),
                    Edit::AddComment { markup, reply_to, .. } => item.comments.push(Comment {
                        id: CommentId(fresh),
                        author: catalog.me,
                        created: at,
                        edited: false,
                        markup: markup.clone(),
                        reply_to: *reply_to,
                        sync: SyncState::Pending,
                    }),
                    Edit::AddAttachment { path, .. } => {
                        item.files.push((AttachmentId(fresh), path.clone()));
                    }
                    _ => {}
                }
            }
        }
        Ok(None)
    }
}

fn attachment(id: AttachmentId, path: &Path) -> Attachment {
    Attachment {
        id,
        name: path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
        content_type: None,
        size: None,
        author: None,
        created: Timestamp::UNIX_EPOCH,
        version: 1,
        sync: SyncState::Pending,
    }
}

/// `now`, with everything that went from `after` to `before` in a batch put back.
fn put_back<T: PartialEq + Clone>(now: &mut T, before: &T, after: &T) {
    if before != after {
        now.clone_from(before);
    }
}

mod correct {
    model::conformance_tests!(|| super::backend(super::Fault::None));
    model::conformance_file_tests!(|| super::backend(super::Fault::None));
    model::conformance_snapshot_tests!(|| super::backend(super::Fault::None));
}

/// The suite is only worth something if it fails for a backend that breaks a promise.
#[test]
fn every_fault_is_noticed() {
    use model::conformance as suite;
    type Check = fn(Arc<dyn Backend>);
    let caught: [(Fault, Check); 26] = [
        (Fault::KeepsPartOfARefusedBatch, suite::a_batch_is_accepted_as_a_whole_or_not_at_all),
        (Fault::AcceptsEverything, suite::senseless_edits_are_refused),
        (Fault::SaysNothing, suite::changes_are_announced_to_every_subscriber),
        (Fault::TellsOnlyOneSubscriber, suite::changes_are_announced_to_every_subscriber),
        (Fault::ForgetsAbsentTasks, suite::patches_lead_to_the_same_set_as_reading_everything),
        (Fault::ForgetsSubtasks, suite::created_tasks_are_in_their_views),
        (Fault::UndoesEverythingSince, suite::undo_keeps_later_edits),
        (Fault::UndoesOneEditOnly, suite::undo_reverts_a_whole_batch),
        (Fault::ReversesComments, suite::comments_are_in_the_detail),
        (Fault::IgnoresTheLimit, suite::titles_are_searchable),
        (Fault::IgnoresThePlace, suite::a_new_task_goes_where_it_was_typed),
        (Fault::KeepsCompletedWork, suite::my_work_holds_active_tasks_of_the_user),
        (Fault::CountsEveryPlace, suite::folders_count_their_open_tasks),
        (Fault::KeepsOneFileOfEachName, suite::kept_files_can_be_attached),
        (Fault::TrustsFileNames, suite::kept_files_have_safe_names),
        (Fault::TellsWhatTheUserDid, suite::what_the_user_does_is_no_news),
        (Fault::LosesFullFolders, suite::folders_with_something_in_them_stay),
        (Fault::LosesFullFolders, suite::undoing_a_new_folder_needs_it_to_be_empty),
        (Fault::HidesNewsOfFolders, suite::folder_edits_show_in_the_catalog_at_once),
        (Fault::NamesNoFolders, suite::new_folders_can_be_used_at_once),
        (Fault::StoresStandIns, suite::a_batch_can_use_the_folders_it_makes),
        (Fault::AcceptsEverything, suite::senseless_folder_edits_are_refused),
        (Fault::ShowsNowInsteadOfThen, suite::a_snapshot_stays_as_it_was),
        (Fault::WritesIntoThePast, suite::a_snapshot_accepts_no_edit),
        (Fault::EmptiesTheBin, suite::what_is_deleted_is_still_in_the_snapshot),
        (Fault::ForgetsTheUsersSnapshots, suite::snapshots_of_the_user_stay_and_others_give_way),
    ];
    std::thread::scope(|scope| {
        let runs = caught.map(|(fault, check)| (fault, scope.spawn(move || check(backend(fault)))));
        for (fault, run) in runs {
            assert!(run.join().is_err(), "{fault:?} was not noticed");
        }
    });
}
