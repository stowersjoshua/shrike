//! Random histories of folders and of what is put into them. This Wrike never lets a folder go that
//! is not empty, so a test fails if the store ever wants that.

use std::collections::BTreeMap;

use api::wire;
use model::{
    Edit, EditBatch, FolderId, Importance, NewFolder, NewTask, Receipt, Resolution, Schedule,
    Scope, TaskId,
};
use proptest::prelude::*;
use serde_json::json;
use store::{Confirmed, Entity, Intent, IntentState, StoreError, Trouble};

use crate::support::{World, at, folder, folders, from, task};

/// What to do, and three numbers to choose with.
type Step = (u8, u8, u8, u8);

struct Run {
    world: World,
    folders: BTreeMap<String, wire::Folder>,
    tasks: BTreeMap<String, wire::Task>,
    clock: i64,
    receipts: Vec<Receipt>,
    /// Creates that left once and were given up.
    lost: Vec<Intent>,
}

/// Title and folders of everything, as the user sees it.
type Shown =
    (BTreeMap<FolderId, (String, Vec<FolderId>)>, BTreeMap<TaskId, (String, Vec<FolderId>)>);

impl Run {
    fn new() -> Self {
        let world = World::with_tasks(3);
        let mut rows: BTreeMap<String, wire::Folder> =
            folders().into_iter().map(|row| (row.id.to_string(), row)).collect();
        for (id, title) in [("HOME", "Home"), ("AWAY", "Away")] {
            rows.get_mut(id).unwrap().title = Some(title.into());
        }
        let tasks = (1..=3).map(|n| format!("T{n}")).map(|id| (id.clone(), task(&id, 10)));
        Self {
            world,
            folders: rows,
            tasks: tasks.collect(),
            clock: 10,
            receipts: Vec::new(),
            lost: Vec::new(),
        }
    }

    fn shown(&self) -> Shown {
        let sorted = |ids: &[FolderId]| {
            let mut ids = ids.to_vec();
            ids.sort();
            ids
        };
        let view = self.world.store.view();
        let catalog = view.catalog().unwrap();
        for (id, folder) in &catalog.folders {
            for child in &folder.children {
                assert!(catalog.folders[child].parents.contains(id), "{child:?} in {id:?}");
            }
        }
        let folders = catalog.folders.iter();
        let folders = folders.map(|(id, f)| (*id, (f.title.clone(), sorted(&f.parents))));
        let tasks = (1..40).map(TaskId).filter_map(|id| view.task(id).unwrap());
        (folders.collect(), tasks.map(|t| (t.id, (t.title, sorted(&t.folders)))).collect())
    }

    /// An edit of the user, or an action of several. What makes no sense is refused.
    fn edit(&mut self, a: u8, b: u8, c: u8) {
        let (known, tasks) = self.shown();
        let pick = |n: u8| *known.keys().nth(usize::from(n) % known.len()).unwrap();
        let (one, other) = (pick(a), pick(c));
        // Once all are deleted, only one that is not there is left.
        let task = tasks.keys().nth(usize::from(a) % tasks.len().max(1));
        let task = task.copied().unwrap_or(TaskId(1));
        let homes = || tasks.get(&task).into_iter().flat_map(|(_, homes)| homes.iter().copied());
        let new =
            |parent| Edit::CreateFolder(NewFolder { title: format!("New {}", c % 3), parent });
        let first = FolderId::in_batch(0);
        let edits = match b % 12 {
            0 | 1 => vec![new(one)],
            2 => vec![new(one), new(first), Self::new_task(FolderId::in_batch(1), c)],
            3 | 4 => {
                let old = homes().map(|old| Edit::RemoveFolder(task, old));
                [new(one), Edit::AddFolder(task, first)].into_iter().chain(old).collect()
            }
            5 | 6 => vec![Edit::RenameFolder(one, format!("Mine {}", c % 3))],
            7 | 8 => vec![Edit::DeleteFolder(one)],
            9 => vec![Self::new_task(one, c)],
            10 => {
                let old = homes().filter(|old| *old != other);
                let old = old.map(|old| Edit::RemoveFolder(task, old));
                [Edit::AddFolder(task, other)].into_iter().chain(old).collect()
            }
            _ => vec![Edit::DeleteTask(task)],
        };
        self.world.now += jiff::SignedDuration::from_secs(1);
        match self.world.store.submit(&EditBatch { label: "Any".into(), edits }, self.world.now) {
            Ok((receipt, _)) => self.receipts.push(receipt),
            Err(StoreError::NotFound | StoreError::Invalid(_)) => {}
            Err(other) => panic!("{other}"),
        }
    }

    fn new_task(folder: FolderId, c: u8) -> Edit {
        Edit::CreateTask(NewTask {
            title: format!("Task {}", c % 3),
            folder: Some(folder),
            parent: None,
            status: None,
            schedule: Schedule::UNSCHEDULED,
            assignees: vec![],
            importance: Importance::Normal,
            description: String::new(),
            place: None,
        })
    }

    /// Undoes or redoes one of the last actions. A folder that is not empty stays.
    fn undo(&mut self, a: u8) {
        let Some(index) = self.receipts.len().checked_sub(1 + usize::from(a % 4)) else { return };
        self.world.now += jiff::SignedDuration::from_secs(1);
        match self.world.store.undo(self.receipts[index].undo, self.world.now) {
            Ok((receipt, _)) => self.receipts.push(receipt),
            Err(StoreError::NotFound | StoreError::Invalid(_)) => {}
            Err(other) => panic!("{other}"),
        }
    }

    /// Wrike changes nothing on a task that is in the recycle bin. If the last undo leaves such
    /// edits, the user hears of that and gives them up.
    fn give_up_the_dead(&mut self) {
        let all = self.world.unsettled();
        for intent in &all {
            let is_moving = |other: &Intent| {
                other.entity == intent.entity
                    && matches!(other.edit, Edit::DeleteTask(_) | Edit::RestoreTask(_))
            };
            let state = self.world.store.view().intent(intent.id).unwrap().state;
            if state != IntentState::Queued || all.iter().any(is_moving) {
                continue;
            }
            let remote = self.world.store.view().remote_id(intent.entity).unwrap();
            let row = remote.and_then(|id| self.tasks.get(id.as_str()));
            let is_dead = row.is_some_and(|row| row.scope == Some(wire::ItemScope::RbTask));
            let is_back = self.world.see(match intent.entity {
                Entity::Task(task) => task,
                _ => continue,
            });
            let edits = [intent.id];
            if is_dead && is_back.is_none() {
                let store = &mut self.world.store;
                store.write(|tx| tx.set_aside(&edits, &Trouble::TaskGone)).unwrap();
                if store.view().intent(intent.id).unwrap().state.needs_attention() {
                    store.write(|tx| tx.resolve(intent.id, Resolution::Discard)).unwrap();
                }
            }
        }
    }

    /// Moves an edit along. With `trouble`, Wrike can refuse it.
    fn send(&mut self, a: u8, b: u8, trouble: bool) {
        let away =
            |intent: &Intent| matches!(intent.state, IntentState::Sending | IntentState::Uncertain);
        let store = &mut self.world.store;
        if let Some(intent) = store.view().unsettled().unwrap().into_iter().find(away) {
            let edits = [intent.id];
            if b.is_multiple_of(4) && intent.state == IntentState::Sending {
                store.write(|tx| tx.mark_uncertain(&edits)).unwrap();
            } else if b.is_multiple_of(4) {
                store.write(|tx| tx.requeue(&edits, None, true)).unwrap();
                self.lost.push(intent);
            } else {
                self.succeed(&intent, false);
            }
            return;
        }
        // The engine sees to it that a task gets its new folder first, and that a folder goes after
        // everything that empties it.
        let all = self.world.unsettled();
        let view = self.world.store.view();
        let is_in = |entity, folder| {
            let home = view.remote_folder(folder).unwrap();
            let remote = view.remote_id(entity).unwrap().map(|id| id.to_string());
            let Some(remote) = remote else { return false };
            let row = self.tasks.get(&remote).map(|row| &row.parent_ids);
            let row = row.or(self.folders.get(&remote).map(|row| &row.parent_ids));
            row.into_iter().flatten().flatten().any(|parent| Some(parent) == home.as_ref())
        };
        let waits = |intent: &Intent| match intent.edit {
            Edit::RemoveFolder(..) => all.iter().any(|other| {
                matches!(other.edit, Edit::AddFolder(..)) && other.entity == intent.entity
            }),
            Edit::DeleteFolder(folder) => all.iter().any(|other| match other.edit {
                Edit::DeleteTask(_) | Edit::DeleteFolder(_) => is_in(other.entity, folder),
                Edit::RemoveFolder(_, place) => place == folder,
                _ => false,
            }),
            _ => false,
        };
        let mut sendable = self.world.sendable();
        sendable.retain(|intent| !waits(intent));
        let Some(intent) = sendable.get(usize::from(a) % sendable.len().max(1)) else { return };
        let edits = [intent.id];
        let refusal = Trouble::Rejected("No.".into());
        self.world
            .store
            .write(|tx| match b % 8 {
                0 if trouble => tx.set_aside(&edits, &refusal),
                _ => tx.mark_sending(&edits),
            })
            .unwrap();
    }

    /// Wrike carries out the edit. The answer comes, or only a list with the mark.
    fn succeed(&mut self, intent: &Intent, is_late: bool) {
        self.clock += 1;
        let now = at(self.clock);
        let view = self.world.store.view();
        let of_folder = |id| view.remote_folder(id).unwrap().unwrap();
        let of = |entity| view.remote_id(entity).unwrap().unwrap().to_string();
        let mark = is_late.then(|| from(json!([{"key": "shrike-mark", "value": intent.mark}])));
        if let Entity::Folder(id) = intent.entity {
            let remote = match &intent.edit {
                Edit::CreateFolder(new) => {
                    let parent = of_folder(new.parent);
                    let id = format!("F{}", self.clock);
                    let mut row = folder(&id, &[parent.as_str()], &[]);
                    row.title = Some(new.title.clone());
                    row.metadata = mark;
                    let children = &mut self.folders.get_mut(parent.as_str()).unwrap().child_ids;
                    children.as_mut().unwrap().push(id.as_str().into());
                    self.folders.insert(id.clone(), row);
                    id
                }
                _ => of(Entity::Folder(id)),
            };
            if matches!(intent.edit, Edit::DeleteFolder(_)) {
                let is_in = |parents: &Option<Vec<api::Id>>| {
                    parents.iter().flatten().any(|parent| parent.as_str() == remote)
                };
                let is_empty = !self.folders.values().any(|row| {
                    row.scope == Some(wire::ItemScope::WsFolder) && is_in(&row.parent_ids)
                }) && !self.tasks.values().any(|row| {
                    row.scope == Some(wire::ItemScope::WsTask) && is_in(&row.parent_ids)
                });
                assert!(is_empty, "{remote} is not empty");
            }
            let row = self.folders.get_mut(&remote).unwrap();
            match &intent.edit {
                Edit::RenameFolder(_, title) => row.title = Some(title.clone()),
                Edit::DeleteFolder(_) => row.scope = Some(wire::ItemScope::RbFolder),
                Edit::RestoreFolder(_) => row.scope = Some(wire::ItemScope::WsFolder),
                _ => {}
            }
            row.updated_date = Some(now);
            let row = row.clone();
            if is_late {
                let asked = self.world.store.next_request();
                self.world.store.write(|tx| tx.apply_folders(&[row], false, asked)).unwrap();
            } else {
                self.world.confirm(intent.id, Confirmed::Folder(&row));
            }
            return;
        }
        let remote = match &intent.edit {
            Edit::CreateTask(new) => {
                let id = format!("T{}", 100 + self.clock);
                let mut row = task(&id, self.clock);
                row.title = Some(new.title.clone());
                row.parent_ids = Some(new.folder.into_iter().map(of_folder).collect());
                row.metadata = mark;
                self.tasks.insert(id.clone(), row);
                id
            }
            _ => of(intent.entity),
        };
        let row = self.tasks.get_mut(&remote).unwrap();
        let parents = row.parent_ids.get_or_insert_default();
        match &intent.edit {
            Edit::AddFolder(_, to) => {
                let to = of_folder(*to);
                if !parents.contains(&to) {
                    parents.push(to);
                }
            }
            Edit::RemoveFolder(_, old) => {
                let old = of_folder(*old);
                parents.retain(|parent| *parent != old);
                assert!(!parents.is_empty(), "{remote} is in no folder any more");
            }
            Edit::DeleteTask(_) => row.scope = Some(wire::ItemScope::RbTask),
            Edit::RestoreTask(_) => row.scope = Some(wire::ItemScope::WsTask),
            Edit::CreateTask(_) => {}
            other => panic!("{other:?}"),
        }
        row.updated_date = Some(now);
        let row = row.clone();
        if is_late {
            self.world.fetch(&row);
        } else {
            self.world.confirm(intent.id, Confirmed::Task(&row));
        }
    }

    /// The first request of a create arrives after all, when it was given up already.
    fn arrive_late(&mut self, a: u8) {
        let Some(sent) = self.lost.get(usize::from(a) % self.lost.len().max(1)).cloned() else {
            return;
        };
        let state = self.world.store.view().intent(sent.id).unwrap().state;
        let creates = matches!(sent.edit, Edit::CreateFolder(_) | Edit::CreateTask(_));
        if creates && state == IntentState::Queued {
            self.succeed(&sent, true);
        }
    }

    /// Whether Wrike refused to delete a task, after the user had deleted the folder around it as
    /// well. The engine then finds that the folder is not empty. Until it has told the user, the
    /// folders above show the task.
    fn is_back_too_late(
        &self,
        task: TaskId,
        folders: &BTreeMap<FolderId, (String, Vec<FolderId>)>,
    ) -> bool {
        let view = self.world.store.view();
        let is_refused =
            view.unsettled().unwrap().iter().any(|intent| {
                intent.edit == Edit::DeleteTask(task) && intent.state.needs_attention()
            });
        let has = |folder: &FolderId| {
            let list = view.tasks(Scope::Folder(*folder)).unwrap();
            list.tasks.iter().any(|shown| shown.id == task)
        };
        is_refused && folders.keys().any(has)
    }

    fn check(&mut self) -> Result<(), TestCaseError> {
        prop_assert_eq!(self.world.store.verify().unwrap(), Vec::<String>::new());
        Ok(())
    }

    /// Sends everything. Afterward Wrike has what the user sees.
    fn drain(&mut self) -> Result<(), TestCaseError> {
        for _ in 0..400 {
            if self.world.unsettled().iter().all(|intent| !intent.state.is_live()) {
                break;
            }
            self.send(0, 1, false);
        }
        let left = self.world.unsettled();
        prop_assert!(left.is_empty(), "never sent: {left:#?}");
        let (folders, tasks) = self.shown();
        let live = self.folders.values();
        let live = live.filter(|row| row.scope != Some(wire::ItemScope::RbFolder));
        prop_assert_eq!(live.count(), folders.len());
        for (id, (title, parents)) in folders {
            let row =
                &self.folders[self.world.store.view().remote_folder(id).unwrap().unwrap().as_str()];
            prop_assert_eq!(row.title.as_ref(), Some(&title));
            let there = row.parent_ids.iter().flatten().filter(|id| id.as_str() != "ROOT");
            let there: Vec<_> = there.map(|id| self.world.folder(id.as_str())).collect();
            prop_assert_eq!(there, parents);
        }
        for (id, (title, parents)) in tasks {
            let remote = self.world.store.view().remote_id(Entity::Task(id)).unwrap().unwrap();
            let row = &self.tasks[remote.as_str()];
            prop_assert_eq!(row.title.as_ref(), Some(&title));
            let there = row.parent_ids.iter().flatten();
            let mut there: Vec<_> = there.map(|id| self.world.folder(id.as_str())).collect();
            there.sort();
            prop_assert_eq!(there, parents);
        }
        self.check()
    }
}

fn send_unseen(steps: &[Step]) -> Result<(), TestCaseError> {
    let mut run = Run::new();
    for &(kind, a, b, c) in steps {
        match kind % 8 {
            0..=2 => run.edit(a, b, c),
            3 => {
                run.undo(a);
                run.give_up_the_dead();
            }
            _ => {
                let before = run.shown();
                if kind % 8 == 4 {
                    run.arrive_late(a)
                } else {
                    run.send(a, b, false)
                }
                prop_assert_eq!(run.shown(), before);
            }
        }
    }
    let before = run.shown();
    run.drain()?;
    prop_assert_eq!(run.shown(), before);
    Ok(())
}

fn undo_everything(steps: &[Step]) -> Result<(), TestCaseError> {
    let mut run = Run::new();
    let before = run.shown();
    for &(kind, a, b, c) in steps {
        if kind % 2 == 0 { run.edit(a, b, c) } else { run.send(a, b, false) }
    }
    let after = run.shown();
    let mut undone = Vec::new();
    while let Some(receipt) = run.receipts.pop() {
        undone.push(run.world.undo(&receipt));
        let (kind, a, b, _) = steps[undone.len() % steps.len()];
        if kind % 3 == 0 {
            run.send(a, b, false);
        }
    }
    prop_assert_eq!(run.shown(), before.clone());
    let mut again = Vec::new();
    for receipt in undone.into_iter().rev() {
        again.push(run.world.undo(&receipt));
    }
    // If a create was given up and sent again, a new name that traveled with it and was undone in
    // between does not come back with a redo. That is the same for tasks.
    let names = |shown: Shown| {
        let blank = |(id, (title, homes)): (_, (String, _))| {
            (id, (if run.lost.is_empty() { title } else { String::new() }, homes))
        };
        let folders: BTreeMap<_, _> = shown.0.into_iter().map(blank).collect();
        (folders, shown.1)
    };
    prop_assert_eq!(names(run.shown()), names(after));
    while let Some(receipt) = again.pop() {
        run.world.undo(&receipt);
    }
    prop_assert_eq!(run.shown(), before);
    run.drain()
}

/// Wrike refuses some of it, and the user decides.
fn anything(steps: &[Step]) -> Result<(), TestCaseError> {
    let mut run = Run::new();
    for &(kind, a, b, c) in steps {
        match kind % 8 {
            0..=2 => run.edit(a, b, c),
            3 => run.undo(a),
            4 => run.arrive_late(a),
            5 => {
                let waiting = run.world.store.view().attention().unwrap();
                let Some(item) = waiting.get(usize::from(a) % waiting.len().max(1)) else {
                    continue;
                };
                let how = [Resolution::UseMine, Resolution::Discard][usize::from(b % 2)];
                let before = run.shown();
                match run.world.store.write(|tx| tx.resolve(item.id, how)) {
                    Ok(_) => {}
                    Err(StoreError::Invalid(_)) => prop_assert_eq!(run.shown(), before),
                    Err(other) => panic!("{other}"),
                }
            }
            _ => run.send(a, b, true),
        }
        // Whatever happened, no task is left in no folder.
        let (folders, tasks) = run.shown();
        for (id, (_, parents)) in tasks {
            let is_somewhere = parents.iter().any(|parent| folders.contains_key(parent));
            let is_found = || is_somewhere || run.is_back_too_late(id, &folders);
            prop_assert!(is_found(), "{id:?} is only in {parents:?}");
        }
        run.check()?;
    }
    run.world = run.world.reopen();
    run.check()
}

/// `PROPTEST_CASES` as for the other properties.
fn config(cases: u32) -> ProptestConfig {
    let cases = std::env::var("PROPTEST_CASES").ok().and_then(|n| n.parse().ok()).unwrap_or(cases);
    ProptestConfig {
        max_shrink_iters: 1500,
        failure_persistence: None,
        ..ProptestConfig::with_cases(cases)
    }
}

proptest! {
    #![proptest_config(config(150))]

    #[test]
    fn sending_folders_never_changes_what_the_user_sees(
        steps in prop::collection::vec(any::<Step>(), 1..40)
    ) {
        send_unseen(&steps)?;
    }

    /// From the last to the first, however far each got.
    #[test]
    fn undoing_everything_with_folders_leaves_nothing_changed(
        steps in prop::collection::vec(any::<Step>(), 1..30)
    ) {
        undo_everything(&steps)?;
    }

    #[test]
    fn no_history_of_folders_loses_a_task(steps in prop::collection::vec(any::<Step>(), 1..40)) {
        anything(&steps)?;
    }
}
