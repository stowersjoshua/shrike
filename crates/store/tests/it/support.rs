//! An invented account in a temporary directory, and short ways to build Wrike's answers.

use api::{Id, wire};
use jiff::civil::{DateTime, date};
use jiff::{SignedDuration, Timestamp};
use model::{
    ContactId, Edit, EditBatch, EditId, FieldId, FolderId, Receipt, StatusId, Task, TaskId,
};
use serde_json::json;
use store::{ChangeSet, Confirmed, Intent, Store, StoreError};
use tempfile::TempDir;

pub struct World {
    pub dir: TempDir,
    pub store: Store,
    pub now: Timestamp,
}

pub fn at(second: i64) -> Timestamp {
    Timestamp::from_second(1_772_438_400 + second).unwrap()
}

pub fn day(month: i8, day: i8) -> DateTime {
    date(2026, month, day).at(9, 0, 0, 0)
}

pub fn from<T: serde::de::DeserializeOwned>(json: serde_json::Value) -> T {
    serde_json::from_value(json).unwrap()
}

/// A task as a full answer shows it. Change what a test needs.
pub fn task(id: &str, second: i64) -> wire::Task {
    from(json!({
        "id": id, "title": format!("Task {id}"), "status": "Active", "customStatusId": "NEW",
        "importance": "Normal", "createdDate": at(0).to_string(),
        "updatedDate": at(second).to_string(), "dates": {"type": "Backlog"}, "scope": "WsTask",
        "permalink": format!("https://example.com/{id}"),
        "priority": format!("{:0>8}", id.trim_start_matches(|c: char| !c.is_ascii_digit())),
        "description": "", "parentIds": ["YARD"], "superTaskIds": [], "authorIds": ["ADA"],
        "responsibleIds": [], "followerIds": [], "attachmentCount": 0, "recurrent": false,
        "customFields": [], "dependencyIds": [],
    }))
}

pub fn planned(from: DateTime, to: DateTime) -> wire::TaskDates {
    wire::TaskDates {
        kind: Some(wire::DatesType::Planned),
        start: Some(from),
        due: Some(to),
        duration: Some(960),
        work_on_weekends: None,
    }
}

pub fn link(id: &str, from: &str, to: &str) -> wire::Dependency {
    wire::Dependency {
        id: id.into(),
        predecessor_id: Some(from.into()),
        successor_id: Some(to.into()),
        relation_type: Some(wire::RelationType::FinishToStart),
        lag_time: Some(0),
    }
}

pub fn comment(id: &str, task: &str, text: &str, second: i64) -> wire::Comment {
    wire::Comment {
        id: id.into(),
        author_id: Some("BEN".into()),
        text: Some(text.into()),
        created_date: Some(at(second)),
        task_id: Some(task.into()),
        ..Default::default()
    }
}

pub fn folder(id: &str, parents: &[&str], children: &[&str]) -> wire::Folder {
    from(json!({
        "id": id, "title": format!("Folder {id}"), "scope": "WsFolder",
        "parentIds": parents, "childIds": children,
    }))
}

/// HOME is a space with YARD, which contains SHED, and with ATTIC. AWAY is another space.
pub fn folders() -> Vec<wire::Folder> {
    vec![
        folder("HOME", &["ROOT"], &["YARD", "ATTIC"]),
        folder("YARD", &["HOME"], &["SHED"]),
        folder("SHED", &["YARD"], &[]),
        folder("ATTIC", &["HOME"], &[]),
        folder("AWAY", &["ROOT"], &[]),
    ]
}

impl World {
    /// The reference data, without tasks.
    pub fn new() -> Self {
        Self::new_in(std::env::temp_dir())
    }

    pub fn new_in(place: impl AsRef<std::path::Path>) -> Self {
        let dir = tempfile::tempdir_in(place).unwrap();
        let mut store = Store::open(&dir.path().join("account")).unwrap();
        let asked = store.next_request();
        store
            .write(|tx| {
                tx.apply_account(&from(json!({"id": "ACC", "rootFolderId": "ROOT"})))?;
                tx.apply_colors(&[from(json!({"name": "Blue", "hex": "#2266ee"}))])?;
                tx.apply_contacts(&[
                    from(json!({"id": "ADA", "firstName": "Ada", "lastName": "Oak", "me": true})),
                    from(json!({"id": "BEN", "firstName": "Ben", "lastName": "Elm"})),
                    from(json!({"id": "CAT", "firstName": "Cat", "lastName": "Ash"})),
                ])?;
                tx.apply_workflows(&[from(
                    json!({"id": "FLOW", "name": "Work", "customStatuses": [
                        {"id": "NEW", "name": "New", "group": "Active", "color": "Blue"},
                        {"id": "BUSY", "name": "Busy", "group": "Active"},
                        {"id": "DONE", "name": "Done", "group": "Completed"},
                    ]}),
                )])?;
                tx.apply_fields(&[
                    from(json!({"id": "SIZE", "title": "Size", "type": "Numeric"})),
                    from(json!({"id": "NOTE", "title": "Note", "type": "Text"})),
                    from(json!({"id": "WOOD", "title": "Wood", "type": "Multiple",
                        "settings": {"options": [{"value": "Oak", "color": "Blue"}]}})),
                    from(json!({"id": "SUM", "title": "Sum", "type": "CalculatedNumeric"})),
                ])?;
                tx.apply_spaces(&[
                    from(json!({"id": "HOME", "title": "Home",
                        "defaultTaskWorkflowId": "FLOW"})),
                    from(json!({"id": "AWAY", "title": "Away"})),
                ])?;
                tx.apply_folders(&folders(), true, asked)
            })
            .unwrap();
        Self { dir, store, now: at(1000) }
    }

    /// With tasks T1 to T`n` in YARD.
    pub fn with_tasks(n: usize) -> Self {
        let mut world = Self::new();
        for i in 1..=n {
            world.fetch(&task(&format!("T{i}"), 10));
        }
        world
    }

    /// Takes in a task as the answer to a new request.
    pub fn fetch(&mut self, task: &wire::Task) -> ChangeSet {
        let asked = self.store.next_request();
        self.store.write(|tx| tx.apply_task(task, asked)).unwrap().1
    }

    pub fn reopen(self) -> Self {
        let Self { dir, store, now } = self;
        drop(store);
        let store = Store::open(&dir.path().join("account")).unwrap();
        Self { dir, store, now }
    }

    pub fn id(&self, remote: &str) -> TaskId {
        self.store.view().task_by_remote(&Id::from(remote)).unwrap().unwrap()
    }

    pub fn folder(&self, remote: &str) -> FolderId {
        self.store.view().folder_by_remote(&Id::from(remote)).unwrap().unwrap()
    }

    pub fn person(&self, name: &str) -> ContactId {
        let catalog = self.store.view().catalog().unwrap();
        catalog.contacts.values().find(|c| c.name.starts_with(name)).unwrap().id
    }

    pub fn status(&self, name: &str) -> StatusId {
        let catalog = self.store.view().catalog().unwrap();
        catalog.statuses.values().find(|s| s.name == name).unwrap().id
    }

    pub fn field(&self, title: &str) -> FieldId {
        let catalog = self.store.view().catalog().unwrap();
        catalog.fields.values().find(|f| f.title == title).unwrap().id
    }

    pub fn show(&self, remote: &str) -> Task {
        self.see(self.id(remote)).unwrap()
    }

    pub fn see(&self, id: TaskId) -> Option<Task> {
        self.store.view().task(id).unwrap()
    }

    pub fn title(&self, remote: &str) -> String {
        self.show(remote).title
    }

    pub fn try_edit(&mut self, edit: Edit) -> Result<(Receipt, ChangeSet), StoreError> {
        self.now += SignedDuration::from_secs(1);
        self.store.submit(&EditBatch::one("Test", edit), self.now)
    }

    pub fn edit(&mut self, edit: Edit) -> Receipt {
        self.try_edit(edit).unwrap().0
    }

    pub fn rename(&mut self, remote: &str, title: &str) -> Receipt {
        self.edit(Edit::SetTitle(self.id(remote), title.into()))
    }

    pub fn undo(&mut self, receipt: &Receipt) -> Receipt {
        self.now += SignedDuration::from_secs(1);
        self.store.undo(receipt.undo, self.now).unwrap().0
    }

    pub fn unsettled(&self) -> Vec<Intent> {
        self.store.view().unsettled().unwrap()
    }

    /// The only unsettled edit.
    pub fn only(&self) -> Intent {
        let mut all = self.unsettled();
        assert_eq!(all.len(), 1, "{all:#?}");
        all.remove(0)
    }

    pub fn sendable(&self) -> Vec<Intent> {
        self.store.view().sendable(self.now).unwrap()
    }

    pub fn send(&mut self, id: EditId) {
        self.store.write(|tx| tx.mark_sending(&[id])).unwrap();
    }

    pub fn confirm(&mut self, id: EditId, confirmed: Confirmed) -> ChangeSet {
        self.store.write(|tx| tx.acknowledge(&[id], &confirmed, None)).unwrap().1
    }

    /// Sends the only edit and confirms it with this answer.
    pub fn push_task(&mut self, answer: &wire::Task) {
        let id = self.only().id;
        self.send(id);
        self.confirm(id, Confirmed::Task(answer));
    }

    #[track_caller]
    pub fn check(&mut self) {
        assert_eq!(self.store.verify().unwrap(), Vec::<String>::new());
    }
}
