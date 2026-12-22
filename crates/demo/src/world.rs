//! What Wrike has, what the user did since, and what the user therefore sees.
//!
//! This follows the design of the real store: a base, a journal of edits, and a view that is the
//! base with the unsent edits replayed on top. Conflicts, refusals and undo then behave as they
//! will in the finished application. Nothing here knows about threads, delays or events.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use jiff::Timestamp;
use model::{
    Attachment, AttachmentId, AttentionItem, BackendError, Catalog, Comment, CommentId, ContactId,
    Edit, EditBatch, EditId, Link, LinkId, NewTask, Problem, Receipt, Resolution, Scope, SyncState,
    Task, TaskDetail, TaskId, TaskPatch, TaskSet, UndoToken,
};

use model::replay::{self, Context};

use crate::check;
use crate::dataset::{DataSet, Record};
use crate::describe::describe;
use crate::plan::{Op, Plan};

/// Decides whether the pretended server refuses an edit, and why.
pub(crate) type Rule = Box<dyn Fn(&Edit) -> Option<String> + Send + Sync>;

pub(crate) struct World {
    pub(crate) catalog: Arc<Catalog>,
    base: Plan,
    view: Plan,
    journal: BTreeMap<EditId, Entry>,
    history: HashMap<UndoToken, Vec<Step>>,
    pub(crate) generation: u64,
    next_id: i64,
    pub(crate) refuse_next: VecDeque<String>,
    pub(crate) rule: Option<Rule>,
}

/// One edit in the journal.
#[derive(Clone, Debug)]
struct Entry {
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
        let mut base = Plan::default();
        let mut largest = 1_000_000;
        for record in data.records {
            largest = largest.max(record.task.id.0);
            base.records.insert(record.task.id, record);
        }
        base.links.extend(data.links.into_iter().map(|link| (link.id, link)));
        let mut world = Self {
            catalog: Arc::new(data.catalog),
            view: base.clone(),
            base,
            journal: BTreeMap::new(),
            history: HashMap::new(),
            generation: 1,
            // Above every id in the data set, so that new items never collide with old ones.
            next_id: largest + 1,
            refuse_next: VecDeque::new(),
            rule: None,
        };
        for seed in data.seeds {
            let me = world.catalog.me;
            let Ok(op) = world.resolve(&seed.edit, me, now) else { continue };
            let Some(inverse) = world.view.inverse(&op) else { continue };
            let state = seed.problem.map_or(State::Held, State::Parked);
            let id = world.add(Entry { op, inverse, edit: seed.edit, at: now, state });
            let touched = world.touched([id]);
            world.replay(&touched);
        }
        world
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

    pub(crate) fn pending(&self) -> usize {
        self.journal.values().filter(|entry| entry.live()).count()
    }

    pub(crate) fn tasks(&self, scope: Scope) -> Result<TaskSet, BackendError> {
        self.check_scope(scope)?;
        let ids = self.view.scope(&self.catalog, scope);
        Ok(TaskSet {
            generation: self.generation,
            tasks: ids.iter().filter_map(|id| self.view.task(*id)).cloned().collect(),
            links: self.links_of(|id| ids.contains(&id)),
        })
    }

    pub(crate) fn patch(&self, scope: Scope, ids: &[TaskId]) -> Result<TaskPatch, BackendError> {
        self.check_scope(scope)?;
        let inside = self.view.scope(&self.catalog, scope);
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
            Scope::Folder(folder) if !self.catalog.folders.contains_key(&folder) => {
                Err(BackendError::NotFound)
            }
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
            let title = task.and_then(|task| self.view.task(task)).map(|task| task.title.clone());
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
        let mut ids = Vec::new();
        let mut created = Vec::new();
        let mut touched = Touched::new();
        for edit in &batch.edits {
            let accepted = self.resolve(edit, self.catalog.me, now).and_then(|op| {
                check::edit(&self.catalog, &self.view, edit)?;
                Ok(op)
            });
            let op = match accepted {
                Ok(op) => op,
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
            if let Op::Create(record) = &op {
                created.push(record.task.id);
            }
            let entry = Entry { op, inverse, edit: edit.clone(), at: now, state: State::Waiting };
            let id = self.add(entry);
            ids.push(id);
            let more = self.touched([id]);
            // Later edits of the batch build on this one.
            self.replay(&more);
            touched.extend(more);
        }
        let undo = self.remember(ids.into_iter().map(Step::Entry).collect());
        Ok((Receipt { undo, created }, touched))
    }

    fn remember(&mut self, steps: Vec<Step>) -> UndoToken {
        let token = UndoToken(self.id());
        self.history.insert(token, steps);
        token
    }

    /// Each token works once; its receipt carries the token for the way back.
    pub(crate) fn undo(
        &mut self,
        token: UndoToken,
        now: Timestamp,
    ) -> Result<(Receipt, Touched), BackendError> {
        let steps = self.history.remove(&token).ok_or(BackendError::NotFound)?;
        let mut touched = Touched::new();
        let mut back = Vec::new();
        for step in steps.into_iter().rev() {
            match step {
                Step::Entry(id) => {
                    let Some(entry) = self.journal.get(&id).cloned() else { continue };
                    touched.extend(self.touched([id]));
                    match entry.state {
                        State::Dropped => {}
                        State::Confirmed => {
                            let edit = entry.inverse.as_edit(&entry.edit);
                            let (op, inverse) = (entry.inverse, entry.op);
                            let state = State::Waiting;
                            let id = self.add(Entry { op, inverse, edit, at: now, state });
                            touched.extend(self.touched([id]));
                            back.push(Step::Entry(id));
                        }
                        State::Waiting | State::Held | State::Parked(_) => {
                            self.drop_entry(id);
                            back.push(Step::Redo(id));
                        }
                    }
                }
                Step::Redo(id) => {
                    let Some(Entry { op, edit, .. }) = self.journal.get(&id).cloned() else {
                        continue;
                    };
                    self.replay(&touched);
                    let Some(inverse) = self.view.inverse(&op) else { continue };
                    let id = self.add(Entry { op, inverse, edit, at: now, state: State::Waiting });
                    touched.extend(self.touched([id]));
                    back.push(Step::Entry(id));
                }
            }
        }
        self.replay(&touched);
        let undo = self.remember(back);
        Ok((Receipt { undo, created: Vec::new() }, touched))
    }

    /// Takes an unsent or failed edit out of the journal.
    fn drop_entry(&mut self, id: EditId) {
        self.settle(id, State::Dropped);
        // Without the task there is nothing left that later edits could change.
        if let Some(Entry { op: Op::Create(record), .. }) = self.journal.get(&id) {
            let task = record.task.id;
            for entry in self.journal.values_mut() {
                if (entry.live() || entry.parked()) && entry.op.task() == Some(task) {
                    entry.state = State::Dropped;
                }
            }
        }
    }

    /// Ends the life of a waiting edit that will not reach Wrike for now. The next edit of the
    /// same value was made on top of it and must now expect what this one expected.
    fn settle(&mut self, id: EditId, state: State) {
        let Some(entry) = self.journal.get_mut(&id) else { return };
        let was_live = entry.live();
        entry.state = state;
        let (slot, inverse) = (entry.op.slot(), entry.inverse.clone());
        if !was_live || slot.is_none() {
            return;
        }
        let later = self.journal.range_mut(id..).skip(1);
        let next = later.map(|(_, entry)| entry).find(|e| e.live() && e.op.slot() == slot);
        if let Some(next) = next {
            next.inverse = inverse;
        }
    }

    /// Lets the pretended server answer the waiting edits, oldest first.
    pub(crate) fn send(&mut self, now: Timestamp, held_too: bool) -> Touched {
        let due: Vec<EditId> = self
            .journal
            .iter()
            .filter(|(_, e)| e.state == State::Waiting || (held_too && e.state == State::Held))
            .map(|(id, _)| *id)
            .collect();
        let touched = self.touched(due.iter().copied());
        for id in due {
            self.send_one(id, now);
        }
        self.replay(&touched);
        touched
    }

    fn send_one(&mut self, id: EditId, now: Timestamp) {
        let Some(entry) = self.journal.get(&id).cloned() else { return };
        if !entry.live() {
            return;
        }
        let refusal = self
            .refuse_next
            .pop_front()
            .or_else(|| self.rule.as_ref().and_then(|rule| rule(&entry.edit)));
        if let Some(message) = refusal {
            return self.settle(id, State::Parked(Problem::Rejected { message }));
        }
        let gone = |task: TaskId| self.base.records.get(&task).is_none_or(|record| record.deleted);
        let brings_back = matches!(entry.op, Op::Create(_) | Op::Task(Edit::RestoreTask(_)));
        if !brings_back && entry.op.task().is_some_and(gone) {
            return self.settle(id, State::Parked(Problem::TaskGone));
        }
        // What Wrike has now, in the form of the edit that would set it.
        let theirs = self.base.inverse(&entry.op);
        if let Some(theirs) =
            theirs.filter(|theirs| entry.op.slot().is_some() && !same_value(theirs, &entry.inverse))
        {
            let problem = Problem::Conflict {
                mine: describe(&self.catalog, &entry.op),
                theirs: describe(&self.catalog, &theirs),
            };
            return self.settle(id, State::Parked(problem));
        }
        self.confirm(id, &entry.op, now);
    }

    fn confirm(&mut self, id: EditId, op: &Op, now: Timestamp) {
        self.base.apply(&self.catalog, op, now, SyncState::Synced);
        if let Op::Create(record) = op
            && let Some(record) = self.base.records.get_mut(&record.task.id)
        {
            record.task.permalink = Some(crate::builder::permalink(record.task.id.0));
        }
        if let Some(entry) = self.journal.get_mut(&id) {
            entry.state = State::Confirmed;
        }
    }

    pub(crate) fn resolve_problem(
        &mut self,
        id: EditId,
        how: Resolution,
        now: Timestamp,
    ) -> Result<Touched, BackendError> {
        let entry = self.journal.get(&id).filter(|entry| entry.parked()).cloned();
        let entry = entry.ok_or(BackendError::NotFound)?;
        let mut touched = self.touched([id]);
        match how {
            Resolution::Discard => self.drop_entry(id),
            Resolution::UseMine => {
                if let Some(task) =
                    entry.op.task().filter(|_| entry.state == State::Parked(Problem::TaskGone))
                {
                    let restore = Op::Task(Edit::RestoreTask(task));
                    self.base.apply(&self.catalog, &restore, now, SyncState::Synced);
                    self.replay(&touched);
                }
                // The user has seen Wrike's value now, so it is no longer a surprise.
                let inverse = self.base.inverse(&entry.op);
                if let Some(entry) = self.journal.get_mut(&id) {
                    entry.state = if inverse.is_some() { State::Waiting } else { State::Confirmed };
                    entry.inverse = inverse.unwrap_or_else(|| entry.inverse.clone());
                }
            }
        }
        touched.extend(self.touched([id]));
        self.replay(&touched);
        Ok(touched)
    }

    /// Changes what Wrike has, as if somebody else had done it there.
    pub(crate) fn colleague(
        &mut self,
        who: ContactId,
        edit: &Edit,
        now: Timestamp,
    ) -> Result<(Vec<TaskId>, Touched), BackendError> {
        // Colleagues act on Wrike's state, not on what the user sees before sending.
        let op = resolve(&self.catalog, &self.base, &mut self.next_id, edit, Some(who), now)?;
        check::edit(&self.catalog, &self.base, edit)?;
        let mut touched = self.touched_by([&op]);
        self.base.apply(&self.catalog, &op, now, SyncState::Synced);
        let mut created = Vec::new();
        if let Op::Create(record) = &op {
            created.push(record.task.id);
            if let Some(record) = self.base.records.get_mut(&record.task.id) {
                record.task.permalink = Some(crate::builder::permalink(record.task.id.0));
            }
        }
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
        resolve(&self.catalog, &self.view, &mut self.next_id, edit, who, now)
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

    /// Rebuilds the view of some tasks, and all links, from the base and the journal.
    fn replay(&mut self, touched: &Touched) {
        for id in touched {
            match self.base.records.get(id) {
                Some(record) => self.view.records.insert(*id, record.clone()),
                None => self.view.records.remove(id),
            };
        }
        self.view.links.clone_from(&self.base.links);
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
            if entry.visible() && wanted {
                self.view.apply(&self.catalog, &entry.op, entry.at, mark);
            }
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

/// Compares what two operations would set, whichever way they are written.
fn same_value(a: &Op, b: &Op) -> bool {
    match (a, b) {
        (Op::PutComment { comment: a, .. }, Op::PutComment { comment: b, .. }) => {
            a.markup == b.markup
        }
        _ => a == b,
    }
}

/// Assigns ids and positions, so that the edit can be replayed.
fn resolve(
    catalog: &Catalog,
    plan: &Plan,
    next_id: &mut i64,
    edit: &Edit,
    who: Option<ContactId>,
    now: Timestamp,
) -> Result<Op, BackendError> {
    let mut new_id = || {
        *next_id += 1;
        *next_id
    };
    let link = |id: &LinkId| plan.links.get(id).copied().ok_or(BackendError::NotFound);
    let comment = |id: &CommentId| {
        let found = plan.records.values().find_map(|record| {
            let comment = record.comments.iter().find(|comment| comment.id == *id)?;
            Some((record.task.id, comment.clone()))
        });
        found.ok_or(BackendError::NotFound)
    };
    Ok(match edit {
        Edit::CreateTask(new) => {
            Op::Create(Box::new(new_record(catalog, plan, TaskId(new_id()), new, who, now)))
        }
        Edit::MoveNextTo { task, anchor, side } => {
            let rank = plan.rank_next_to(*task, *anchor, *side).ok_or(BackendError::NotFound)?;
            Op::Rank { task: *task, rank }
        }
        Edit::AddLink { predecessor, successor, kind, lag } => Op::PutLink(Link {
            id: LinkId(new_id()),
            predecessor: *predecessor,
            successor: *successor,
            kind: *kind,
            lag: *lag,
        }),
        Edit::ChangeLink { link: id, kind, lag } => {
            Op::PutLink(Link { kind: *kind, lag: *lag, ..link(id)? })
        }
        Edit::RemoveLink(id) => Op::DropLink(link(id)?.id),
        Edit::AddComment { task, markup, reply_to } => Op::PutComment {
            task: *task,
            comment: Comment {
                id: CommentId(new_id()),
                author: who,
                created: now,
                edited: false,
                markup: markup.clone(),
                reply_to: *reply_to,
                sync: SyncState::Pending,
            },
        },
        Edit::ChangeComment { comment: id, markup } => {
            let (task, old) = comment(id)?;
            Op::PutComment {
                task,
                comment: Comment { edited: true, markup: markup.clone(), ..old },
            }
        }
        Edit::DeleteComment(id) => {
            let (task, old) = comment(id)?;
            Op::DropComment { task, comment: old.id }
        }
        Edit::AddAttachment { task, path } => Op::PutAttachment {
            task: *task,
            attachment: Attachment {
                id: AttachmentId(new_id()),
                name: path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
                content_type: None,
                size: std::fs::metadata(path).ok().map(|file| file.len()),
                author: who,
                created: now,
                version: 1,
                sync: SyncState::Pending,
            },
        },
        _ => Op::Task(edit.clone()),
    })
}

fn new_record(
    catalog: &Catalog,
    plan: &Plan,
    id: TaskId,
    new: &NewTask,
    who: Option<ContactId>,
    now: Timestamp,
) -> Record {
    let parent = new.parent.and_then(|parent| plan.task(parent));
    let rank = plan.rank_for_new(id, new.place);
    let context = Context { catalog, at: now, rank: Some(&rank) };
    let mut task = replay::create(id, new, parent, &context);
    task.author = who;
    Record { description: new.description.clone(), ..Record::new(task) }
}
