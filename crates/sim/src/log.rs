use api::{Id, NetError, Request};
use jiff::Timestamp;
use serde_json::Value;

use crate::Fault;

/// What the fake Wrike was asked and what it did, in order.
///
/// Entries and effects are separate because a request can have no effect (it was refused or got
/// lost), an effect the client was never told about, or one that comes later.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Log {
    entries: Vec<Entry>,
    effects: Vec<Effect>,
}

/// One request, or one action of another user.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// Counts the client's requests from 1. Actions of other users share the number of the
    /// client's last request.
    pub no: u64,
    pub at: Timestamp,
    /// Who did it. The client is always the token's own user.
    pub by: Id,
    pub call: Call,
    pub fault: Option<Fault>,
    /// What the caller was told.
    pub result: Result<(), NetError>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Call {
    /// Sent by the client under test.
    Client(Request),
    /// Another user did something the API can do as well.
    Outside(Request),
    /// Another user did something that is not in [`Request`], described in words.
    OutsideOnly(&'static str),
}

/// One item that changed on the server.
#[derive(Clone, Debug, PartialEq)]
pub struct Effect {
    /// The [`Entry::no`] that caused it.
    pub no: u64,
    /// Whether the client under test caused it.
    pub by_client: bool,
    pub at: Timestamp,
    pub entity: Entity,
    pub id: Id,
    pub what: What,
    /// The fields that changed, by Wrike's names. Leaves out what follows from other changes:
    /// `updatedDate`, `subTaskIds`, `superParentIds`, `dependencyIds` and the attachment count.
    pub changes: Vec<Change>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Entity {
    Task,
    Folder,
    Dependency,
    Comment,
    Attachment,
    Timelog,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum What {
    Created,
    Changed,
    /// Wrike moved the dates because a task before this one moved.
    Rescheduled,
    /// Moved to the recycle bin, or gone if there is none for this entity.
    Deleted,
    Restored,
    /// Gone for good.
    Erased,
}

/// `Null` stands for "no value".
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub field: String,
    pub from: Value,
    pub to: Value,
}

impl Log {
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn effects(&self) -> &[Effect] {
        &self.effects
    }

    /// What one request of the client did.
    pub fn effects_of(&self, no: u64) -> impl Iterator<Item = &Effect> {
        self.effects.iter().filter(move |effect| effect.no == no && effect.by_client)
    }

    /// Every item of this kind that was created, also if it was deleted later.
    pub fn created(&self, entity: Entity) -> Vec<&Id> {
        self.effects
            .iter()
            .filter(|effect| effect.entity == entity && effect.what == What::Created)
            .map(|effect| &effect.id)
            .collect()
    }

    /// Every value that a field of an item was given, oldest first. For example, a title that the
    /// client sent once must be here exactly once.
    pub fn values(&self, id: &Id, field: &str) -> Vec<&Value> {
        self.effects
            .iter()
            .filter(|effect| effect.id == *id)
            .flat_map(|effect| &effect.changes)
            .filter(|change| change.field == field)
            .map(|change| &change.to)
            .collect()
    }

    /// Forget everything, for example after preparing a test.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.effects.clear();
    }

    pub(crate) fn push(&mut self, entry: Entry) {
        self.entries.push(entry);
    }

    pub(crate) fn push_effects(&mut self, effects: Vec<Effect>) {
        self.effects.extend(effects);
    }
}

/// Fields that only mirror another change.
const DERIVED: [&str; 7] = [
    "updatedDate",
    "subTaskIds",
    "superParentIds",
    "dependencyIds",
    "hasAttachments",
    "attachmentCount",
    "childIds",
];

pub(crate) fn changes(before: Option<&Value>, after: Option<&Value>) -> Vec<Change> {
    let empty = serde_json::Map::new();
    let fields = |value: Option<&Value>| value.and_then(Value::as_object).cloned();
    let before = fields(before).unwrap_or_else(|| empty.clone());
    let after = fields(after).unwrap_or(empty);
    let mut names: Vec<&String> = before.keys().chain(after.keys()).collect();
    names.sort();
    names.dedup();
    names
        .into_iter()
        .filter(|name| !DERIVED.contains(&name.as_str()))
        .filter_map(|name| {
            let from = before.get(name).cloned().unwrap_or(Value::Null);
            let to = after.get(name).cloned().unwrap_or(Value::Null);
            (from != to).then(|| Change { field: name.clone(), from, to })
        })
        .collect()
}
