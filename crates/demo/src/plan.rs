//! Tasks, links and folders, and the single changes that can be made to them.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use jiff::Timestamp;
use model::{
    Attachment, AttachmentId, BackendError, Catalog, Comment, CommentId, ContactId, Edit, FieldId,
    Folder, FolderCounts, FolderId, InBin, Link, LinkId, NewFolder, NewTask, Scope, Side,
    StatusGroup, SyncState, Task, TaskId,
};

use model::replay::{self, Context, Effect, Inverse};

use crate::dataset::Record;

/// One consistent set of tasks, links and folders. The world keeps two: what Wrike has, and what
/// the user sees.
#[derive(Clone, Debug, Default)]
pub(crate) struct Plan {
    pub(crate) catalog: Arc<Catalog>,
    /// Folders in the recycle bin, as they were.
    pub(crate) bin: BTreeMap<FolderId, Folder>,
    pub(crate) records: BTreeMap<TaskId, Record>,
    pub(crate) links: BTreeMap<LinkId, Link>,
}

/// A change with every open question answered: ids are assigned and positions are known. It can
/// therefore be applied again and again with the same result.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Op {
    /// Changes one existing task without needing anything else.
    Task(Edit),
    /// Puts something back where it was.
    Insert {
        task: TaskId,
        member: Member,
        at: usize,
    },
    Rank {
        task: TaskId,
        rank: String,
    },
    Create(Box<Record>),
    PutLink(Link),
    DropLink(LinkId),
    PutComment {
        task: TaskId,
        comment: Comment,
    },
    DropComment {
        task: TaskId,
        comment: CommentId,
    },
    PutAttachment {
        task: TaskId,
        attachment: Attachment,
    },
    DropAttachment {
        task: TaskId,
        attachment: AttachmentId,
    },
    /// Creates a folder or brings it back.
    PutFolder(Box<Folder>),
    RenameFolder(FolderId, String),
    DropFolder(FolderId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Member {
    Assignee(ContactId),
    Folder(FolderId),
    Parent(TaskId),
}

/// A value two people can set differently at the same time. Lists merge, so they have no slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Slot {
    Title(TaskId),
    Status(TaskId),
    Importance(TaskId),
    Schedule(TaskId),
    Field(TaskId, FieldId),
    Description(TaskId),
    Link(LinkId),
    Comment(CommentId),
    FolderTitle(FolderId),
}

impl Op {
    pub(crate) fn slot(&self) -> Option<Slot> {
        match self {
            Self::Task(edit) => match edit {
                Edit::SetTitle(task, _) => Some(Slot::Title(*task)),
                Edit::SetStatus(task, _) => Some(Slot::Status(*task)),
                Edit::SetImportance(task, _) => Some(Slot::Importance(*task)),
                Edit::SetSchedule(task, _) => Some(Slot::Schedule(*task)),
                Edit::SetField(task, field, _) => Some(Slot::Field(*task, *field)),
                Edit::SetDescription(task, _) => Some(Slot::Description(*task)),
                _ => None,
            },
            Self::PutLink(link) => Some(Slot::Link(link.id)),
            Self::PutComment { comment, .. } => Some(Slot::Comment(comment.id)),
            Self::RenameFolder(folder, _) => Some(Slot::FolderTitle(*folder)),
            _ => None,
        }
    }

    /// The folder that is itself changed.
    pub(crate) fn folder(&self) -> Option<FolderId> {
        match self {
            Self::PutFolder(folder) => Some(folder.id),
            Self::RenameFolder(folder, _) | Self::DropFolder(folder) => Some(*folder),
            _ => None,
        }
    }

    /// The folders that have to be there first. One of several is enough.
    pub(crate) fn needed_folders(&self) -> Vec<FolderId> {
        match self {
            Self::Task(Edit::AddFolder(_, folder))
            | Self::Insert { member: Member::Folder(folder), .. }
            | Self::RenameFolder(folder, _)
            | Self::DropFolder(folder) => vec![*folder],
            Self::Create(record) => record.task.folders.clone(),
            Self::PutFolder(folder) => folder.parents.clone(),
            _ => Vec::new(),
        }
    }

    /// The task that this puts into a folder.
    pub(crate) fn moves_in(&self) -> Option<TaskId> {
        match self {
            Self::Task(Edit::AddFolder(task, _))
            | Self::Insert { task, member: Member::Folder(_), .. } => Some(*task),
            _ => None,
        }
    }

    /// The task that this takes out of a folder.
    pub(crate) fn moves_out(&self) -> Option<TaskId> {
        if let Self::Task(Edit::RemoveFolder(task, _)) = self { Some(*task) } else { None }
    }

    /// The tasks that have to be there first.
    pub(crate) fn needed_tasks(&self) -> Vec<TaskId> {
        match self {
            Self::Task(Edit::AddParent(task, parent))
            | Self::Insert { task, member: Member::Parent(parent), .. } => vec![*task, *parent],
            Self::Create(record) => record.task.parents.clone(),
            Self::PutLink(link) => vec![link.predecessor, link.successor],
            _ => self.task().into_iter().collect(),
        }
    }

    /// The task whose record changes. Links and folders belong to no record.
    pub(crate) fn task(&self) -> Option<TaskId> {
        match self {
            Self::Task(edit) => edit.task(),
            Self::Create(record) => Some(record.task.id),
            Self::Insert { task, .. }
            | Self::Rank { task, .. }
            | Self::PutComment { task, .. }
            | Self::DropComment { task, .. }
            | Self::PutAttachment { task, .. }
            | Self::DropAttachment { task, .. } => Some(*task),
            Self::PutLink(_)
            | Self::DropLink(_)
            | Self::PutFolder(_)
            | Self::RenameFolder(..)
            | Self::DropFolder(_) => None,
        }
    }

    /// True for text or files that exist nowhere else until they are sent, and for the folders
    /// they may be in.
    pub(crate) fn adds_content(&self) -> bool {
        matches!(
            self,
            Self::Create(_)
                | Self::PutComment { .. }
                | Self::PutAttachment { .. }
                | Self::PutFolder(_)
        )
    }

    /// The closest public description. `original` is the edit this operation came from or undoes.
    pub(crate) fn as_edit(&self, original: &Edit) -> Edit {
        match self {
            Self::Task(edit) => edit.clone(),
            Self::Insert { task, member, .. } => match *member {
                Member::Assignee(who) => Edit::AddAssignee(*task, who),
                Member::Folder(folder) => Edit::AddFolder(*task, folder),
                Member::Parent(parent) => Edit::AddParent(*task, parent),
            },
            Self::Create(record) => Edit::CreateTask(NewTask {
                title: record.task.title.clone(),
                folder: record.task.folders.first().copied(),
                parent: record.task.parents.first().copied(),
                status: Some(record.task.status),
                schedule: record.task.schedule,
                assignees: record.task.assignees.clone(),
                importance: record.task.importance,
                description: record.description.clone(),
                place: None,
            }),
            Self::DropLink(link) => Edit::RemoveLink(*link),
            Self::PutLink(link) if matches!(original, Edit::ChangeLink { .. }) => {
                Edit::ChangeLink { link: link.id, kind: link.kind, lag: link.lag }
            }
            Self::PutLink(link) => Edit::AddLink {
                predecessor: link.predecessor,
                successor: link.successor,
                kind: link.kind,
                lag: link.lag,
            },
            Self::DropComment { comment, .. } => Edit::DeleteComment(*comment),
            Self::PutComment { comment, .. } if matches!(original, Edit::ChangeComment { .. }) => {
                Edit::ChangeComment { comment: comment.id, markup: comment.markup.clone() }
            }
            Self::PutComment { task, comment } => Edit::AddComment {
                task: *task,
                markup: comment.markup.clone(),
                reply_to: comment.reply_to,
            },
            Self::PutFolder(folder) => match folder.parents.first() {
                Some(parent) if matches!(original, Edit::CreateFolder(_)) => {
                    Edit::CreateFolder(NewFolder { title: folder.title.clone(), parent: *parent })
                }
                _ => Edit::RestoreFolder(folder.id),
            },
            Self::RenameFolder(folder, title) => Edit::RenameFolder(*folder, title.clone()),
            Self::DropFolder(folder) => Edit::DeleteFolder(*folder),
            Self::Rank { .. } | Self::PutAttachment { .. } | Self::DropAttachment { .. } => {
                original.clone()
            }
        }
    }
}

impl Plan {
    pub(crate) fn task(&self, id: TaskId) -> Option<&Task> {
        self.records.get(&id).map(|record| &record.task)
    }

    /// Tasks by parent. Built when needed: a few thousand tasks take well under a millisecond.
    pub(crate) fn children(&self) -> HashMap<TaskId, Vec<TaskId>> {
        let mut children: HashMap<TaskId, Vec<TaskId>> = HashMap::new();
        for record in self.records.values().filter(|record| !record.deleted) {
            for parent in &record.task.parents {
                children.entry(*parent).or_default().push(record.task.id);
            }
        }
        children
    }

    /// `from` and everything below it, leaving out deleted tasks. Safe with cycles.
    pub(crate) fn below(&self, from: impl IntoIterator<Item = TaskId>) -> BTreeSet<TaskId> {
        let children = self.children();
        let mut found = BTreeSet::new();
        let mut open: Vec<TaskId> = from.into_iter().collect();
        while let Some(id) = open.pop() {
            let there = self.records.get(&id).is_some_and(|record| !record.deleted);
            if there && found.insert(id) {
                open.extend(children.get(&id).into_iter().flatten());
            }
        }
        found
    }

    /// Tasks that can be reached from some folder. A subtask disappears with its last parent.
    pub(crate) fn reachable(&self) -> BTreeSet<TaskId> {
        let roots = self.records.values().filter(|record| !record.task.folders.is_empty());
        self.below(roots.map(|record| record.task.id))
    }

    /// See [`model::Backend::unread`]. Here, these are the empty ones that nobody has opened.
    pub(crate) fn unread(&self, mut tasks: Vec<TaskId>) -> Vec<TaskId> {
        tasks.retain(|id| {
            self.records.get(id).is_some_and(|one| !one.loaded && one.description.is_empty())
        });
        tasks
    }

    /// See [`model::Backend::in_bin`].
    pub(crate) fn in_bin(&self, mut tasks: Vec<TaskId>, folders: Vec<FolderId>) -> InBin {
        // Subtasks go with the last task above them.
        let reachable = self.reachable();
        tasks.retain(|id| self.records.contains_key(id) && !reachable.contains(id));
        let missing = |id: FolderId| {
            let folder = self.bin.get(&id)?;
            let can_come_back = self.check_place(folder).is_ok();
            Some((id, if can_come_back { Vec::new() } else { folder.parents.clone() }))
        };
        InBin { tasks, folders: folders.into_iter().filter_map(missing).collect() }
    }

    pub(crate) fn has_folder(&self, folder: FolderId) -> bool {
        self.catalog.folders.contains_key(&folder)
    }

    /// Refuses to delete a folder in which something is. New tasks count before they are sent.
    pub(crate) fn check_empty(&self, folder: FolderId) -> Result<(), BackendError> {
        let inside = |record: &&Record| !record.deleted && record.task.folders.contains(&folder);
        let tasks = self.records.values().filter(inside).count();
        replay::check_folder(&self.catalog, &Edit::DeleteFolder(folder), tasks)
    }

    /// Refuses to bring back a folder that would be nowhere.
    pub(crate) fn check_place(&self, folder: &Folder) -> Result<(), BackendError> {
        let is_somewhere = folder.parents.iter().any(|parent| self.has_folder(*parent));
        if is_somewhere || folder.parents.is_empty() {
            return Ok(());
        }
        let title = &folder.title;
        Err(BackendError::Invalid(format!("The folder that “{title}” was in was deleted.")))
    }

    pub(crate) fn scope(&self, scope: Scope) -> BTreeSet<TaskId> {
        let catalog = &self.catalog;
        match scope {
            Scope::Folder(folder) => {
                let folders: BTreeSet<FolderId> =
                    catalog.folders_under(folder).into_iter().collect();
                let direct = self.records.values().filter(|record| {
                    record.task.folders.iter().any(|folder| folders.contains(folder))
                });
                self.below(direct.map(|record| record.task.id))
            }
            Scope::MyWork => {
                let mut tasks = self.reachable();
                tasks.retain(|id| self.task(*id).is_some_and(|task| is_my_work(catalog, task)));
                tasks
            }
        }
    }

    /// Every folder is walked on its own. The invented accounts are small enough for that.
    pub(crate) fn folder_counts(&self) -> FolderCounts {
        let catalog = &self.catalog;
        let open = |id: &TaskId| {
            self.task(*id).is_some_and(|task| catalog.status_group(task.status).is_open())
        };
        let count = |folder: &FolderId| {
            let ids = self.scope(Scope::Folder(*folder));
            let count = u32::try_from(ids.iter().filter(|id| open(id)).count()).ok()?;
            (count > 0).then_some((*folder, count))
        };
        catalog.folders.keys().filter_map(count).collect()
    }

    /// The operation that takes back `op`, or `None` if `op` would change nothing.
    pub(crate) fn inverse(&self, op: &Op) -> Option<Op> {
        match op {
            Op::Task(edit) => {
                let record = self.records.get(&edit.task()?)?;
                inverse_edit(record, edit)
            }
            Op::Insert { task, member, .. } => Some(Op::Task(match *member {
                Member::Assignee(who) => Edit::RemoveAssignee(*task, who),
                Member::Folder(folder) => Edit::RemoveFolder(*task, folder),
                Member::Parent(parent) => Edit::RemoveParent(*task, parent),
            })),
            Op::Rank { task, rank } => {
                let old = &self.task(*task)?.rank;
                (old != rank).then(|| Op::Rank { task: *task, rank: old.clone() })
            }
            Op::Create(record) => Some(Op::Task(Edit::DeleteTask(record.task.id))),
            Op::PutLink(link) => match self.links.get(&link.id) {
                Some(old) => (old != link).then_some(Op::PutLink(*old)),
                None => Some(Op::DropLink(link.id)),
            },
            Op::DropLink(link) => self.links.get(link).copied().map(Op::PutLink),
            Op::PutComment { task, comment } => match self.comment(*task, comment.id) {
                Some(old) => (old.markup != comment.markup)
                    .then(|| Op::PutComment { task: *task, comment: old.clone() }),
                None => Some(Op::DropComment { task: *task, comment: comment.id }),
            },
            Op::DropComment { task, comment } => {
                let comment = self.comment(*task, *comment)?.clone();
                Some(Op::PutComment { task: *task, comment })
            }
            Op::PutAttachment { task, attachment } => {
                Some(Op::DropAttachment { task: *task, attachment: attachment.id })
            }
            Op::DropAttachment { task, attachment } => {
                let mut all = self.records.get(task)?.attachments.iter();
                let attachment = all.find(|other| other.id == *attachment)?.clone();
                Some(Op::PutAttachment { task: *task, attachment })
            }
            Op::PutFolder(folder) => {
                (!self.has_folder(folder.id)).then_some(Op::DropFolder(folder.id))
            }
            Op::RenameFolder(folder, title) => {
                let old = &self.catalog.folders.get(folder)?.title;
                (old != title).then(|| Op::RenameFolder(*folder, old.clone()))
            }
            Op::DropFolder(folder) => {
                self.catalog.folders.get(folder).cloned().map(|old| Op::PutFolder(Box::new(old)))
            }
        }
    }

    pub(crate) fn comment(&self, task: TaskId, id: CommentId) -> Option<&Comment> {
        self.records.get(&task)?.comments.iter().find(|comment| comment.id == id)
    }

    /// Makes the change. `mark` is what new comments and files say about being sent. Changes to
    /// a missing task are skipped, because it may be created only by an edit that was dropped.
    pub(crate) fn apply(&mut self, op: &Op, at: Timestamp, mark: SyncState) {
        match op {
            Op::Create(record) => {
                self.records.insert(record.task.id, (**record).clone());
                return;
            }
            Op::PutLink(link) => {
                self.links.insert(link.id, *link);
                return;
            }
            Op::DropLink(link) => {
                self.links.remove(link);
                return;
            }
            Op::PutFolder(folder) => {
                self.bin.remove(&folder.id);
                return Arc::make_mut(&mut self.catalog).put_folder((**folder).clone());
            }
            Op::RenameFolder(folder, title) => {
                Arc::make_mut(&mut self.catalog).rename_folder(*folder, title);
                return;
            }
            Op::DropFolder(folder) => {
                // What came into it meanwhile must stay in sight.
                if self.check_empty(*folder).is_ok() {
                    let old = Arc::make_mut(&mut self.catalog).remove_folder(*folder);
                    self.bin.extend(old.map(|old| (old.id, old)));
                }
                return;
            }
            _ => {}
        }
        let Some(record) = op.task().and_then(|task| self.records.get_mut(&task)) else { return };
        match op {
            Op::Task(edit) => change_record(&self.catalog, record, edit, at),
            Op::Insert { member, at, .. } => match *member {
                Member::Assignee(who) => insert(&mut record.task.assignees, who, *at),
                Member::Folder(folder) => insert(&mut record.task.folders, folder, *at),
                Member::Parent(parent) => insert(&mut record.task.parents, parent, *at),
            },
            Op::Rank { rank, .. } => record.task.rank.clone_from(rank),
            Op::PutComment { comment, .. } => {
                record.comments.retain(|other| other.id != comment.id);
                record.comments.push(Comment { sync: mark, ..comment.clone() });
                record.comments.sort_by_key(|comment| (comment.created, comment.id));
                record.count_comments();
            }
            Op::DropComment { comment, .. } => {
                record.comments.retain(|other| other.id != *comment);
                record.count_comments();
            }
            Op::PutAttachment { attachment, .. } => {
                record.attachments.push(Attachment { sync: mark, ..attachment.clone() });
                record.task.attachment_count += 1;
            }
            Op::DropAttachment { attachment, .. } => {
                let before = record.attachments.len();
                record.attachments.retain(|other| other.id != *attachment);
                if record.attachments.len() < before {
                    record.task.attachment_count = record.task.attachment_count.saturating_sub(1);
                }
            }
            Op::Create(_)
            | Op::PutLink(_)
            | Op::DropLink(_)
            | Op::PutFolder(_)
            | Op::RenameFolder(..)
            | Op::DropFolder(_) => {}
        }
        // As everywhere else, comments do not count as a change of the task's row.
        if !matches!(op, Op::Task(_) | Op::PutComment { .. } | Op::DropComment { .. }) {
            record.task.updated = record.task.updated.max(at);
        }
    }

    /// A rank directly above or below `anchor` in the order everybody shares.
    pub(crate) fn rank_next_to(&self, task: TaskId, anchor: TaskId, side: Side) -> Option<String> {
        let others = self.records.values().map(|record| &record.task).filter(|o| o.id != task);
        let ranks = others.map(|other| other.rank.as_str());
        Some(replay::rank_next_to(&self.task(anchor)?.rank, side, ranks))
    }

    /// Where a new task goes: next to the task it was put beside, or above every other one.
    pub(crate) fn rank_for_new(&self, task: TaskId, place: Option<(TaskId, Side)>) -> String {
        let beside = place.and_then(|(anchor, side)| self.rank_next_to(task, anchor, side));
        beside.unwrap_or_else(|| self.first_rank())
    }

    fn first_rank(&self) -> String {
        let highest = self.records.values().map(|record| record.task.rank.as_str()).max();
        replay::rank_between(None, highest)
    }
}

fn inverse_edit(record: &Record, edit: &Edit) -> Option<Op> {
    let task = &record.task;
    let back = |at: Option<usize>, member| at.map(|at| Op::Insert { task: task.id, member, at });
    match edit {
        Edit::DeleteTask(_) if record.deleted => None,
        Edit::RestoreTask(_) if !record.deleted => None,
        Edit::SetDescription(_, new) => (*new != record.description)
            .then(|| Op::Task(Edit::SetDescription(task.id, record.description.clone()))),
        // Adding again would put them last, which is not where they were.
        Edit::RemoveAssignee(_, who) => {
            back(position(&task.assignees, who), Member::Assignee(*who))
        }
        Edit::RemoveFolder(_, folder) => {
            back(position(&task.folders, folder), Member::Folder(*folder))
        }
        Edit::RemoveParent(_, parent) => {
            back(position(&task.parents, parent), Member::Parent(*parent))
        }
        _ => match replay::inverse(task, edit) {
            Inverse::Edit(edit) => Some(Op::Task(edit)),
            Inverse::Nothing | Inverse::Unknown => None,
        },
    }
}

/// The row is changed by the function every backend shares; the rest of the record is ours.
fn change_record(catalog: &Catalog, record: &mut Record, edit: &Edit, at: Timestamp) {
    if let Edit::SetDescription(_, text) = edit {
        record.description.clone_from(text);
    }
    match replay::apply(&mut record.task, edit, &Context { catalog, at, rank: None }) {
        Effect::Deleted => record.deleted = true,
        Effect::Restored => record.deleted = false,
        Effect::Changed | Effect::Unchanged => {}
    }
}

fn position<T: PartialEq>(items: &[T], item: &T) -> Option<usize> {
    items.iter().position(|other| other == item)
}

fn insert<T: PartialEq>(items: &mut Vec<T>, item: T, at: usize) {
    if !items.contains(&item) {
        items.insert(at.min(items.len()), item);
    }
}

fn is_my_work(catalog: &Catalog, task: &Task) -> bool {
    catalog.status_group(task.status) == StatusGroup::Active
        && catalog.me.is_some_and(|me| task.assignees.contains(&me))
}
