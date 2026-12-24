//! The user and a colleague make, rename, delete and restore folders and move things into them.

use api::{Id, Request};
use model::{
    AttentionItem, Edit, FolderId, NewFolder, NewTask, Resolution, Schedule, Scope, TaskId,
};
use sim::{Call, Effect, Entity, Rng, What};
use store::{Intent, IntentState};

use crate::record::every_task;
use crate::scenario::Scenario;

/// Between the last look and the write there is always a short time.
const GAP: i64 = 15;

impl Scenario {
    /// Lets both work on folders as well, with random numbers of their own, so that all else stays
    /// as it is without them.
    pub fn with_folders(mut self, seed: u64) -> Self {
        self.folder_rng = Some(Rng::stream(seed, 5));
        self
    }

    /// Something with folders, now and then.
    pub fn act_on_folders(&mut self) {
        let Some(mut rng) = self.folder_rng.take() else { return };
        if rng.chance(0.4) {
            if rng.chance(0.65) {
                self.edit_folders(&mut rng);
            } else {
                // What is refused is no change.
                let _ = self.colleague_on_folders(&mut rng);
            }
            self.run.pass([0, 0, 1, 4, 30, 200][rng.below(6)]);
        }
        self.folder_rng = Some(rng);
    }

    /// Folders that the user sees, without spaces, and those of them with nothing in them.
    fn shown_folders(&self) -> (Vec<FolderId>, Vec<FolderId>) {
        let view = self.run.view();
        let catalog = view.catalog().unwrap();
        let mut all: Vec<FolderId> = catalog.folders.keys().copied().collect();
        all.retain(|id| !catalog.spaces.contains(id));
        all.sort();
        let is_empty = |id: &FolderId| {
            catalog.folders[id].children.is_empty()
                && view.tasks(Scope::Folder(*id)).unwrap().tasks.is_empty()
        };
        let empty = all.iter().copied().filter(is_empty).collect();
        (all, empty)
    }

    fn edit_folders(&mut self, rng: &mut Rng) {
        let (all, empty) = self.shown_folders();
        let any = rng.pick(&all).copied();
        let catalog = self.run.view().catalog().unwrap();
        let parent = if rng.chance(0.3) { rng.pick(&catalog.spaces).copied() } else { any };
        let (Some(parent), Some(any)) = (parent, any.or(parent)) else { return };
        self.typed.count += 1;
        let title = format!("User's folder {}", self.typed.count);
        let new = |parent, title: String| Edit::CreateFolder(NewFolder { title, parent });
        let task_in = |folder, title: String| {
            Edit::CreateTask(NewTask {
                title,
                folder: Some(folder),
                parent: None,
                status: None,
                schedule: Schedule::UNSCHEDULED,
                assignees: vec![],
                importance: model::Importance::Normal,
                description: String::new(),
                place: None,
            })
        };
        let edits = match rng.below(100) {
            0..25 => vec![new(parent, title)],
            25..35 => {
                let (first, second) = (FolderId::in_batch(0), FolderId::in_batch(1));
                let inner = format!("{title}, inner");
                let task = format!("Task {}, inner", self.typed.count);
                vec![new(parent, title), new(first, inner), task_in(second, task)]
            }
            // Move to New Folder.
            35..50 => {
                let tasks = every_task(&self.run);
                let mut edits = vec![new(parent, title)];
                for _ in 0..1 + rng.below(3) {
                    let Some(task) = rng.pick(&tasks) else { break };
                    if edits.iter().any(|edit| edit.task() == Some(task.id)) {
                        continue;
                    }
                    edits.extend(task.folders.iter().map(|old| Edit::RemoveFolder(task.id, *old)));
                    edits.push(Edit::AddFolder(task.id, FolderId::in_batch(0)));
                }
                edits
            }
            50..58 => vec![task_in(any, format!("Task {}", self.typed.count))],
            58..72 => {
                let shown = catalog.folders[&any].title.clone();
                self.typed.titles.insert(title.clone(), shown);
                vec![Edit::RenameFolder(any, title)]
            }
            72..92 => vec![Edit::DeleteFolder(rng.pick(&empty).copied().unwrap_or(any))],
            // Empties a folder and deletes it.
            _ => {
                let inside = self.run.view().tasks(Scope::Folder(any)).unwrap().tasks;
                let direct = inside.iter().filter(|task| task.folders.contains(&any));
                let mut edits: Vec<Edit> = Vec::new();
                for task in direct {
                    if rng.chance(0.5) && parent != any {
                        edits.push(Edit::AddFolder(task.id, parent));
                        edits.push(Edit::RemoveFolder(task.id, any));
                    } else {
                        edits.push(Edit::DeleteTask(task.id));
                    }
                }
                edits.push(Edit::DeleteFolder(any));
                edits
            }
        };
        // An edit that makes no sense is refused at once, and the user knows.
        if let Ok(receipt) = self.as_user(|own| own.run.try_submit_all(edits)) {
            self.typed.undo.push(receipt.undo);
            if rng.chance(0.25) {
                self.run.pass([0, 1, 3, 20, 120][rng.below(5)]);
                self.undo();
            }
        }
    }

    /// A new folder that Wrike refused is not given up while something is in it. So the user puts
    /// that somewhere else, or deletes it, and then it has to work.
    pub fn empty_and_discard(&mut self, item: &AttentionItem) {
        let is_waiting = |own: &Self| own.run.attention().iter().any(|other| other.id == item.id);
        if self.run.is_fragile || !is_waiting(self) {
            return;
        }
        let store::Entity::Folder(folder) = self.run.view().intent(item.id).unwrap().entity else {
            panic!("the user cannot get rid of {item:#?}");
        };
        self.empty(folder);
        let is_done = self.run.resolve(item.id, Resolution::Discard);
        assert!(is_done || !is_waiting(self), "an empty folder is not given up: {item:#?}");
    }

    fn empty(&mut self, folder: FolderId) {
        let catalog = self.run.view().catalog().unwrap();
        for child in &catalog.folders[&folder].children {
            self.empty(*child);
            self.run.try_submit(Edit::DeleteFolder(*child)).unwrap();
        }
        for task in self.run.view().tasks(Scope::Folder(folder)).unwrap().tasks {
            // Deleting a task before it can have taken this one along.
            let is_there = self.run.view().task(task.id).unwrap().is_some();
            if !is_there || !task.folders.contains(&folder) {
                continue;
            }
            // Not drawn, because this can happen where nothing with folders is drawn.
            let edits = match catalog.spaces.first() {
                Some(space) if task.id.0 % 3 != 0 => {
                    vec![Edit::AddFolder(task.id, *space), Edit::RemoveFolder(task.id, folder)]
                }
                _ => vec![Edit::DeleteTask(task.id)],
            };
            self.run.try_submit_all(edits).unwrap();
        }
    }

    /// Mostly with the folders that the user has just worked with.
    fn colleague_on_folders(&mut self, rng: &mut Rng) -> Result<(), api::NetError> {
        let mut recent: Vec<Id> = Vec::new();
        for intent in self.run.edits().iter().rev().take(20) {
            for name in intent.names.iter().filter(|name| matches!(name, store::Entity::Folder(_)))
            {
                recent.extend(self.run.view().remote_id(*name).unwrap());
            }
        }
        let world = self.run.sim.world();
        let (mut live, mut deleted) = (Vec::new(), Vec::new());
        for folder in world.folders() {
            match folder.scope {
                Some(api::wire::ItemScope::WsFolder) if folder.space != Some(true) => {
                    live.push(folder.id);
                }
                Some(api::wire::ItemScope::RbFolder) => deleted.push(folder.id),
                _ => {}
            }
        }
        recent.retain(|id| live.contains(id));
        let from = if rng.chance(0.7) && !recent.is_empty() { &recent } else { &live };
        let Some(folder) = rng.pick(from).cloned() else { return Ok(()) };
        let tasks: Vec<Id> = world.tasks().into_iter().map(|task| task.id).collect();
        let word = format!("Theirs {}", rng.below(100_000));
        let mut outside = self.run.sim.outside();
        match rng.below(100) {
            0..30 => outside.create_task(&folder, &word).map(drop),
            30..42 => outside.create_folder(&folder, &word).map(drop),
            42..57 => outside.rename_folder(&folder, &word),
            57..67 => outside.delete_folder(&folder),
            67..79 => rng.pick(&deleted).map_or(Ok(()), |id| outside.restore_folder(id)),
            79..86 => {
                let to = rng.pick(&live).cloned().unwrap_or_else(|| folder.clone());
                outside.move_folder(&folder, &to)
            }
            _ => rng.pick(&tasks).map_or(Ok(()), |task| outside.move_task(task, &folder)),
        }
    }

    /// What has to be true of folders in the end.
    pub fn check_folders(&self) {
        self.check_nothing_went_along();
        let edits = self.run.edits();
        for intent in edits.iter().filter(|intent| intent.state == IntentState::Acknowledged) {
            self.check_folder_edit(intent);
        }
        self.check_always_in_a_folder(&edits);
    }

    /// What the user did with a folder and what counts as sent has arrived.
    fn check_folder_edit(&self, intent: &Intent) {
        let view = self.run.view();
        let log = self.run.sim.log();
        let remote = |folder| view.remote_folder(folder).unwrap().unwrap();
        let happened = |folder, what| {
            let id = remote(folder);
            log.effects().iter().any(|effect| effect.id == id && effect.what == what)
        };
        let is_there = match (&intent.edit, intent.entity) {
            (Edit::CreateFolder(_), store::Entity::Folder(folder)) => {
                happened(folder, What::Created)
            }
            (Edit::RenameFolder(folder, title), _) => {
                // A title that came back was there before. Wrike has no commas in it.
                let there = title.replace(',', " ");
                !title.starts_with("User's folder")
                    || log
                        .values(&remote(*folder), "title")
                        .iter()
                        .any(|to| to.as_str() == Some(&there))
            }
            (Edit::DeleteFolder(folder), _) => happened(*folder, What::Deleted),
            // If a question kept the deletion back, the folder has always been there.
            (Edit::RestoreFolder(folder), _) => {
                happened(*folder, What::Restored) || !happened(*folder, What::Deleted)
            }
            _ => true,
        };
        assert!(is_there, "never arrived: {intent:#?}");
    }

    fn entry(&self, no: u64) -> Option<(&Request, jiff::Timestamp)> {
        self.run.sim.log().entries().iter().find_map(|entry| match &entry.call {
            Call::Client(request) if entry.no == no => Some((request, entry.at)),
            _ => None,
        })
    }

    /// The folders of a task, or the parents of a folder, as this effect left them.
    fn homes(effect: &Effect) -> Option<Vec<String>> {
        let change = effect.changes.iter().find(|change| change.field == "parentIds")?;
        Some(serde_json::from_value(change.to.clone()).unwrap_or_default())
    }

    /// Wrike deletes a folder with everything in it. So nothing may be in one that we delete, but
    /// for what somebody has put there after the last look, or so shortly before that Wrike did
    /// not show it yet.
    fn check_nothing_went_along(&self) {
        let effects = self.run.sim.log().effects();
        for (at, top) in effects.iter().enumerate() {
            let is_ours =
                top.by_client && (top.entity, top.what) == (Entity::Folder, What::Deleted);
            let Some((request, left)) = self.entry(top.no).filter(|_| is_ours) else { continue };
            if !matches!(request, Request::DeleteFolder { id } if *id == top.id) {
                continue;
            }
            let lost: Vec<&Effect> = effects
                .iter()
                .filter(|other| {
                    other.by_client
                        && other.no == top.no
                        && other.what == What::Deleted
                        && matches!(other.entity, Entity::Task | Entity::Folder)
                        && other.id != top.id
                })
                .collect();
            let mut late = 0;
            for item in &lost {
                let before = effects[..at].iter().rev().filter(|other| other.id == item.id);
                let came = before.filter(|other| other.no != top.no || !other.by_client).find_map(
                    |other| {
                        let homes = Self::homes(other)?;
                        Some((other.at, homes.iter().any(|home| home == top.id.as_str())))
                    },
                );
                let Some((came, true)) = came else { continue };
                let age = left.as_second() - came.as_second();
                assert!(
                    age <= GAP + self.list_lag,
                    "{:?} was in {:?} for {age} seconds and went along with it",
                    item.id,
                    top.id
                );
                late += 1;
            }
            assert!(lost.is_empty() || late > 0, "{lost:#?} went along with {:?}", top.id);
        }
    }

    /// A task that moves is not taken out of the old folder before it is in the new one.
    fn check_always_in_a_folder(&self, edits: &[Intent]) {
        let view = self.run.view();
        let effects = self.run.sim.log().effects();
        for (at, effect) in effects.iter().enumerate() {
            if !effect.by_client || effect.entity != Entity::Task {
                continue;
            }
            let Some((Request::UpdateTask { id, change }, _)) = self.entry(effect.no) else {
                continue;
            };
            if *id != effect.id {
                // It is about a task above this one.
                continue;
            }
            let Some(task) = view.task_by_remote(&effect.id).unwrap() else { continue };
            if change.remove_parents.is_empty() || !change.add_parents.is_empty() {
                continue;
            }
            let was_taken = |edit: &Edit| match edit {
                Edit::RemoveFolder(id, folder) if *id == task => {
                    let remote = view.remote_folder(*folder).unwrap();
                    remote.is_some_and(|remote| change.remove_parents.contains(&remote))
                }
                _ => false,
            };
            let taken = edits.iter().filter(|edit| was_taken(&edit.edit)).collect::<Vec<_>>();
            // With several edits like that, nobody can tell which one it was.
            let [taken] = taken[..] else { continue };
            for add in edits.iter().filter(|add| add.action == taken.action) {
                let Some(folder) = added_to(&add.edit, task) else { continue };
                if add.state != IntentState::Acknowledged {
                    continue;
                }
                let remote = view.remote_folder(folder).unwrap().unwrap();
                let was_there =
                    effects[..=at].iter().filter(|other| other.id == effect.id).any(|other| {
                        let homes = Self::homes(other).unwrap_or_default();
                        homes.iter().any(|home| home == remote.as_str())
                    });
                assert!(was_there, "{:?} left before it arrived: {add:#?}", effect.id);
            }
        }
    }
}

fn added_to(edit: &Edit, task: TaskId) -> Option<FolderId> {
    match edit {
        Edit::AddFolder(id, folder) if *id == task => Some(*folder),
        _ => None,
    }
}
