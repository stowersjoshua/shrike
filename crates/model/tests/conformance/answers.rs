//! What the small backend answers.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use model::query::Context;
use model::{
    AttachmentId, AttentionItem, Backend, BackendError, Catalog, Edit, EditBatch, EditId, Event,
    FolderCounts, FolderId, InBin, Look, News, NewsKind, Past, Receipt, Reply, Resolution, Scope,
    SearchHit, SearchQuery, SearchTarget, Snapshot, SnapshotId, SyncPhase, SyncStatus, TakenBy,
    Task, TaskDetail, TaskId, TaskPatch, TaskSet, UndoToken,
};

use super::{
    Fault, Folder, Inner, Item, MemoryBackend, State, attachment, common, put_back, reply,
};

impl Backend for MemoryBackend {
    fn catalog(&self) -> Arc<Catalog> {
        self.lock().state.catalog.clone()
    }

    fn tasks(&self, scope: Scope) -> Reply<TaskSet> {
        let inner = self.lock();
        if let Scope::Folder(id) = scope
            && !inner.state.catalog.folders.contains_key(&id)
        {
            return reply(Err(BackendError::NotFound));
        }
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
        for id in inner.state.catalog.folders.keys() {
            let open = inner.state.items.values().filter(|item| {
                inner.state.catalog.status_group(item.task.status).is_open()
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
        let Some(item) = inner.state.items.get(&id).filter(|item| !item.deleted).cloned() else {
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
        let cx = Context { catalog: &inner.state.catalog, ..common::context(&inner.state.catalog) };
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
        let (mut created, mut folders) = (Vec::new(), Vec::new());
        for edit in &batch.edits {
            let mut edit = edit.clone();
            let filled = match self.fault {
                Fault::StoresStandIns => Ok(()),
                _ => edit.fill_in_folder(&folders),
            };
            match filled.and_then(|()| self.apply(&mut inner.state, &edit)) {
                Ok(id) => {
                    created.extend(id);
                    if matches!(edit, Edit::CreateFolder(_)) {
                        folders.push(FolderId(inner.state.next_id));
                    }
                }
                Err(error) => {
                    if self.fault != Fault::KeepsPartOfARefusedBatch {
                        inner.state = old;
                    }
                    return reply(Err(error));
                }
            }
        }
        let undo = self.publish(inner, old);
        if self.fault == Fault::NamesNoFolders {
            folders.clear();
        }
        reply(Ok(Receipt { undo, created, folders }))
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
            return reply(Ok(Receipt { undo, created: Vec::new(), folders: Vec::new() }));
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
        if let Err(error) = self.put_folders_back(&mut inner.state, &before, &after) {
            inner.state = old;
            return reply(Err(error));
        }
        let undo = self.publish(inner, old);
        reply(Ok(Receipt { undo, created: Vec::new(), folders: Vec::new() }))
    }

    fn attention(&self) -> Reply<Vec<AttentionItem>> {
        reply(Ok(Vec::new()))
    }

    fn resolve(&self, _: EditId, _: Resolution) -> Reply<()> {
        reply(Err(BackendError::NotFound))
    }

    fn take_news(&self) -> Reply<Vec<News>> {
        let inner = self.lock();
        let mine = |item: &&Item| {
            inner.state.catalog.me.is_some_and(|me| item.task.assignees.contains(&me))
        };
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
        let catalog = Catalog { synced: spaces, ..(*inner.state.catalog).clone() };
        inner.state.catalog = Arc::new(catalog);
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

    fn snapshots(&self) -> Reply<Vec<Snapshot>> {
        reply(Ok(self.lock().snapshots.iter().rev().map(|(about, _)| about.clone()).collect()))
    }

    fn take_snapshot(&self, label: String, by: TakenBy) -> Reply<Snapshot> {
        let mut inner = self.lock();
        inner.kept += 1;
        let id = SnapshotId(i64::try_from(inner.kept).unwrap_or_default());
        let about = Snapshot { id, taken: jiff::Timestamp::UNIX_EPOCH, by, label, bytes: 0 };
        let state = inner.state.clone();
        inner.snapshots.push((about.clone(), state));
        let mut all: Vec<Snapshot> =
            inner.snapshots.iter().map(|(about, _)| about.clone()).collect();
        if self.fault == Fault::ForgetsTheUsersSnapshots {
            all.iter_mut().for_each(|one| one.by = TakenBy::Itself);
        }
        let gone = model::superfluous_snapshots(&all, &inner.opened);
        inner.snapshots.retain(|(about, _)| !gone.contains(&about.id));
        reply(Ok(about))
    }

    fn delete_snapshot(&self, id: SnapshotId) -> Reply<()> {
        self.lock().snapshots.retain(|(about, _)| about.id != id);
        reply(Ok(()))
    }

    fn open_snapshot(&self, id: SnapshotId) -> Reply<Arc<dyn Backend>> {
        let mut inner = self.lock();
        model::note_opened(&mut inner.opened, id);
        let Some((about, state)) = inner.snapshots.iter().find(|(about, _)| about.id == id) else {
            return reply(Err(BackendError::NotFound));
        };
        let state = match self.fault {
            Fault::ShowsNowInsteadOfThen => inner.state.clone(),
            _ => state.clone(),
        };
        let inner = Inner { state, ..Inner::default() };
        let past = Self { fault: self.fault, dir: Folder::new(), inner: Mutex::new(inner) };
        if self.fault == Fault::WritesIntoThePast {
            return reply(Ok(Arc::new(past)));
        }
        reply(Ok(Arc::new(Past::new(past, about.taken))))
    }

    fn in_bin(&self, tasks: Vec<TaskId>, folders: Vec<FolderId>) -> Reply<InBin> {
        let State { items, bin, catalog, .. } = &self.lock().state;
        if self.fault == Fault::EmptiesTheBin {
            return reply(Ok(InBin::default()));
        }
        let is_deleted = |id: &TaskId| items.get(id).is_some_and(|item| item.deleted);
        let is_there = |id: &FolderId| catalog.folders.contains_key(id);
        let missing = |id: FolderId| {
            let parents = &bin.get(&id)?.parents;
            Some((id, if parents.iter().any(is_there) { Vec::new() } else { parents.clone() }))
        };
        reply(Ok(InBin {
            tasks: tasks.into_iter().filter(is_deleted).collect(),
            folders: folders.into_iter().filter_map(missing).collect(),
        }))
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

/// The backend itself, with the state of then.
impl Look for MemoryBackend {
    fn catalog(&self) -> Arc<Catalog> {
        Backend::catalog(self)
    }

    fn tasks(&self, scope: Scope) -> Reply<TaskSet> {
        Backend::tasks(self, scope)
    }

    fn patch(&self, scope: Scope, ids: Vec<TaskId>) -> Reply<TaskPatch> {
        Backend::patch(self, scope, ids)
    }

    fn folder_counts(&self) -> Reply<FolderCounts> {
        Backend::folder_counts(self)
    }

    fn detail(&self, id: TaskId) -> Reply<TaskDetail> {
        Backend::detail(self, id)
    }

    fn search(&self, query: SearchQuery) -> Reply<Vec<SearchHit>> {
        Backend::search(self, query)
    }

    fn unread(&self, tasks: Vec<TaskId>) -> Reply<Vec<TaskId>> {
        Backend::unread(self, tasks)
    }
}
