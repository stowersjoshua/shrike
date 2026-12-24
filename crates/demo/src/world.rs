//! What Wrike has, what the user did since, and what the user therefore sees.
//!
//! This follows the design of the real store: a base, a journal of edits, and a view that is the
//! base with the unsent edits replayed on top. Conflicts, refusals and undo then behave as they
//! will in the finished application. Nothing here knows about threads, delays or events.

mod news;
mod resolve;
mod send;
mod undo;

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use jiff::Timestamp;
use model::{
    Attachment, AttachmentId, AttentionItem, BackendError, Catalog, CommentId, ContactId, Edit,
    EditBatch, EditId, FolderId, Link, LinkId, Problem, Receipt, Scope, SyncState, Task,
    TaskDetail, TaskId, TaskPatch, TaskSet, UndoToken,
};

use crate::check;
use crate::dataset::DataSet;
use crate::plan::{Op, Plan};
use resolve::resolve;

/// Decides whether the pretended server refuses an edit, and why.
pub(crate) type Rule = Box<dyn Fn(&Edit) -> Option<String> + Send + Sync>;

pub(crate) struct World {
    base: Plan,
    view: Plan,
    journal: BTreeMap<EditId, Entry>,
    history: HashMap<UndoToken, Vec<Step>>,
    /// The number of the last user action.
    batch: u64,
    pub(crate) generation: u64,
    next_id: i64,
    pub(crate) refuse_next: VecDeque<String>,
    pub(crate) rule: Option<Rule>,
    /// What colleagues did that the user was not told yet: the task, and the comment or `None` for
    /// an assignment.
    news: Vec<(TaskId, Option<CommentId>)>,
}

/// One edit in the journal.
#[derive(Clone, Debug)]
struct Entry {
    /// The user action it belongs to.
    batch: u64,
    op: Op,
    /// Takes the edit back. For a value it is also what the user saw when editing: if Wrike has
    /// something else by the time the edit is sent, that is a conflict.
    inverse: Op,
    edit: Edit,
    at: Timestamp,
    state: State,
}

#[derive(Clone, Debug, PartialEq)]
enum State {
    Waiting,
    /// Waiting, and left out of ordinary sending so that scenes always have a pending edit.
    Held,
    Parked(Problem),
    Confirmed,
    Dropped,
}

impl Entry {
    fn live(&self) -> bool {
        matches!(self.state, State::Waiting | State::Held)
    }

    fn parked(&self) -> bool {
        matches!(self.state, State::Parked(_))
    }

    /// Failed changes give way to Wrike's value, but text that exists nowhere else stays visible.
    fn visible(&self) -> bool {
        self.live() || (self.parked() && self.op.adds_content())
    }
}

/// How one edit of a batch can be undone.
#[derive(Clone, Copy, Debug)]
enum Step {
    Entry(EditId),
    /// An undo dropped this edit before it was sent. Undoing that means making it again.
    Redo(EditId),
}

/// Tasks whose view may differ from before.
pub(crate) type Touched = BTreeSet<TaskId>;

impl World {
    pub(crate) fn new(data: DataSet, now: Timestamp) -> Self {
        let mut base = Plan { catalog: Arc::new(data.catalog), ..Plan::default() };
        let mut largest = 1_000_000;
        for record in data.records {
            largest = largest.max(record.task.id.0);
            base.records.insert(record.task.id, record);
        }
        base.links.extend(data.links.into_iter().map(|link| (link.id, link)));
        let mut world = Self {
            view: base.clone(),
            base,
            journal: BTreeMap::new(),
            history: HashMap::new(),
            batch: 0,
            generation: 1,
            // Above every id in the data set, so that new items never collide with old ones.
            next_id: largest + 1,
            refuse_next: VecDeque::new(),
            rule: None,
            news: Vec::new(),
        };
        for seed in data.seeds {
            let me = world.catalog().me;
            let Ok(op) = world.resolve(&seed.edit, me, now) else { continue };
            let Some(inverse) = world.view.inverse(&op) else { continue };
            let state = seed.problem.map_or(State::Held, State::Parked);
            world.batch += 1;
            let batch = world.batch;
            let id = world.add(Entry { batch, op, inverse, edit: seed.edit, at: now, state });
            let touched = world.touched([id]);
            world.replay(&touched);
        }
        world
    }

    /// What the user sees now, for a snapshot. Its own edits are over.
    pub(crate) fn as_seen(&self) -> Self {
        Self {
            base: Plan::default(),
            view: self.view.clone(),
            journal: BTreeMap::new(),
            history: HashMap::new(),
            batch: 0,
            generation: self.generation,
            next_id: self.next_id,
            refuse_next: VecDeque::new(),
            rule: None,
            news: Vec::new(),
        }
    }

    fn id(&mut self) -> i64 {
        self.next_id += 1;
        self.next_id
    }

    fn add(&mut self, entry: Entry) -> EditId {
        let id = EditId(self.id());
        self.journal.insert(id, entry);
        id
    }

    // Reading.

    pub(crate) fn catalog(&self) -> &Arc<Catalog> {
        &self.view.catalog
    }

    /// Changes the choice of spaces, which is nothing that Wrike has to hear about.
    pub(crate) fn set_synced(&mut self, spaces: &[FolderId]) {
        for plan in [&mut self.base, &mut self.view] {
            Arc::make_mut(&mut plan.catalog).synced = spaces.to_vec();
        }
    }

    pub(crate) fn pending(&self) -> usize {
        self.journal.values().filter(|entry| entry.live()).count()
    }

    pub(crate) fn tasks(&self, scope: Scope) -> Result<TaskSet, BackendError> {
        self.check_scope(scope)?;
        let ids = self.view.scope(scope);
        Ok(TaskSet {
            generation: self.generation,
            tasks: ids.iter().filter_map(|id| self.view.task(*id)).cloned().collect(),
            links: self.links_of(|id| ids.contains(&id)),
        })
    }

    pub(crate) fn patch(&self, scope: Scope, ids: &[TaskId]) -> Result<TaskPatch, BackendError> {
        self.check_scope(scope)?;
        let inside = self.view.scope(scope);
        let asked: BTreeSet<TaskId> = ids.iter().copied().collect();
        let (present, absent): (Vec<TaskId>, Vec<TaskId>) =
            asked.iter().partition(|id| inside.contains(id));
        // A set holds links with an end inside, so a patch must not add any others to it.
        let mut links = self.links_of(|id| asked.contains(&id));
        links.retain(|l| inside.contains(&l.predecessor) || inside.contains(&l.successor));
        Ok(TaskPatch {
            generation: self.generation,
            present: present.iter().filter_map(|id| self.view.task(*id)).cloned().collect(),
            absent,
            links,
        })
    }

    fn check_scope(&self, scope: Scope) -> Result<(), BackendError> {
        match scope {
            Scope::Folder(folder) if !self.view.has_folder(folder) => Err(BackendError::NotFound),
            _ => Ok(()),
        }
    }

    /// Links with at least one wanted end. A link to a deleted task is not shown.
    fn links_of(&self, wanted: impl Fn(TaskId) -> bool) -> Vec<Link> {
        let exists = self.view.reachable();
        let ends = |link: &&Link| {
            (wanted(link.predecessor) || wanted(link.successor))
                && exists.contains(&link.predecessor)
                && exists.contains(&link.successor)
        };
        self.view.links.values().filter(ends).copied().collect()
    }

    pub(crate) fn detail(&self, id: TaskId) -> Result<TaskDetail, BackendError> {
        let exists = self.view.reachable();
        let record = self.view.records.get(&id).filter(|_| exists.contains(&id));
        let record = record.ok_or(BackendError::NotFound)?;
        let sorted = |ids: Vec<TaskId>| -> Vec<Task> {
            let living = ids.into_iter().filter(|id| exists.contains(id));
            let mut tasks: Vec<Task> =
                living.filter_map(|id| self.view.task(id)).cloned().collect();
            tasks.sort_by(|a, b| b.rank.cmp(&a.rank));
            tasks
        };
        let links = self.links_of(|task| task == id).into_iter().filter_map(|link| {
            let other = if link.predecessor == id { link.successor } else { link.predecessor };
            Some((link, self.view.task(other)?.clone()))
        });
        Ok(TaskDetail {
            subtasks: sorted(self.view.children().remove(&id).unwrap_or_default()),
            parents: sorted(record.task.parents.clone()),
            links: links.collect(),
            ..record.detail()
        })
    }

    pub(crate) fn view(&self) -> &Plan {
        &self.view
    }

    pub(crate) fn attention(&self) -> Vec<AttentionItem> {
        let item = |(id, entry): (&EditId, &Entry)| {
            let State::Parked(problem) = &entry.state else { return None };
            let task = self.task_of(&entry.op);
            let title = match entry.op.folder() {
                Some(folder) => self.folder_title(folder),
                None => task.and_then(|task| self.view.task(task)).map(|task| task.title.clone()),
            };
            Some(AttentionItem {
                id: *id,
                task,
                task_title: title.unwrap_or_default(),
                edit: entry.edit.clone(),
                problem: problem.clone(),
            })
        };
        self.journal.iter().filter_map(item).collect()
    }

    /// The title of a folder, also of one that was deleted.
    fn folder_title(&self, id: FolderId) -> Option<String> {
        let known = |plan: &Plan| {
            let folder = plan.catalog.folders.get(&id).or_else(|| plan.bin.get(&id));
            folder.map(|folder| folder.title.clone())
        };
        known(&self.view).or_else(|| known(&self.base))
    }

    pub(crate) fn attachment(&self, id: AttachmentId) -> Option<&Attachment> {
        let mut all = self.view.records.values().flat_map(|record| &record.attachments);
        all.find(|attachment| attachment.id == id)
    }

    /// Where the user took the file from, if they added it during this run.
    pub(crate) fn added_file(&self, id: AttachmentId) -> Option<PathBuf> {
        self.journal.values().find_map(|entry| match (&entry.op, &entry.edit) {
            (Op::PutAttachment { attachment, .. }, Edit::AddAttachment { path, .. })
                if attachment.id == id =>
            {
                Some(path.clone())
            }
            _ => None,
        })
    }

    fn task_of(&self, op: &Op) -> Option<TaskId> {
        let link = |id: &LinkId| self.view.links.get(id).or_else(|| self.base.links.get(id));
        match op {
            Op::PutLink(link) => Some(link.successor),
            Op::DropLink(id) => link(id).map(|link| link.successor),
            _ => op.task(),
        }
    }

    // Editing.

    /// Accepts all edits of a batch or none.
    pub(crate) fn submit(
        &mut self,
        batch: &EditBatch,
        now: Timestamp,
    ) -> Result<(Receipt, Touched), BackendError> {
        self.batch += 1;
        let mut ids = Vec::new();
        let (mut created, mut folders) = (Vec::new(), Vec::new());
        let mut touched = Touched::new();
        for edit in &batch.edits {
            let (edit, op) = match self.accept(edit, &folders, now) {
                Ok(accepted) => accepted,
                Err(error) => {
                    for id in &ids {
                        self.journal.remove(id);
                    }
                    self.replay(&touched);
                    return Err(error);
                }
            };
            // An edit that changes nothing is accepted and forgotten.
            let Some(inverse) = self.view.inverse(&op) else { continue };
            match (&op, &edit) {
                (Op::Create(record), _) => created.push(record.task.id),
                (Op::PutFolder(folder), Edit::CreateFolder(_)) => folders.push(folder.id),
                _ => {}
            }
            let (batch, state) = (self.batch, State::Waiting);
            let entry = Entry { batch, op, inverse, edit, at: now, state };
            let id = self.add(entry);
            ids.push(id);
            let more = self.touched([id]);
            // Later edits of the batch build on this one.
            self.replay(&more);
            touched.extend(more);
        }
        let undo = self.remember(ids.into_iter().map(Step::Entry).collect());
        Ok((Receipt { undo, created, folders }, touched))
    }

    /// The edit with real ids, and what happens. `folders` are those that the batch made so far.
    fn accept(
        &mut self,
        edit: &Edit,
        folders: &[FolderId],
        now: Timestamp,
    ) -> Result<(Edit, Op), BackendError> {
        let mut edit = edit.clone();
        edit.fill_in_folder(folders)?;
        let op = self.resolve(&edit, self.catalog().me, now)?;
        check::edit(&self.view, &edit)?;
        Ok((edit, op))
    }

    fn remember(&mut self, steps: Vec<Step>) -> UndoToken {
        let token = UndoToken(self.id());
        self.history.insert(token, steps);
        token
    }

    /// Changes what Wrike has, as if somebody else had done it there.
    pub(crate) fn colleague(
        &mut self,
        who: ContactId,
        edit: &Edit,
        now: Timestamp,
    ) -> Result<(Vec<TaskId>, Touched), BackendError> {
        // Colleagues act on Wrike's state, not on what the user sees before sending.
        let op = resolve(&self.base, &mut self.next_id, edit, Some(who), now)?;
        check::edit(&self.base, edit)?;
        let mut touched = self.touched_by([&op]);
        self.notice(who, &op);
        self.base.apply(&op, now, SyncState::Synced);
        self.give_link(&op);
        let created = match &op {
            Op::Create(record) => vec![record.task.id],
            _ => Vec::new(),
        };
        self.replay(&touched);
        touched.extend(self.touched_by([&op]));
        Ok((created, touched))
    }

    fn resolve(
        &mut self,
        edit: &Edit,
        who: Option<ContactId>,
        now: Timestamp,
    ) -> Result<Op, BackendError> {
        resolve(&self.view, &mut self.next_id, edit, who, now)
    }

    // Replaying.

    fn touched(&self, ids: impl IntoIterator<Item = EditId>) -> Touched {
        let entries = ids.into_iter().filter_map(|id| self.journal.get(&id));
        self.touched_by(entries.flat_map(|entry| [&entry.op, &entry.inverse]))
    }

    /// All tasks that show something else after one of these operations.
    fn touched_by<'a>(&self, ops: impl IntoIterator<Item = &'a Op>) -> Touched {
        let mut touched = Touched::new();
        for op in ops {
            touched.extend(op.task());
            match op {
                Op::PutLink(link) => touched.extend([link.predecessor, link.successor]),
                Op::DropLink(id) => {
                    let link = self.view.links.get(id).or_else(|| self.base.links.get(id));
                    touched.extend(link.into_iter().flat_map(|l| [l.predecessor, l.successor]));
                }
                Op::Create(record) => touched.extend(&record.task.parents),
                Op::Insert { member: crate::plan::Member::Parent(parent), .. }
                | Op::Task(Edit::AddParent(_, parent) | Edit::RemoveParent(_, parent)) => {
                    touched.insert(*parent);
                }
                Op::Task(Edit::DeleteTask(task) | Edit::RestoreTask(task)) => {
                    // Subtasks and linked tasks change with it.
                    for plan in [&self.view, &self.base] {
                        let below = plan.below([*task]);
                        for link in plan.links.values() {
                            if below.contains(&link.predecessor) || below.contains(&link.successor)
                            {
                                touched.extend([link.predecessor, link.successor]);
                            }
                        }
                        touched.extend(below);
                        touched.extend(plan.task(*task).into_iter().flat_map(|t| &t.parents));
                    }
                }
                _ => {}
            }
        }
        touched
    }

    /// Rebuilds the view of some tasks, and all links and folders, from the base and the journal.
    fn replay(&mut self, touched: &Touched) {
        for id in touched {
            match self.base.records.get(id) {
                Some(record) => self.view.records.insert(*id, record.clone()),
                None => self.view.records.remove(id),
            };
        }
        self.view.links.clone_from(&self.base.links);
        let shown = std::mem::replace(&mut self.view.catalog, Arc::clone(&self.base.catalog));
        self.view.bin.clone_from(&self.base.bin);
        // Tasks that could not go to their new folder and therefore stay in the old one.
        let mut stay = BTreeSet::new();
        let mut states: HashMap<TaskId, SyncState> = HashMap::new();
        for entry in self.journal.values() {
            let task = match &entry.op {
                Op::PutLink(link) => Some(link.successor),
                Op::DropLink(id) => self.base.links.get(id).map(|link| link.successor),
                op => op.task(),
            };
            let mark = if entry.parked() { SyncState::NeedsAttention } else { SyncState::Pending };
            if entry.live() || entry.parked() {
                let state = task.map(|task| states.entry(task).or_default());
                if let Some(state) = state.filter(|state| **state != SyncState::NeedsAttention) {
                    *state = mark;
                }
            }
            let wanted = entry.op.task().is_none_or(|task| touched.contains(&task));
            if entry.parked() {
                stay.extend(entry.op.moves_in().map(|task| (entry.batch, task)));
            }
            let stays =
                entry.op.moves_out().is_some_and(|task| stay.contains(&(entry.batch, task)));
            if entry.visible() && wanted && !stays {
                self.view.apply(&entry.op, entry.at, mark);
            }
        }
        // The same content must be the same snapshot, so that only changes are announced.
        if *self.view.catalog == *shown {
            self.view.catalog = shown;
        }
        for id in touched {
            if let Some(record) = self.view.records.get_mut(id) {
                record.task.sync = states.get(id).copied().unwrap_or_default();
            }
        }
    }
}

impl fmt::Debug for World {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("World")
            .field("generation", &self.generation)
            .field("tasks", &self.view.records.len())
            .field("journal", &self.journal.len())
            .finish_non_exhaustive()
    }
}
