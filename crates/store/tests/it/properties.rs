//! Random histories of server changes, user edits, sending, failures and undo. After every step
//! the promises of the store are checked against a second, simpler computation.

use std::collections::{BTreeMap, BTreeSet};

use crate::support::{World, at, comment, day, folders, link, planned, task};
use api::wire;
use model::replay::{self, Effect};
use model::{
    Edit, EditBatch, FieldValue, FolderId, Importance, LinkKind, NewTask, Receipt, Resolution,
    Schedule, Scope, Side, Task, TaskId, TaskSet,
};
use proptest::prelude::*;
use store::{
    ChangeSet, Confirmed, Entity, Intent, IntentState, Reader, Store, StoreError, Trouble,
};

/// A step in a form that shrinks well: what to do, and three numbers to choose with.
type Step = (u8, u8, u8, u8);

struct Run {
    world: World,
    reader: Reader,
    /// What Wrike has.
    server: BTreeMap<String, wire::Task>,
    links: BTreeMap<String, wire::Dependency>,
    comments: BTreeMap<String, wire::Comment>,
    folders: Vec<wire::Folder>,
    clock: i64,
    receipts: Vec<Receipt>,
    /// A view that is only ever patched.
    patched: TaskSet,
}

/// What views can show about one task, without the content of related tasks.
#[derive(Clone, Debug, PartialEq)]
struct Seen {
    detail: String,
    scopes: BTreeSet<Place>,
}

/// A folder, or `None` for "my work".
type Place = Option<FolderId>;

fn look(reader: &Reader) -> BTreeMap<TaskId, Seen> {
    reader
        .read(|view| {
            let catalog = view.catalog()?;
            let mut scopes: BTreeMap<TaskId, BTreeSet<Place>> = BTreeMap::new();
            let all = catalog.folders.keys().map(|f| (Scope::Folder(*f), Some(*f)));
            for (scope, name) in all.chain([(Scope::MyWork, None)]) {
                for task in view.tasks(scope)?.tasks {
                    scopes.entry(task.id).or_default().insert(name);
                }
            }
            let mut out = BTreeMap::new();
            for id in (1..60).map(TaskId) {
                let Some(d) = view.detail(id)? else { continue };
                let ids = |tasks: &[Task]| {
                    let mut ids: Vec<_> = tasks.iter().map(|t| t.id).collect();
                    ids.sort();
                    ids
                };
                let links: Vec<_> = d.links.iter().map(|(link, _)| *link).collect();
                let detail = format!(
                    "{:?}",
                    (
                        &d.task,
                        &d.description,
                        ids(&d.subtasks),
                        ids(&d.parents),
                        links,
                        &d.followers,
                        &d.comments,
                        &d.attachments,
                        &d.approvals,
                        d.complete
                    )
                );
                out.insert(id, Seen { detail, scopes: scopes.remove(&id).unwrap_or_default() });
            }
            assert!(scopes.is_empty(), "tasks in a scope without a detail: {scopes:?}");
            Ok(out)
        })
        .unwrap()
}

impl Run {
    fn new() -> Self {
        let world = World::new();
        let reader = world.store.reader().unwrap();
        let mut run = Self {
            world,
            reader,
            server: BTreeMap::new(),
            links: BTreeMap::new(),
            comments: BTreeMap::new(),
            folders: folders(),
            clock: 10,
            receipts: Vec::new(),
            patched: TaskSet::default(),
        };
        for i in 1..=4 {
            let told = task(&format!("T{i}"), 10);
            run.world.fetch(&told);
            run.server.insert(format!("T{i}"), told);
        }
        run.patched = run.reader.tasks(run.home()).unwrap();
        run
    }

    fn home(&self) -> Scope {
        Scope::Folder(self.world.folder("HOME"))
    }

    fn tick(&mut self) -> i64 {
        self.clock += 1;
        self.clock
    }

    fn local_task(&self, n: u8) -> TaskId {
        TaskId(i64::from(n % 9) + 1)
    }

    fn remote_folder(n: u8) -> &'static str {
        ["YARD", "SHED", "ATTIC", "AWAY", "HOME"][usize::from(n) % 5]
    }

    fn server_task(&mut self, n: u8) -> Option<String> {
        let count = self.server.len();
        self.server.keys().nth(usize::from(n) % count.max(1)).cloned()
    }

    /// One step. Returns the change set if there was a write.
    fn step(&mut self, (kind, a, b, c): Step) -> Option<ChangeSet> {
        match kind % 16 {
            0..=4 => self.user_edit(a, b, c),
            5 | 6 => self.server_change(a, b, c),
            7..=9 => self.send(a, b),
            10 => self.undo(a),
            11 => self.decide(a, b),
            12 => self.move_folder(a, b),
            13 => self.server_links(a, b),
            14 => self.server_comments(a, b),
            _ => {
                let asked = self.world.store.next_request();
                let id = self.local_task(a);
                let result = self.world.store.write(|tx| match b % 3 {
                    0 => tx.apply_task_attachments(id, &[], asked),
                    1 => tx.apply_task_approvals(
                        id,
                        &[wire::Approval {
                            id: format!("A{}", c % 3).as_str().into(),
                            title: Some(format!("Review {a}")),
                            ..Default::default()
                        }],
                    ),
                    _ => tx.apply_task_approvals(id, &[]),
                });
                Some(result.unwrap().1)
            }
        }
    }

    fn user_edit(&mut self, a: u8, b: u8, c: u8) -> Option<ChangeSet> {
        let w = &self.world;
        let (id, other) = (self.local_task(a), self.local_task(c / 24));
        let folder = w.folder(Self::remote_folder(c));
        let person = w.person(["Ada", "Ben", "Cat"][usize::from(c) % 3]);
        let edit = match b % 19 {
            0 | 1 => Edit::SetTitle(id, format!("Mine {}", c % 3)),
            2 => Edit::SetStatus(id, w.status(["New", "Busy", "Done"][usize::from(c) % 3])),
            3 => Edit::SetImportance(id, [Importance::High, Importance::Low][usize::from(c) % 2]),
            4 => Edit::SetSchedule(
                id,
                Schedule::Milestone { due: day(4, i8::try_from(c % 5).unwrap() + 1) },
            ),
            5 => Edit::SetField(
                id,
                w.field("Size"),
                (!c.is_multiple_of(3)).then(|| FieldValue::Number(c.to_string())),
            ),
            6 => Edit::SetDescription(id, format!("<b>Mine</b> {}", c % 3)),
            7 => Edit::AddAssignee(id, person),
            8 => Edit::RemoveAssignee(id, person),
            9 => Edit::AddFolder(id, folder),
            10 => Edit::RemoveFolder(id, folder),
            11 => Edit::AddParent(id, other),
            12 => Edit::RemoveParent(id, other),
            13 => Edit::MoveNextTo {
                task: id,
                anchor: other,
                side: if c.is_multiple_of(2) { Side::Above } else { Side::Below },
            },
            14 => Edit::CreateTask(NewTask {
                title: format!("New {c}"),
                folder: (c.is_multiple_of(2)).then_some(folder),
                parent: (c.is_multiple_of(3) || c % 2 == 1).then_some(other),
                status: None,
                schedule: Schedule::UNSCHEDULED,
                assignees: vec![person],
                importance: Importance::Normal,
                description: "new".into(),
                place: [None, Some((id, Side::Above)), Some((other, Side::Below))]
                    [usize::from(c / 6) % 3],
            }),
            15 => Edit::DeleteTask(id),
            16 => Edit::RestoreTask(id),
            17 => {
                let detail = w.store.view().detail(id).unwrap()?;
                match (detail.comments.last(), c % 3) {
                    (Some(last), 1) => {
                        Edit::ChangeComment { comment: last.id, markup: format!("Changed {c}") }
                    }
                    (Some(last), 2) => Edit::DeleteComment(last.id),
                    (last, _) => Edit::AddComment {
                        task: id,
                        markup: format!("Said {c}"),
                        reply_to: last.map(|c| c.id).filter(|_| c.is_multiple_of(2)),
                    },
                }
            }
            _ => {
                let detail = w.store.view().detail(id).unwrap()?;
                match (detail.links.last(), c % 3) {
                    (Some((link, _)), 1) => Edit::ChangeLink {
                        link: link.id,
                        kind: LinkKind::FinishToFinish,
                        lag: i64::from(c),
                    },
                    (Some((link, _)), 2) => Edit::RemoveLink(link.id),
                    _ => Edit::AddLink {
                        predecessor: id,
                        successor: other,
                        kind: LinkKind::FinishToFinish,
                        lag: 0,
                    },
                }
            }
        };
        self.world.now += jiff::SignedDuration::from_secs(1);
        let mut edits = vec![edit];
        if c.is_multiple_of(5) {
            edits.push(Edit::SetTitle(id, format!("Also {}", c % 2)));
        }
        let batch = EditBatch { label: "Random".into(), edits };
        match self.world.store.submit(&batch, self.world.now) {
            Ok((receipt, changes)) => {
                self.receipts.push(receipt);
                Some(changes)
            }
            Err(StoreError::NotFound | StoreError::Invalid(_)) => None,
            Err(other) => panic!("{other}"),
        }
    }

    /// Edits of few tasks and few values, mostly on tasks that Wrike does not have yet, so that
    /// they meet requests on their way and values that were there before.
    fn close_edit(&mut self, a: u8, b: u8, c: u8) {
        let w = &self.world;
        let id = TaskId(i64::from(a % 3) + 4);
        let person = w.person(["Ada", "Ben"][usize::from(c) % 2]);
        let edit = match b % 10 {
            0 | 1 => Edit::CreateTask(NewTask {
                title: format!("New {}", c % 2),
                folder: Some(w.folder("YARD")),
                parent: None,
                status: None,
                schedule: [Schedule::UNSCHEDULED, Schedule::Milestone { due: day(4, 1) }]
                    [usize::from(c) % 2],
                assignees: vec![person],
                importance: [Importance::High, Importance::Normal][usize::from(c) % 2],
                description: ["", "new"][usize::from(c) % 2].into(),
                place: (c % 4 > 1).then_some((id, Side::Below)),
            }),
            2 => Edit::SetTitle(id, format!("New {}", c % 3)),
            3 => {
                Edit::SetImportance(id, [Importance::High, Importance::Normal][usize::from(c) % 2])
            }
            4 => Edit::SetDescription(id, ["", "new"][usize::from(c) % 2].into()),
            5 => Edit::AddAssignee(id, person),
            6 => Edit::RemoveAssignee(id, person),
            7 => Edit::SetSchedule(id, Schedule::UNSCHEDULED),
            8 => Edit::DeleteTask(id),
            _ => Edit::RestoreTask(id),
        };
        self.world.now += jiff::SignedDuration::from_secs(1);
        match self.world.store.submit(&EditBatch::one("Random", edit.clone()), self.world.now) {
            Ok((receipt, _)) => {
                self.receipts.push(receipt);
                self.check_shown(&edit);
            }
            Err(StoreError::NotFound | StoreError::Invalid(_)) => {}
            Err(other) => panic!("{other}"),
        }
    }

    /// An edit that was accepted is what views show.
    fn check_shown(&self, edit: &Edit) {
        let Some(id) = edit.task() else { return };
        let view = self.world.store.view();
        let Some(detail) = view.detail(id).unwrap() else {
            return assert_eq!(*edit, Edit::DeleteTask(id));
        };
        if let Edit::SetDescription(_, markup) = edit {
            assert_eq!(&detail.description, markup);
        }
        let catalog = view.catalog().unwrap();
        let cx = replay::Context { catalog: &catalog, at: self.world.now, rank: None };
        let effect = replay::apply(&mut detail.task.clone(), edit, &cx);
        assert!(matches!(effect, Effect::Unchanged | Effect::Restored), "{edit:?} does not show");
    }

    fn server_change(&mut self, a: u8, b: u8, c: u8) -> Option<ChangeSet> {
        let second = self.tick();
        let id = self.server_task(a)?;
        let other = self.server_task(c)?;
        let told = self.server.get_mut(&id)?;
        told.updated_date = Some(at(second));
        match b % 9 {
            0 | 1 => told.title = Some(format!("Theirs {}", c % 3)),
            2 => {
                let done = c.is_multiple_of(2);
                told.custom_status_id = Some(if done { "DONE" } else { "BUSY" }.into());
                told.status = Some(if done {
                    wire::StatusGroup::Completed
                } else {
                    wire::StatusGroup::Active
                });
                told.completed_date = done.then(|| at(second));
            }
            3 => told.dates = Some(planned(day(3, 2), day(3, 3))),
            4 => told.parent_ids = Some(vec![Self::remote_folder(c).into()]),
            5 => {
                told.responsible_ids = Some(vec![["ADA", "BEN", "CAT"][usize::from(c) % 3].into()])
            }
            6 if other != id => told.super_task_ids = Some(vec![other.as_str().into()]),
            7 => {
                told.scope = Some(match told.scope {
                    Some(wire::ItemScope::RbTask) => wire::ItemScope::WsTask,
                    _ => wire::ItemScope::RbTask,
                });
            }
            _ => told.description = Some(format!("<p>Theirs</p> {c}")),
        }
        let told = told.clone();
        Some(self.world.fetch(&told))
    }

    /// Moves an edit along: sends one and lets it succeed, get lost, be refused or conflict.
    fn send(&mut self, a: u8, b: u8) -> Option<ChangeSet> {
        let under_way: Vec<Intent> =
            self.world.unsettled().into_iter().filter(|i| i.state != IntentState::Queued).collect();
        if let Some(intent) = under_way.iter().find(|i| i.state.is_live()) {
            let edits = [intent.id];
            if !b.is_multiple_of(4) || intent.state == IntentState::Uncertain && b.is_multiple_of(8)
            {
                return self.succeed(intent);
            }
            let store = &mut self.world.store;
            return Some(match intent.state {
                IntentState::Sending => store.write(|tx| tx.mark_uncertain(&edits)).unwrap().1,
                _ => store.write(|tx| tx.requeue(&edits, None, true)).unwrap().1,
            });
        }
        let sendable = self.world.sendable();
        let intent = sendable.get(usize::from(a) % sendable.len().max(1))?;
        let edits = [intent.id];
        let store = &mut self.world.store;
        let trouble = match b % 12 {
            0 => Trouble::Conflict,
            1 => Trouble::Rejected("No.".into()),
            _ => return Some(store.write(|tx| tx.mark_sending(&edits)).unwrap().1),
        };
        Some(store.write(|tx| tx.set_aside(&edits, &trouble)).unwrap().1)
    }

    /// Wrike applies the edit and answers.
    fn succeed(&mut self, intent: &Intent) -> Option<ChangeSet> {
        let second = self.tick();
        let view = self.world.store.view();
        let of_task = |id: TaskId| view.remote_id(Entity::Task(id)).unwrap().unwrap();
        let of_folder = |id| view.remote_folder(id).unwrap().unwrap();
        let of_person = |id| view.remote_contact(id).unwrap().unwrap();
        let fresh = |prefix: &str| format!("{prefix}{}", 100 + second);
        let new;
        let (target, change): (String, Change) = match &intent.edit {
            Edit::CreateTask(_) => {
                let told = self.create_on_server(intent, second);
                new = told.id.to_string();
                (new, Box::new(|_| {}))
            }
            Edit::AddLink { predecessor, successor, kind: _, lag } => {
                let mut told =
                    link(&fresh("L"), of_task(*predecessor).as_str(), of_task(*successor).as_str());
                told.lag_time = Some(*lag);
                told.relation_type = Some(wire::RelationType::FinishToFinish);
                self.links.insert(told.id.to_string(), told.clone());
                return Some(self.world.confirm(intent.id, Confirmed::Link(&told)));
            }
            Edit::ChangeLink { link, lag, .. } => {
                let remote = view.remote_id(Entity::Link(*link)).unwrap().unwrap();
                let Some(told) = self.links.get_mut(remote.as_str()) else {
                    return Some(self.world.confirm(intent.id, Confirmed::Removed));
                };
                told.lag_time = Some(*lag);
                let told = told.clone();
                return Some(self.world.confirm(intent.id, Confirmed::Link(&told)));
            }
            Edit::RemoveLink(link) => {
                let remote = view.remote_id(Entity::Link(*link)).unwrap().unwrap();
                self.links.remove(remote.as_str());
                return Some(self.world.confirm(intent.id, Confirmed::Removed));
            }
            Edit::AddComment { task, markup, .. } => {
                let told = comment(&fresh("C"), of_task(*task).as_str(), markup, second);
                self.comments.insert(told.id.to_string(), told.clone());
                return Some(self.world.confirm(intent.id, Confirmed::Comment(&told)));
            }
            Edit::ChangeComment { comment, markup } => {
                let remote = view.remote_id(Entity::Comment(*comment)).unwrap().unwrap();
                let Some(told) = self.comments.get_mut(remote.as_str()) else {
                    return Some(self.world.confirm(intent.id, Confirmed::Removed));
                };
                told.text = Some(markup.clone());
                let told = told.clone();
                return Some(self.world.confirm(intent.id, Confirmed::Comment(&told)));
            }
            Edit::DeleteComment(comment) => {
                let remote = view.remote_id(Entity::Comment(*comment)).unwrap().unwrap();
                self.comments.remove(remote.as_str());
                return Some(self.world.confirm(intent.id, Confirmed::Removed));
            }
            other => {
                let id = of_task(other.task().unwrap()).to_string();
                let edit = other.clone();
                let ids = match &edit {
                    Edit::AddAssignee(_, p) | Edit::RemoveAssignee(_, p) => Some(of_person(*p)),
                    Edit::AddFolder(_, f) | Edit::RemoveFolder(_, f) => Some(of_folder(*f)),
                    Edit::AddParent(_, t) | Edit::RemoveParent(_, t) => Some(of_task(*t)),
                    Edit::SetStatus(_, s) => view.remote_status(*s).unwrap(),
                    Edit::SetField(_, f, _) => view.remote_field(*f).unwrap(),
                    _ => None,
                };
                (id, Box::new(move |told| serve(told, &edit, ids, second)))
            }
        };
        let told = self.server.get_mut(&target).unwrap();
        change(told);
        told.updated_date = Some(at(second));
        let told = told.clone();
        Some(self.world.confirm(intent.id, Confirmed::Task(&told)))
    }

    fn create_on_server(&mut self, intent: &Intent, second: i64) -> wire::Task {
        let Edit::CreateTask(edit) = &intent.edit else { panic!("{intent:?}") };
        let view = self.world.store.view();
        let of_task = |id: TaskId| view.remote_id(Entity::Task(id)).unwrap().unwrap();
        let of_folder = |id| view.remote_folder(id).unwrap().unwrap();
        let of_person = |id| view.remote_contact(id).unwrap().unwrap();
        if let Some((anchor, _)) = edit.place {
            let _known: api::Id = of_task(anchor);
        }
        let mut told = task(&format!("T{}", 100 + second), second);
        told.title = Some(edit.title.clone());
        told.description = Some(edit.description.clone());
        told.parent_ids = Some(edit.folder.into_iter().map(of_folder).collect());
        told.super_task_ids = Some(edit.parent.into_iter().map(of_task).collect());
        told.responsible_ids = Some(edit.assignees.iter().map(|p| of_person(*p)).collect());
        serve(&mut told, &Edit::SetImportance(TaskId(0), edit.importance), None, second);
        serve(&mut told, &Edit::SetSchedule(TaskId(0), edit.schedule), None, second);
        if let Some(status) = edit.status {
            let id = view.remote_status(status).unwrap();
            serve(&mut told, &Edit::SetStatus(TaskId(0), status), id, second);
        }
        self.server.insert(told.id.to_string(), told.clone());
        told
    }

    /// The first request of a create arrives after all, when we already gave it up.
    fn arrive_late(&mut self, sent: &Intent) -> Option<ChangeSet> {
        let now = self.world.store.view().intent(sent.id).unwrap();
        if now.state != IntentState::Queued || !matches!(sent.edit, Edit::CreateTask(_)) {
            return None;
        }
        let second = self.tick();
        let mut told = self.create_on_server(sent, second);
        told.metadata = Some(vec![wire::Metadata {
            key: store::MARK_KEY.into(),
            value: Some(sent.mark.clone()),
        }]);
        Some(self.world.fetch(&told))
    }

    fn undo(&mut self, a: u8) -> Option<ChangeSet> {
        let index = self.receipts.len().checked_sub(1 + usize::from(a % 4))?;
        self.world.now += jiff::SignedDuration::from_secs(1);
        match self.world.store.undo(self.receipts[index].undo, self.world.now) {
            Ok((receipt, changes)) => {
                self.receipts.push(receipt);
                Some(changes)
            }
            Err(StoreError::NotFound | StoreError::Invalid(_)) => None,
            Err(other) => panic!("{other}"),
        }
    }

    fn decide(&mut self, a: u8, b: u8) -> Option<ChangeSet> {
        let waiting = self.world.store.view().attention().unwrap();
        let item = waiting.get(usize::from(a) % waiting.len().max(1))?;
        let how = if b.is_multiple_of(2) { Resolution::UseMine } else { Resolution::Discard };
        match self.world.store.write(|tx| tx.resolve(item.id, how)) {
            Ok(((), changes)) => Some(changes),
            Err(StoreError::NotFound | StoreError::Invalid(_)) => None,
            Err(other) => panic!("{other}"),
        }
    }

    fn move_folder(&mut self, a: u8, b: u8) -> Option<ChangeSet> {
        let id = ["YARD", "SHED", "ATTIC"][usize::from(a) % 3];
        let to = Self::remote_folder(b);
        for folder in &mut self.folders {
            if let Some(children) = &mut folder.child_ids {
                children.retain(|child| child.as_str() != id);
                if folder.id.as_str() == to {
                    children.push(id.into());
                }
            }
            if folder.id.as_str() == id {
                folder.parent_ids = Some(vec![to.into()]);
            }
        }
        let all = self.folders.clone();
        let asked = self.world.store.next_request();
        Some(self.world.store.write(|tx| tx.apply_folders(&all, true, asked)).unwrap().1)
    }

    /// Adds or removes a link in Wrike, then scans and loads what the scan found.
    fn server_links(&mut self, a: u8, b: u8) -> Option<ChangeSet> {
        let second = self.tick();
        if b.is_multiple_of(3) {
            self.links.pop_first();
        } else {
            let (from, to) = (self.server_task(a)?, self.server_task(b)?);
            if from != to {
                let id = format!("L{}", 100 + second);
                self.links.insert(id.clone(), link(&id, &from, &to));
            }
        }
        let scan: Vec<wire::Task> = self
            .server
            .keys()
            .map(|id| wire::Task {
                id: id.as_str().into(),
                dependency_ids: Some(
                    self.links
                        .values()
                        .filter(|l| {
                            [&l.predecessor_id, &l.successor_id]
                                .iter()
                                .any(|end| end.as_ref().unwrap().as_str() == id)
                        })
                        .map(|l| l.id.clone())
                        .collect(),
                ),
                ..Default::default()
            })
            .collect();
        let store = &mut self.world.store;
        let asked = store.next_request();
        let links = &self.links;
        let ((), changes) = store
            .write(|tx| {
                tx.apply_link_scan(&scan, asked)?;
                let missing = tx.view()?.links_to_fetch()?;
                let found: Vec<_> =
                    missing.iter().filter_map(|id| links.get(id.as_str())).cloned().collect();
                tx.apply_links(&found, asked)
            })
            .unwrap();
        Some(changes)
    }

    fn server_comments(&mut self, a: u8, b: u8) -> Option<ChangeSet> {
        let second = self.tick();
        let id = self.server_task(a)?;
        if b.is_multiple_of(3) {
            self.comments.pop_first();
        } else {
            let mut told = comment(&format!("C{}", 100 + second), &id, &format!("Hi {b}"), second);
            told.root_comment_id = self
                .comments
                .values()
                .find(|c| c.task_id == told.task_id && c.root_comment_id.is_none())
                .map(|c| c.id.clone());
            self.comments.insert(told.id.to_string(), told);
        }
        let all: Vec<_> = self
            .comments
            .values()
            .filter(|c| c.task_id.as_ref().unwrap().as_str() == id)
            .cloned()
            .collect();
        let local = self.world.id(&id);
        let asked = self.world.store.next_request();
        let write = self.world.store.write(|tx| tx.apply_task_comments(local, &all, asked));
        Some(write.unwrap().1)
    }

    /// The change set names exactly the tasks that a fresh query shows differently.
    fn check_changes(
        &mut self,
        before: &BTreeMap<TaskId, Seen>,
        changes: Option<&ChangeSet>,
    ) -> Result<(), TestCaseError> {
        let after = look(&self.reader);
        let differs = |id: &&TaskId| before.get(id) != after.get(id);
        let different: BTreeSet<TaskId> =
            before.keys().chain(after.keys()).filter(differs).copied().collect();
        let named: BTreeSet<TaskId> =
            changes.iter().flat_map(|c| &c.tasks.tasks).copied().collect();
        let wrong: Vec<_> = named
            .symmetric_difference(&different)
            .map(|id| (id, before.get(id), after.get(id)))
            .collect();
        prop_assert!(wrong.is_empty(), "named {named:?}, but different: {different:?} {wrong:#?}");

        let home = self.home();
        if !named.is_empty() {
            let ids: Vec<TaskId> = named.into_iter().collect();
            self.patched.apply(self.reader.patch(home, &ids).unwrap());
        }
        let mut fresh = self.reader.tasks(home).unwrap();
        self.patched.generation = fresh.generation;
        self.patched.tasks.sort_by_key(|t| t.id);
        self.patched.links.sort_by_key(|l| l.id);
        fresh.tasks.sort_by_key(|t| t.id);
        prop_assert_eq!(&self.patched, &fresh);
        Ok(())
    }

    /// `effective = replay(base, live intents in order)`, computed by the model alone.
    fn check_replay(&self) -> Result<(), TestCaseError> {
        let view = self.world.store.view();
        let catalog = view.catalog().unwrap();
        let intents = view.unsettled().unwrap();
        for id in (1..60).map(TaskId) {
            let mut expected = view.server_task(id).unwrap();
            let mut in_bin = false;
            for intent in &intents {
                let draft = matches!(intent.edit, Edit::CreateTask(_) | Edit::AddAttachment { .. });
                if !(intent.state.is_live() || draft) {
                    continue;
                }
                let cx = replay::Context {
                    catalog: &catalog,
                    at: intent.created,
                    rank: intent.rank.as_deref(),
                };
                if intent.entity == Entity::Task(id)
                    && let Edit::CreateTask(new) = &intent.edit
                {
                    expected = Some(replay::create(id, new, None, &cx));
                } else if let Some(task) = &mut expected {
                    match replay::apply(task, &intent.edit, &cx) {
                        Effect::Deleted => in_bin = true,
                        Effect::Restored => in_bin = false,
                        Effect::Changed | Effect::Unchanged => {}
                    }
                } else if intent.edit == Edit::RestoreTask(id) {
                    // What the bin holds is not visible from outside.
                    in_bin = true;
                }
            }
            let shown = view.task(id).unwrap();
            if let (Some(expected), Some(shown)) = (&mut expected, &shown) {
                expected.sync = shown.sync;
                // An edit does not say it for the row, but the comments themselves are there.
                expected.comment_count = view.detail(id).unwrap().unwrap().comments.len() as u32;
                if shown.permalink.is_none() {
                    expected.status = shown.status;
                }
            }
            if !in_bin {
                prop_assert_eq!(expected, shown, "{:#?}", intents);
            }
        }
        Ok(())
    }
}

/// What a request changes on the server.
type Change = Box<dyn FnOnce(&mut wire::Task)>;

/// What Wrike does with an edit of a task's own row.
fn serve(told: &mut wire::Task, edit: &Edit, id: Option<api::Id>, second: i64) {
    let add = |list: &mut Option<Vec<api::Id>>, id: Option<api::Id>| {
        let list = list.get_or_insert_default();
        list.extend(id.filter(|id| !list.contains(id)));
    };
    let remove = |list: &mut Option<Vec<api::Id>>, id: Option<api::Id>| {
        list.get_or_insert_default().retain(|other| Some(other) != id.as_ref());
    };
    match edit {
        Edit::DeleteTask(_) => told.scope = Some(wire::ItemScope::RbTask),
        Edit::RestoreTask(_) => told.scope = Some(wire::ItemScope::WsTask),
        Edit::SetTitle(_, title) => told.title = Some(title.clone()),
        Edit::SetStatus(..) => {
            let done = id.as_ref().is_some_and(|id| id.as_str() == "DONE");
            told.custom_status_id = id;
            told.status =
                Some(if done { wire::StatusGroup::Completed } else { wire::StatusGroup::Active });
            told.completed_date = done.then(|| at(second));
        }
        Edit::SetImportance(_, importance) => {
            told.importance = Some(format!("{importance:?}").as_str().into());
        }
        Edit::SetSchedule(_, Schedule::Milestone { due }) => {
            told.dates = Some(wire::TaskDates {
                kind: Some(wire::DatesType::Milestone),
                due: Some(*due),
                ..Default::default()
            });
        }
        Edit::SetSchedule(..) => told.dates = Some(wire::TaskDates::default()),
        Edit::SetField(_, _, value) => {
            told.custom_fields = Some(match value {
                Some(FieldValue::Number(text)) => {
                    vec![wire::CustomFieldValue { id: id.unwrap(), value: Some(text.clone()) }]
                }
                _ => vec![],
            });
        }
        Edit::SetDescription(_, markup) => told.description = Some(markup.clone()),
        Edit::AddAssignee(..) => add(&mut told.responsible_ids, id),
        Edit::RemoveAssignee(..) => remove(&mut told.responsible_ids, id),
        Edit::AddFolder(..) => add(&mut told.parent_ids, id),
        Edit::RemoveFolder(..) => remove(&mut told.parent_ids, id),
        Edit::AddParent(..) => add(&mut told.super_task_ids, id),
        Edit::RemoveParent(..) => remove(&mut told.super_task_ids, id),
        Edit::MoveNextTo { .. } => told.priority = Some(format!("{second:0>8}")),
        other => panic!("{other:?}"),
    }
}

/// What the user typed or chose, for every task. Places, times and links to Wrike are left out,
/// because Wrike decides them.
fn chosen(run: &Run) -> BTreeMap<TaskId, String> {
    let view = run.world.store.view();
    let mut out = BTreeMap::new();
    for id in (1..60).map(TaskId) {
        let Some(d) = view.detail(id).unwrap() else { continue };
        let t = &d.task;
        let sorted = |mut ids: Vec<i64>| {
            ids.sort_unstable();
            ids
        };
        let comments: BTreeSet<_> = d.comments.iter().map(|c| (c.id, &c.markup)).collect();
        let links: BTreeSet<_> = d.links.iter().map(|(l, _)| (l.id, l.lag)).collect();
        let text = format!(
            "{:?}",
            (
                (&t.title, t.status, t.importance, t.schedule, &t.fields, &d.description),
                sorted(t.assignees.iter().map(|i| i.0).collect()),
                sorted(t.folders.iter().map(|i| i.0).collect()),
                sorted(t.parents.iter().map(|i| i.0).collect()),
                comments,
                links,
            )
        );
        out.insert(id, text);
    }
    out
}

/// Everything the user can get back to after settling: nothing is waiting for ever.
fn drain(run: &mut Run) -> Result<(), TestCaseError> {
    for _ in 0..400 {
        let waiting = run.world.store.view().attention().unwrap();
        if let Some(item) = waiting.first() {
            run.world.store.write(|tx| tx.resolve(item.id, Resolution::Discard)).unwrap();
            continue;
        }
        let under_way = run
            .world
            .unsettled()
            .into_iter()
            .find(|i| matches!(i.state, IntentState::Sending | IntentState::Uncertain));
        if let Some(intent) = under_way {
            run.succeed(&intent);
            continue;
        }
        match run.world.sendable().first() {
            Some(next) => run.world.send(next.id),
            None => break,
        }
    }
    let left = run.world.unsettled();
    prop_assert!(left.is_empty(), "never sent: {left:#?}");
    let intents = run.world.store.view();
    for id in (1..60).map(TaskId) {
        prop_assert_eq!(intents.task(id).unwrap(), intents.server_task(id).unwrap());
    }
    Ok(())
}

fn send_unseen(steps: &[Step]) -> Result<(), TestCaseError> {
    let mut run = Run::new();
    let mut creates: Vec<Intent> = Vec::new();
    for &(kind, a, b, c) in steps {
        match kind % 8 {
            0 => _ = run.user_edit(a, b, c),
            1 | 2 => run.close_edit(a, b, c),
            3 if b.is_multiple_of(2) => _ = run.undo(a),
            _ => {
                let before = chosen(&run);
                let late = creates.get(usize::from(a) % creates.len().max(1)).cloned();
                match late.filter(|_| kind % 8 == 4) {
                    Some(create) => _ = run.arrive_late(&create),
                    // The numbers below 2 would refuse the edit or find a conflict.
                    None => _ = run.send(a, if b % 12 < 2 { b % 12 + 2 } else { b }),
                }
                prop_assert_eq!(&chosen(&run), &before);
                let sent = run.world.unsettled().into_iter().filter(|i| {
                    i.state == IntentState::Sending && matches!(i.edit, Edit::CreateTask(_))
                });
                for create in sent {
                    if creates.iter().all(|c| c.id != create.id) {
                        creates.push(create);
                    }
                }
            }
        }
    }
    let before = chosen(&run);
    drain(&mut run)?;
    prop_assert_eq!(&chosen(&run), &before);
    prop_assert_eq!(run.world.store.verify().unwrap(), Vec::<String>::new());
    Ok(())
}

fn undo_some(steps: &[Step]) -> Result<(), TestCaseError> {
    let mut run = Run::new();
    let id = TaskId(4);
    // Receipt, step and value. The step tells which edit is the older one.
    let mut edits: [Vec<(Receipt, usize, String)>; 2] = Default::default();
    let mut undone = edits.clone();
    let shown = |run: &Run| {
        let task = run.world.see(id).unwrap();
        [task.title, format!("{:?}", task.importance)]
    };
    let start = shown(&run);
    for (step, &(kind, a, b, c)) in steps.iter().enumerate() {
        let field = usize::from(b % 2);
        let made = edits[field].len();
        match kind % 8 {
            0..=3 => {
                let title = ["Task T4", "Oak", "Elm"][usize::from(c) % 3];
                let importance =
                    [Importance::Normal, Importance::High, Importance::Low][usize::from(c) % 3];
                let value = [title.to_owned(), format!("{importance:?}")][field].clone();
                if shown(&run)[field] != value {
                    let edit =
                        [Edit::SetTitle(id, title.into()), Edit::SetImportance(id, importance)]
                            [field]
                            .clone();
                    edits[field].push((run.world.edit(edit), step, value));
                }
            }
            4 | 5 if made > 0 => {
                let (receipt, step, value) = edits[field].remove(usize::from(a) % made);
                undone[field].push((run.world.undo(&receipt), step, value));
            }
            7 => {
                // An edit that is made again below others may go there or on top, so leave those.
                let newest = edits[field].last().map(|edit| edit.1);
                if let Some(at) = undone[field].iter().rposition(|edit| Some(edit.1) > newest) {
                    let (receipt, step, value) = undone[field].remove(at);
                    edits[field].push((run.world.undo(&receipt), step, value));
                }
            }
            _ => _ = run.send(a, if b % 12 < 2 { b % 12 + 2 } else { b }),
        }
        for field in 0..2 {
            let last = edits[field].last().map_or(&start[field], |edit| &edit.2);
            prop_assert_eq!(&shown(&run)[field], last);
        }
    }
    let before = shown(&run);
    drain(&mut run)?;
    prop_assert_eq!(shown(&run), before);
    prop_assert_eq!(run.world.store.verify().unwrap(), Vec::<String>::new());
    Ok(())
}

fn undo_everything_partly_sent(
    steps: &[Step],
    order: Option<u64>,
    redo: bool,
) -> Result<(), TestCaseError> {
    let mut run = Run::new();
    let before = chosen(&run);
    for &(kind, a, b, c) in steps {
        match kind % 2 {
            0 => run.close_edit(a, if order.is_none() { b } else { b % 8 }, c),
            _ => _ = run.send(a, if b % 12 < 2 { b % 12 + 2 } else { b }),
        }
    }
    let mut redone = Vec::new();
    let mut dice = order.unwrap_or(1);
    while !run.receipts.is_empty() {
        dice = dice.rotate_left(7).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let last = run.receipts.len() - 1;
        let next = order.map_or(last, |_| usize::try_from(dice >> 40).unwrap() % (last + 1));
        let receipt = run.receipts.remove(next);
        let undone = match run.world.store.undo(receipt.undo, run.world.now) {
            Ok((undone, _)) => undone,
            // The task went away after this was redone, so there is nothing left to undo.
            Err(StoreError::NotFound) if redone.contains(&receipt.undo) => continue,
            Err(other) => panic!("{other}"),
        };
        if redo && dice.to_le_bytes()[2] < 50 {
            // Redone, unless its task is gone. That has to be undone as well.
            match run.world.store.undo(undone.undo, run.world.now) {
                Ok((again, _)) => {
                    redone.push(again.undo);
                    run.receipts.push(again);
                }
                Err(StoreError::NotFound) => {}
                Err(other) => panic!("{other}"),
            }
        }
        if dice.is_multiple_of(3) {
            run.send(dice.to_le_bytes()[1], 5);
        }
    }
    prop_assert_eq!(&chosen(&run), &before);
    drain(&mut run)?;
    prop_assert_eq!(&chosen(&run), &before);
    prop_assert_eq!(run.world.store.verify().unwrap(), Vec::<String>::new());
    Ok(())
}

/// Found by the property below: High, Normal, High is on its way, then Normal is taken back first.
#[test]
fn undoing_an_older_edit_before_the_one_on_its_way() {
    let steps = [
        (158, 87, 4, 0),
        (0, 1, 2, 0),
        (0, 0, 0, 0),
        (2, 33, 227, 134),
        (32, 66, 211, 103),
        (12, 42, 59, 50),
        (125, 11, 0, 0),
    ];
    for redo in [false, true] {
        undo_everything_partly_sent(&steps, Some(6_257_069_364_786_663_682), redo).unwrap();
    }
}

/// Also found by the property below: undo failed because the task was gone.
#[test]
fn undoing_edits_of_a_new_task_after_its_create() {
    let steps = [
        (2, 0, 72, 2),
        (0, 52, 76, 5),
        (133, 0, 0, 0),
        (12, 0, 0, 0),
        (44, 0, 0, 0),
        (74, 0, 0, 0),
        (162, 0, 0, 0),
        (162, 0, 0, 0),
        (20, 0, 0, 0),
        (72, 43, 36, 104),
        (20, 0, 0, 0),
        (30, 0, 0, 0),
        (20, 0, 0, 0),
        (72, 0, 0, 0),
        (104, 0, 0, 0),
        (2, 0, 0, 0),
    ];
    for redo in [false, true] {
        undo_everything_partly_sent(&steps, Some(11_007_384_062_931_833_952), redo).unwrap();
    }
}

/// Found by `sending_never_changes_what_the_user_sees`: a new parent was lost, because the task was
/// deleted in Wrike first.
#[test]
fn sending_a_new_parent_of_a_task_that_is_deleted_and_restored() {
    let steps = [
        (24, 93, 125, 6),
        (161, 93, 178, 0),
        (91, 115, 47, 0),
        (3, 0, 73, 0),
        (68, 0, 0, 0),
        (161, 114, 9, 0),
        (19, 0, 11, 0),
    ];
    send_unseen(&steps).unwrap();
}

/// Also found by it: the folder came back, because Wrike did not know the new task yet.
#[test]
fn sending_a_new_task_again_that_has_left_its_folder() {
    let steps = [
        (145, 0, 70, 0),
        (123, 0, 0, 0),
        (0, 0, 2, 5),
        (73, 0, 70, 0),
        (27, 95, 7, 0),
        (200, 95, 67, 5),
        (101, 0, 92, 0),
        (85, 0, 124, 0),
    ];
    send_unseen(&steps).unwrap();
}

/// Inputs for which a property about undo failed before. When one fails again, add what it prints
/// to the file.
#[test]
fn undo_still_works_where_it_once_failed() {
    let found = include_str!("undo_failures.txt");
    for line in found.lines().filter(|line| !line.starts_with('#')) {
        let mut words = line.split(' ');
        let (property, order) = (words.next().unwrap(), words.next().unwrap().parse().ok());
        let numbers: Vec<u8> = words.map(|n| n.parse().unwrap()).collect();
        let steps: Vec<Step> = numbers.chunks(4).map(|n| (n[0], n[1], n[2], n[3])).collect();
        let result = match property {
            "some" => undo_some(&steps),
            "all" => undo_everything_partly_sent(&steps, order, true),
            other => panic!("{other}"),
        };
        assert!(result.is_ok(), "{line}\n{result:?}");
    }
}

/// After every step the rows, and what the store says has changed, are right.
fn rows_and_changes_are_right(steps: Vec<Step>) -> Result<(), TestCaseError> {
    let mut run = Run::new();
    let mut before = look(&run.reader);
    for (index, step) in steps.into_iter().enumerate() {
        let changes = run.step(step);
        run.check_changes(&before, changes.as_ref())?;
        run.check_replay()?;
        before = look(&run.reader);
        if index % 8 == 7 {
            prop_assert_eq!(run.world.store.verify().unwrap(), Vec::<String>::new());
        }
    }
    prop_assert_eq!(run.world.store.verify().unwrap(), Vec::<String>::new());

    // The same data after a restart, except that sending edits are now uncertain.
    let dir = run.world.dir.path().join("account");
    let shown = look(&run.reader);
    run.world.store = Store::open(&dir).unwrap();
    prop_assert_eq!(&look(&run.reader), &shown);

    drain(&mut run)?;
    prop_assert_eq!(run.world.store.verify().unwrap(), Vec::<String>::new());
    Ok(())
}

/// Found by it: a new task, deleted in Wrike and brought back, was shown again without a word.
#[test]
fn a_new_task_that_comes_back_is_named() {
    let steps = [
        (96, 0, 33, 1),
        (103, 0, 2, 0),
        (39, 0, 1, 0),
        (21, 166, 223, 0),
        (80, 13, 168, 95),
        (167, 0, 2, 0),
        (39, 0, 1, 0),
    ];
    rows_and_changes_are_right(steps.to_vec()).unwrap();
}

/// `PROPTEST_CASES=5000 ./dev/run cargo nextest run -p store --release` searches longer.
/// Otherwise each property runs for a few seconds.
fn config(cases: u32) -> ProptestConfig {
    let cases = std::env::var("PROPTEST_CASES").ok().and_then(|n| n.parse().ok()).unwrap_or(cases);
    // A seed says nothing once the steps change. The inputs themselves go into a test instead.
    ProptestConfig {
        max_shrink_iters: 4000,
        failure_persistence: None,
        ..ProptestConfig::with_cases(cases)
    }
}

proptest! {
    #![proptest_config(config(48))]

    #[test]
    fn effective_rows_and_change_sets_are_always_right(
        steps in prop::collection::vec(any::<Step>(), 1..60)
    ) {
        rows_and_changes_are_right(steps)?;
    }

}

proptest! {
    #![proptest_config(config(250))]

    /// While nobody else changes anything and Wrike refuses nothing, sending is invisible: not
    /// when it works, not when it is tried again, and not when a request arrives late.
    #[test]
    fn sending_never_changes_what_the_user_sees(
        steps in prop::collection::vec(any::<Step>(), 1..50)
    ) {
        send_unseen(&steps)?;
    }

    /// How far each edit got on its way to Wrike does not matter. Nor does the order, except that
    /// edits of a deleted task cannot be undone before the task is back.
    #[test]
    fn undoing_everything_that_was_partly_sent_leaves_nothing_changed(
        steps in prop::collection::vec(any::<Step>(), 1..30), order in proptest::option::of(any::<u64>())
    ) {
        undo_everything_partly_sent(&steps, order, true)?;
    }

    /// A field shows the last edit that was not undone, however far any of them got.
    #[test]
    fn undoing_some_edits_keeps_the_others(steps in prop::collection::vec(any::<Step>(), 1..30)) {
        undo_some(&steps)?;
    }

    #[test]
    fn undoing_everything_unsent_restores_everything(
        edits in prop::collection::vec((0..19_u8, any::<u8>(), any::<u8>()), 1..12)
    ) {
        let mut run = Run::new();
        let before = look(&run.reader);
        for (b, a, c) in edits {
            run.user_edit(a, b, c);
        }
        let after = look(&run.reader);
        let mut undone = Vec::new();
        while let Some(receipt) = run.receipts.pop() {
            undone.push(run.world.undo(&receipt));
        }
        prop_assert_eq!(&look(&run.reader), &before);
        prop_assert!(run.world.unsettled().is_empty());

        for receipt in undone.into_iter().rev() {
            run.world.undo(&receipt);
        }
        // The redone edits are newer, which shows in their times.
        let shape = |seen: &BTreeMap<TaskId, Seen>| {
            seen.iter().map(|(id, s)| (*id, s.scopes.clone())).collect::<Vec<_>>()
        };
        prop_assert_eq!(shape(&look(&run.reader)), shape(&after));
        prop_assert_eq!(run.world.store.verify().unwrap(), Vec::<String>::new());
    }
}
