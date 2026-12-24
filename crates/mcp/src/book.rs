//! The agents that the user has added, and what they have changed. Kept with the local data of the
//! account, so that both are gone when the user signs out.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;
use std::fmt::Write;

use jiff::Timestamp;
use model::{BackendError, FolderId, TaskId, UndoToken};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::access::{Access, Kind};

pub(crate) const CLIENTS: &str = "agents/clients";
pub(crate) const CHANGES: &str = "agents/changes";
/// How many changes are listed. Those of the last hour are all kept, because they are counted.
const KEPT: usize = 500;
const HOUR: i64 = 3600;

/// Names one agent for good: a number is never used twice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ClientId(pub u32);

/// A program that the user has added.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Client {
    pub id: ClientId,
    /// The user's name for it.
    pub name: String,
    /// Of the key, which nobody but the agent has.
    pub(crate) hash: String,
    pub access: Access,
    /// It stays in the list, but gets no answers.
    pub is_paused: bool,
    pub added: Timestamp,
    pub last_used: Option<Timestamp>,
    /// When a snapshot was last taken before it changed something.
    #[serde(default)]
    pub(crate) kept: Option<Timestamp>,
}

/// What an agent proves with that it was added. Shown once and then forgotten.
#[derive(Clone, PartialEq, Eq)]
pub struct Key(String);

impl Key {
    pub fn text(&self) -> &str {
        &self.0
    }

    /// From 32 random bytes.
    pub fn from_random(bytes: [u8; 32]) -> Self {
        Self(format!("shrike_{}", hex(&bytes)))
    }

    pub(crate) fn random() -> Result<Self, BackendError> {
        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes).map_err(|error| BackendError::Storage(error.to_string()))?;
        Ok(Self::from_random(bytes))
    }
}

impl fmt::Debug for Key {
    /// It must not end up in a log.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key(…)")
    }
}

pub(crate) fn hash(key: &str) -> String {
    hex(&Sha256::digest(key.as_bytes()))
}

/// Tells one state of a text from another.
pub(crate) fn version(text: &str) -> String {
    let mut hash = hash(text);
    hash.truncate(12);
    hash
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut text, byte| {
        // Writing to a text cannot fail.
        let _written = write!(text, "{byte:02x}");
        text
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ChangeId(pub u64);

/// Something that an agent did with one call.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub id: ChangeId,
    pub client: ClientId,
    /// Of the agent, as it was called then: it can be gone by now.
    pub by: String,
    pub at: Timestamp,
    /// Such as "Set the status of 3 tasks".
    pub label: String,
    /// What it takes to take it back.
    pub(crate) back: BTreeSet<Kind>,
    /// Counts against the limit for an hour.
    pub(crate) size: u32,
    pub(crate) undo: UndoToken,
    pub(crate) created: Vec<TaskId>,
    pub(crate) folders: Vec<FolderId>,
    /// The tasks and folders that it changed, or put something into.
    pub(crate) tasks: Vec<TaskId>,
    pub(crate) into: Vec<FolderId>,
    /// Those of `tasks` that it brought back, so that taking it back deletes them again.
    #[serde(default)]
    pub(crate) restored: Vec<TaskId>,
    #[serde(default)]
    pub(crate) restored_folders: Vec<FolderId>,
    /// With the old titles.
    #[serde(default)]
    pub(crate) renamed_folders: Vec<(FolderId, String)>,
    /// Those of `tasks` that get other dates when it is taken back. Wrike then moves what waits for
    /// them.
    #[serde(default)]
    pub(crate) moved: Vec<TaskId>,
    /// What it deleted, with the titles, so that the agent may restore it.
    pub(crate) deleted: Vec<(TaskId, String)>,
    pub(crate) deleted_folders: Vec<(FolderId, String)>,
    /// The tasks that were deleted or came back with others, because of where they are.
    #[serde(default)]
    pub(crate) went_along: Along,
    /// Stands for where the agent was allowed to change something then; see [`Access::reach`].
    /// With another reach it could take back what it may not touch any more.
    pub(crate) reach: String,
    pub is_taken_back: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Along {
    /// What was below each task that was deleted.
    pub deleted: HashMap<TaskId, HashSet<TaskId>>,
    pub restored: HashSet<TaskId>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Clients {
    last: u32,
    pub list: Vec<Client>,
}

impl Clients {
    pub fn add(&mut self, name: &str, access: Access, key: &Key, at: Timestamp) -> ClientId {
        self.last += 1;
        let id = ClientId(self.last);
        self.list.push(Client {
            id,
            name: name.trim().to_owned(),
            hash: hash(key.text()),
            access,
            is_paused: false,
            added: at,
            last_used: None,
            kept: None,
        });
        id
    }

    pub fn get(&self, id: ClientId) -> Option<&Client> {
        self.list.iter().find(|client| client.id == id)
    }

    pub fn get_mut(&mut self, id: ClientId) -> Option<&mut Client> {
        self.list.iter_mut().find(|client| client.id == id)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Changes {
    last: u64,
    /// Oldest first.
    pub list: Vec<Change>,
}

impl Changes {
    /// Gives the change its number.
    pub fn add(&mut self, mut change: Change) -> ChangeId {
        self.last += 1;
        change.id = ChangeId(self.last);
        let (id, now) = (change.id, change.at);
        self.list.push(change);
        let too_many = self.list.len().saturating_sub(KEPT);
        let mut at = 0;
        self.list.retain(|change| {
            at += 1;
            at > too_many || is_recent(change.at, now)
        });
        id
    }

    pub fn get(&self, id: ChangeId) -> Option<&Change> {
        self.list.iter().find(|change| change.id == id)
    }

    /// How much an agent has changed within the last hour, taken back or not.
    pub fn in_the_last_hour(&self, client: ClientId, now: Timestamp) -> u32 {
        let recent = self.list.iter().filter(|c| c.client == client && is_recent(c.at, now));
        recent.fold(0, |sum, change| sum.saturating_add(change.size))
    }
}

/// A clock that was set back must not lift the limit, so what seems to be yet to come counts.
fn is_recent(at: Timestamp, now: Timestamp) -> bool {
    now.as_second() - at.as_second() < HOUR
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(client: u32, second: i64, size: u32) -> Change {
        Change {
            id: ChangeId(0),
            client: ClientId(client),
            by: "Agent".to_owned(),
            at: Timestamp::from_second(second).unwrap(),
            label: "Change something".to_owned(),
            back: BTreeSet::new(),
            size,
            undo: UndoToken(1),
            created: Vec::new(),
            folders: Vec::new(),
            tasks: Vec::new(),
            into: Vec::new(),
            restored: Vec::new(),
            restored_folders: Vec::new(),
            renamed_folders: Vec::new(),
            moved: Vec::new(),
            deleted: Vec::new(),
            deleted_folders: Vec::new(),
            went_along: Along::default(),
            reach: String::new(),
            is_taken_back: false,
        }
    }

    #[test]
    fn a_long_list_forgets_the_oldest_but_nothing_of_the_last_hour() {
        let mut changes = Changes::default();
        for second in 0..600 {
            changes.add(change(1, second, 1));
        }
        // All of them happened within the hour.
        assert_eq!(changes.list.len(), 600);
        let now = Timestamp::from_second(599).unwrap();
        assert_eq!(changes.in_the_last_hour(ClientId(1), now), 600);
        let last = changes.add(change(2, 10_000, 5));
        assert_eq!(changes.list.len(), KEPT);
        assert_eq!(last, ChangeId(601));
        let later = Timestamp::from_second(10_000).unwrap();
        assert_eq!(changes.in_the_last_hour(ClientId(1), later), 0);
        assert_eq!(changes.in_the_last_hour(ClientId(2), later), 5);
    }

    #[test]
    fn a_key_does_not_show_in_a_log() {
        let key = Key::from_random([7; 32]);
        assert_eq!(key.text().len(), "shrike_".len() + 64);
        assert_eq!(format!("{key:?}"), "Key(…)");
    }
}
