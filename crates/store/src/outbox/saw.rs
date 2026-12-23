//! What the user saw of a task or folder when deleting it.
//!
//! A deletion takes away everything, so it has to be compared with everything about it and not with
//! one value, as other edits are. Of a folder, the title is all that the user sees. What is in it
//! is looked at separately.

use model::{Edit, EditId, TaskId};
use rusqlite::params;

use crate::error::Result;
use crate::intent::{Entity, Entry, Slot, Value, entry};
use crate::outbox::task_value;
use crate::project::PRESENT;
use crate::record::{self, Record, collect, exists, run, value};
use crate::tx::Tx;
use crate::view::View;

type Seen = Vec<(Slot, Value)>;

/// The value of every slot that somebody else can change and that the user can see.
fn everything(record: &Record) -> Seen {
    let task = &record.task;
    let one = [Slot::Title, Slot::Status, Slot::Importance, Slot::Schedule, Slot::Description];
    let slots = one
        .into_iter()
        .chain(task.fields.keys().map(|id| Slot::Field(*id)))
        .chain(task.assignees.iter().map(|id| Slot::Assignee(*id)))
        .chain(task.folders.iter().map(|id| Slot::Folder(*id)))
        .chain(task.parents.iter().map(|id| Slot::Parent(*id)));
    slots.map(|slot| (slot, task_value(slot, Some(record)))).collect()
}

/// What a slot has that a list does not name.
fn nothing(slot: Slot) -> Option<Value> {
    match slot {
        Slot::Field(_) => Some(Value::Field(None)),
        Slot::Assignee(_) | Slot::Folder(_) | Slot::Parent(_) => Some(Value::Member(false)),
        _ => None,
    }
}

impl Tx<'_> {
    /// Notes what the user sees now, for a deletion that is made or confirmed now.
    pub(super) fn note_seen(&mut self, entry: &Entry) -> Result<()> {
        let task = match (&entry.edit, entry.entity) {
            (Edit::DeleteTask(_), Entity::Task(task)) => task,
            (Edit::DeleteFolder(_), Entity::Folder(folder)) => {
                // The folder does not show any more, so this is the title in Wrike. If the user is
                // changing that as well, `now_seen` tells what comes of it.
                let title = self.folder_title(folder)?;
                return self.set_saw(entry.id, &[(Slot::Title, Value::Text(title))]);
            }
            _ => return Ok(()),
        };
        self.settle()?;
        let Some(record) = record::record(self.conn, task.0)? else { return Ok(()) };
        let mut seen = everything(&record);
        // Descriptions are loaded last. One that is not here yet is no change when it comes.
        let told = "SELECT 1 FROM task_base WHERE lid = ?1 AND json ->> 'description' IS NOT NULL";
        if record.description.is_empty() && !exists(self.conn, told, [task.0])? {
            seen.retain(|(slot, _)| *slot != Slot::Description);
        }
        self.set_saw(entry.id, &seen)
    }

    fn set_saw(&self, edit: EditId, seen: &[(Slot, Value)]) -> Result<()> {
        let seen = serde_json::to_string(seen)?;
        run(self.conn, "UPDATE outbox SET saw = ?2 WHERE seq = ?1", params![edit.0, seen])?;
        Ok(())
    }

    /// The user's own edit gave a slot this value, or the user knows about it. For later deletions
    /// of the same thing this is no change by somebody else.
    pub(super) fn now_seen(&self, settled: &Entry, value: &Value) -> Result<()> {
        for (id, mut seen) in self.deletions_after(settled)? {
            let slot = settled.slot;
            seen.retain(|(other, _)| *other != slot);
            seen.push((slot, value.clone()));
            self.set_saw(id, &seen)?;
        }
        Ok(())
    }

    /// The same for the whole task or folder. What Wrike fills in when it makes one, or brings one
    /// back, is no change by somebody else either.
    pub(super) fn now_seen_whole(&mut self, settled: &Entry) -> Result<()> {
        let later = self.deletions_after(settled)?;
        if later.is_empty() {
            return Ok(());
        }
        let Some(now) = self.everything_there(settled.entity)? else { return Ok(()) };
        for (id, _) in later {
            self.set_saw(id, &now)?;
        }
        Ok(())
    }

    /// What Wrike has, as far as we know. `None` if it does not have it.
    fn everything_there(&mut self, entity: Entity) -> Result<Option<Seen>> {
        Ok(match entity {
            Entity::Task(task) => self.base_record(task.0)?.map(|(base, _)| everything(&base)),
            Entity::Folder(folder) => {
                let sql = "SELECT json ->> 'title' FROM folder WHERE lid = ?1";
                let title = value::<Option<String>>(self.conn, sql, [folder.0])?.flatten();
                title.map(|title| vec![(Slot::Title, Value::Text(title))])
            }
            _ => None,
        })
    }

    fn deletions_after(&self, settled: &Entry) -> Result<Vec<(EditId, Seen)>> {
        let (kind, lid) = settled.entity.code();
        let sql = "SELECT seq, saw FROM outbox
                   WHERE entity_kind = ?1 AND entity = ?2 AND slot = 'exists' AND seq > ?3
                     AND saw IS NOT NULL AND state != 5";
        collect(self.conn, sql, [kind, lid, settled.id.0], |row| {
            let seen: String = row.get(1)?;
            Ok((EditId(row.get(0)?), serde_json::from_str(&seen)?))
        })
    }

    pub(crate) fn changes_since_seen(
        &mut self,
        edit: EditId,
    ) -> Result<Option<Vec<(Slot, Value, Value)>>> {
        let entity = entry(self.conn, edit)?.entity;
        let sql = "SELECT saw FROM outbox WHERE seq = ?1";
        let seen = value::<Option<String>>(self.conn, sql, [edit.0])?.flatten();
        let (Some(seen), Some(now)) = (seen, self.everything_there(entity)?) else {
            return Ok(None);
        };
        let seen: Seen = serde_json::from_str(&seen)?;
        let find = |list: &[(Slot, Value)], slot: Slot| {
            let found = list.iter().find(|(other, _)| *other == slot);
            found.map(|(_, value)| value.clone()).or(nothing(slot))
        };
        let mut slots: Vec<Slot> = seen.iter().map(|(slot, _)| *slot).collect();
        slots.extend(now.iter().map(|(slot, _)| *slot));
        let mut changes: Vec<(Slot, Value, Value)> = Vec::new();
        for slot in slots {
            if let (Some(then), Some(now)) = (find(&seen, slot), find(&now, slot))
                && then != now
                && changes.iter().all(|(other, ..)| *other != slot)
                && !self.went_with_parent(slot, &now)?
            {
                changes.push((slot, then, now));
            }
        }
        Ok(Some(changes))
    }

    /// Whether a task is no longer below another one because that one was deleted. The user wants
    /// this one gone as well, so nobody has done anything that they need to know.
    fn went_with_parent(&self, slot: Slot, now: &Value) -> Result<bool> {
        let (Slot::Parent(parent), Value::Member(false)) = (slot, now) else { return Ok(false) };
        let sql = "SELECT state FROM task_base WHERE lid = ?1";
        let state: Option<i64> = value(self.conn, sql, [parent.0])?;
        Ok(state != Some(PRESENT))
    }
}

impl View<'_> {
    /// What is different in Wrike, as far as we know, from what the user saw when deleting a task
    /// or folder: the slot, its value then and its value now. `None` if nobody noted what the user
    /// saw.
    pub fn changes_since_seen(&self, edit: EditId) -> Result<Option<Vec<(Slot, Value, Value)>>> {
        let mut cache = self.lookups()?;
        Tx::new(self.conn, &mut cache, 0).changes_since_seen(edit)
    }

    /// A number for everything about a task in Wrike that the user can see, except its dates. It
    /// stays the same as long as nobody changes any of that. `None` if Wrike has no such task.
    pub fn all_but_dates(&self, task: TaskId) -> Result<Option<u64>> {
        let mut cache = self.lookups()?;
        let Some((base, _)) = Tx::new(self.conn, &mut cache, 0).base_record(task.0)? else {
            return Ok(None);
        };
        let mut seen = everything(&base);
        seen.retain(|(slot, _)| *slot != Slot::Schedule);
        // FNV-1a. The number is kept on disk, so it must not depend on the version of a library.
        let hash = |hash: u64, byte: &u8| (hash ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3);
        Ok(Some(serde_json::to_vec(&seen)?.iter().fold(0xcbf2_9ce4_8422_2325, hash)))
    }
}
