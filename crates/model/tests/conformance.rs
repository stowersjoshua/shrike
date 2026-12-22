//! Runs the conformance suite against a small backend, and against broken versions of it to see
//! that the suite notices.

#[expect(dead_code, reason = "uses only a part of the shared test data")]
mod common;

use std::collections::{BTreeMap, HashMap};
use std::future::ready;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use jiff::Timestamp;
use model::query::Context;
use model::replay::{self, Effect};
use model::{
    Attachment, AttachmentId, AttentionItem, Backend, BackendError, Catalog, Changes, Comment,
    CommentId, Edit, EditBatch, EditId, Event, FolderCounts, FolderId, FolderKind, Link, LinkId,
    News, NewsKind, Receipt, Reply, Resolution, Scope, SearchHit, SearchQuery, SearchTarget,
    StatusGroup, SyncPhase, SyncState, SyncStatus, Task, TaskDetail, TaskId, TaskPatch, TaskSet,
    UndoToken,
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
    items: BTreeMap<TaskId, Item>,
    links: Vec<Link>,
    next_id: i64,
}

#[derive(Debug, Default)]
struct Inner {
    catalog: Arc<Catalog>,
    state: State,
    /// The state before and after each batch.
    batches: Vec<(State, State)>,
    local: HashMap<String, String>,
    subscribers: Vec<async_channel::Sender<Event>>,
    kept: usize,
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
    let state = State { items: items.collect(), next_id: 1_000, ..State::default() };
    let inner = Inner { catalog: Arc::new(catalog), state, ..Inner::default() };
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
        inner.batches.push((old, new));
        let changes = Changes { generation: inner.state.generation, tasks, reset: false };
        let count = match self.fault {
            Fault::SaysNothing => 0,
            Fault::TellsOnlyOneSubscriber => 1,
            _ => usize::MAX,
        };
        inner.subscribers.retain(|s| !s.is_closed());
        for subscriber in inner.subscribers.iter().take(count) {
            let _ = subscriber.try_send(Event::Changed(changes.clone()));
        }
        UndoToken(i64::try_from(inner.batches.len()).unwrap_or(0) - 1)
    }

    fn in_scope(&self, inner: &Inner, scope: Scope, id: TaskId) -> bool {
        let Some(item) = inner.state.items.get(&id).filter(|item| !item.deleted) else {
            return false;
        };
        let catalog = &inner.catalog;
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

    fn apply(
        &self,
        state: &mut State,
        catalog: &Catalog,
        edit: &Edit,
    ) -> Result<Option<TaskId>, BackendError> {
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

impl Backend for MemoryBackend {
    fn catalog(&self) -> Arc<Catalog> {
        self.lock().catalog.clone()
    }

    fn tasks(&self, scope: Scope) -> Reply<TaskSet> {
        let inner = self.lock();
        let ids = inner.state.items.keys().copied();
        let tasks: Vec<Task> = ids
            .filter(|id| self.in_scope(&inner, scope, *id))
            .map(|id| inner.state.items[&id].row())
            .collect();
        let has = |id| tasks.iter().any(|t| t.id == id);
        let live = |id| inner.state.items.get(&id).is_some_and(|i| !i.deleted);
        let links = inner.state.links.iter().copied();
        let links = links
            .filter(|l| live(l.predecessor) && live(l.successor))
            .filter(|l| has(l.predecessor) || has(l.successor))
            .collect();
        reply(Ok(TaskSet { generation: inner.state.generation, tasks, links }))
    }

    fn patch(&self, scope: Scope, ids: Vec<TaskId>) -> Reply<TaskPatch> {
        let inner = self.lock();
        let (present, mut absent): (Vec<TaskId>, Vec<TaskId>) =
            ids.iter().partition(|id| self.in_scope(&inner, scope, **id));
        let present = present.iter().map(|id| inner.state.items[id].row()).collect();
        if self.fault == Fault::ForgetsAbsentTasks {
            absent.clear();
        }
        let live = |id| inner.state.items.get(&id).is_some_and(|i| !i.deleted);
        let links = inner.state.links.iter().copied();
        let links = links
            .filter(|l| live(l.predecessor) && live(l.successor))
            .filter(|l| ids.contains(&l.predecessor) || ids.contains(&l.successor))
            .filter(|l| {
                self.in_scope(&inner, scope, l.predecessor)
                    || self.in_scope(&inner, scope, l.successor)
            })
            .collect();
        reply(Ok(TaskPatch { generation: inner.state.generation, present, absent, links }))
    }

    fn folder_counts(&self) -> Reply<FolderCounts> {
        let inner = self.lock();
        let mut counts = FolderCounts::new();
        for id in inner.catalog.folders.keys() {
            let open = inner.state.items.values().filter(|item| {
                inner.catalog.status_group(item.task.status).is_open()
                    && self.in_scope(&inner, Scope::Folder(*id), item.task.id)
            });
            let count = open.map(|item| match self.fault {
                Fault::CountsEveryPlace => item.task.folders.len() + item.task.parents.len(),
                _ => 1,
            });
            counts.insert(*id, count.sum::<usize>() as u32);
        }
        counts.retain(|_, count| *count > 0);
        reply(Ok(counts))
    }

    fn detail(&self, id: TaskId) -> Reply<TaskDetail> {
        let inner = self.lock();
        let Some(item) = inner.state.items.get(&id).cloned() else {
            return reply(Err(BackendError::NotFound));
        };
        let live = inner.state.items.values().filter(|i| !i.deleted).map(Item::row);
        let find = |id| live.clone().find(|t| t.id == id);
        let links = inner.state.links.iter().filter_map(|l| {
            let other = match id {
                _ if l.predecessor == id => l.successor,
                _ if l.successor == id => l.predecessor,
                _ => return None,
            };
            Some((*l, find(other)?))
        });
        let task = item.row();
        let mut comments = item.comments;
        if self.fault == Fault::ReversesComments {
            comments.reverse();
        }
        reply(Ok(TaskDetail {
            description: item.description,
            subtasks: live.clone().filter(|t| t.parents.contains(&id)).collect(),
            parents: item.task.parents.iter().filter_map(|id| find(*id)).collect(),
            links: links.collect(),
            followers: Vec::new(),
            comments,
            attachments: item.files.iter().map(|(id, path)| attachment(*id, path)).collect(),
            approvals: Vec::new(),
            complete: true,
            task,
        }))
    }

    fn search(&self, query: SearchQuery) -> Reply<Vec<SearchHit>> {
        let inner = self.lock();
        let cx = Context { catalog: &inner.catalog, ..common::context(&inner.catalog) };
        let filter = model::Filter { text: query.text, ..model::Filter::default() };
        let mut matcher = model::query::Matcher::new(&filter, &cx);
        let limit = if self.fault == Fault::IgnoresTheLimit { usize::MAX } else { query.limit };
        let live = inner.state.items.values().filter(|i| !i.deleted).map(|i| &i.task);
        let hits = live.filter(|task| matcher.matches(task)).take(limit).map(|task| SearchHit {
            target: SearchTarget::Task(task.id),
            title: task.title.clone(),
            location: String::new(),
            excerpt: None,
        });
        reply(Ok(hits.collect()))
    }

    fn submit(&self, batch: EditBatch) -> Reply<Receipt> {
        let mut inner = self.lock();
        let inner = &mut *inner;
        let old = inner.state.clone();
        let mut created = Vec::new();
        for edit in &batch.edits {
            match self.apply(&mut inner.state, &inner.catalog, edit) {
                Ok(id) => created.extend(id),
                Err(error) => {
                    if self.fault != Fault::KeepsPartOfARefusedBatch {
                        inner.state = old;
                    }
                    return reply(Err(error));
                }
            }
        }
        let undo = self.publish(inner, old);
        reply(Ok(Receipt { undo, created }))
    }

    fn undo(&self, token: UndoToken) -> Reply<Receipt> {
        let mut inner = self.lock();
        let inner = &mut *inner;
        let batch = usize::try_from(token.0).ok().and_then(|i| inner.batches.get(i)).cloned();
        let Some((before, after)) = batch else {
            return reply(Err(BackendError::NotFound));
        };
        let old = inner.state.clone();
        if self.fault == Fault::UndoesEverythingSince {
            inner.state = State { next_id: old.next_id, ..before };
            let undo = self.publish(inner, old);
            return reply(Ok(Receipt { undo, created: Vec::new() }));
        }
        let mut ids: Vec<TaskId> = after.items.keys().copied().collect();
        ids.extend(before.items.keys());
        if self.fault == Fault::UndoesOneEditOnly {
            ids.retain(|id| before.items.get(id) != after.items.get(id));
            ids.truncate(1);
        }
        for id in ids {
            let items = &mut inner.state.items;
            match (before.items.get(&id), after.items.get(&id)) {
                (None, _) => _ = items.remove(&id),
                (Some(back), None) => _ = items.insert(id, back.clone()),
                (Some(b), Some(a)) => {
                    let Some(now) = items.get_mut(&id) else { continue };
                    put_back(&mut now.deleted, &b.deleted, &a.deleted);
                    put_back(&mut now.description, &b.description, &a.description);
                    put_back(&mut now.comments, &b.comments, &a.comments);
                    let (now, b, a) = (&mut now.task, &b.task, &a.task);
                    put_back(&mut now.title, &b.title, &a.title);
                    put_back(&mut now.status, &b.status, &a.status);
                    put_back(&mut now.completed, &b.completed, &a.completed);
                    put_back(&mut now.schedule, &b.schedule, &a.schedule);
                    put_back(&mut now.importance, &b.importance, &a.importance);
                    put_back(&mut now.rank, &b.rank, &a.rank);
                    put_back(&mut now.fields, &b.fields, &a.fields);
                    put_back(&mut now.assignees, &b.assignees, &a.assignees);
                    put_back(&mut now.folders, &b.folders, &a.folders);
                    put_back(&mut now.parents, &b.parents, &a.parents);
                }
            }
        }
        put_back(&mut inner.state.links, &before.links, &after.links);
        let undo = self.publish(inner, old);
        reply(Ok(Receipt { undo, created: Vec::new() }))
    }

    fn attention(&self) -> Reply<Vec<AttentionItem>> {
        reply(Ok(Vec::new()))
    }

    fn resolve(&self, _: EditId, _: Resolution) -> Reply<()> {
        reply(Err(BackendError::NotFound))
    }

    fn take_news(&self) -> Reply<Vec<News>> {
        let inner = self.lock();
        let mine =
            |item: &&Item| inner.catalog.me.is_some_and(|me| item.task.assignees.contains(&me));
        let told = inner.state.items.values().filter(mine).map(|item| News {
            task: item.task.id,
            task_title: item.task.title.clone(),
            what: NewsKind::Assigned,
        });
        // Nobody else does anything here.
        let is_wrong = self.fault == Fault::TellsWhatTheUserDid;
        reply(Ok(told.filter(|_| is_wrong).collect()))
    }

    fn set_viewing(&self, _: Option<Scope>, _: Option<TaskId>) {}

    fn sync_now(&self) {}

    fn set_synced(&self, spaces: Vec<FolderId>) -> Reply<()> {
        let mut inner = self.lock();
        let catalog = Catalog { synced: spaces, ..(*inner.catalog).clone() };
        inner.catalog = Arc::new(catalog);
        reply(Ok(()))
    }

    fn attachment_file(&self, id: AttachmentId) -> Reply<PathBuf> {
        let inner = self.lock();
        let mut files = inner.state.items.values().flat_map(|item| &item.files);
        let found = files.find(|file| file.0 == id).map(|file| file.1.clone());
        reply(found.ok_or(BackendError::NotFound))
    }

    fn keep_file(&self, name: String, bytes: Vec<u8>) -> Reply<PathBuf> {
        let mut inner = self.lock();
        inner.kept += 1;
        // So deep that a name with `..` still ends up in our own folder.
        let place = self.dir.0.join("a/b/c");
        let path = match self.fault {
            Fault::KeepsOneFileOfEachName => place.join(model::safe_file_name(&name)),
            Fault::TrustsFileNames => place.join(name.trim_start_matches('/')),
            _ => place.join(inner.kept.to_string()).join(model::safe_file_name(&name)),
        };
        let written = std::fs::create_dir_all(path.parent().unwrap_or(&place))
            .and_then(|()| std::fs::write(&path, bytes));
        reply(written.map(|()| path).map_err(|error| BackendError::Storage(error.to_string())))
    }

    fn load_local(&self, key: String) -> Reply<Option<String>> {
        reply(Ok(self.lock().local.get(&key).cloned()))
    }

    fn save_local(&self, key: String, value: String) -> Reply<()> {
        self.lock().local.insert(key, value);
        reply(Ok(()))
    }

    fn sync_status(&self) -> SyncStatus {
        SyncStatus { phase: SyncPhase::Idle, last_success: None, pending: 0 }
    }

    fn subscribe(&self) -> async_channel::Receiver<Event> {
        let (sender, receiver) = async_channel::unbounded();
        self.lock().subscribers.push(sender);
        receiver
    }
}

mod correct {
    model::conformance_tests!(|| super::backend(super::Fault::None));
    model::conformance_file_tests!(|| super::backend(super::Fault::None));
}

/// The suite is only worth something if it fails for a backend that breaks a promise.
#[test]
fn every_fault_is_noticed() {
    use model::conformance as suite;
    type Check = fn(Arc<dyn Backend>);
    let caught: [(Fault, Check); 16] = [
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
    ];
    std::thread::scope(|scope| {
        let runs = caught.map(|(fault, check)| (fault, scope.spawn(move || check(backend(fault)))));
        for (fault, run) in runs {
            assert!(run.join().is_err(), "{fault:?} was not noticed");
        }
    });
}
