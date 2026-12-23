//! What the engine remembers between runs. It is stored in the same transaction as the rows it
//! stands for, so a crash at any point only repeats work.

use std::collections::{BTreeMap, BTreeSet};

use api::Id;
use jiff::Timestamp;
use model::{CommentId, EditId, Schedule, TaskId};
use serde::{Deserialize, Serialize};
use store::{StoreError, Tx, View};

use crate::Engine;
use crate::job::What;
use crate::watch::{Pull, Rest, Watched};

const MARKS: &str = "sync";
const NOTES: &str = "sync-edits";

/// How far the engine has read.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Marks {
    pub recycle_bin: Option<Id>,
    pub first: Descent,
    pub texts: Descent,
    /// The newest change that was seen in each list. Wrike's time, never ours.
    pub changes: Option<Timestamp>,
    pub bin: Option<Timestamp>,
    pub folders: Option<Timestamp>,
    pub comments: Option<Timestamp>,
    /// The newest comment of the last week. Wrike's clock has reached this time.
    pub newest_comment: Option<Timestamp>,
    pub times: Vec<(What, Timestamp)>,
    /// What has to be done again earlier than usual: this long after it was last done, in
    /// milliseconds.
    pub wishes: Vec<(What, i64)>,
    /// When the ids of a folder were last compared.
    pub scans: BTreeMap<Id, Timestamp>,
    /// Folders that appeared and whose tasks may have come along unnoticed.
    pub new_folders: BTreeSet<Id>,
    /// Spaces that the user took back and that are still being loaded.
    pub taken_back: BTreeSet<Id>,
    /// The reference data was read once, except for what Wrike does not answer about.
    pub named: bool,
    /// The same, and nothing is missing that a sync cannot be called complete without.
    pub known: bool,
    /// Spaces that the user does not want.
    pub left_out: BTreeSet<Id>,
    /// Tasks to read by id, because something about them is doubtful.
    pub probe: BTreeSet<Id>,
    /// Tasks in no folder that we know, which only a scan of the root folder reaches.
    pub loose: BTreeSet<Id>,
    /// The comments of a task came with replies among them. Until that was seen, replies are
    /// asked for.
    pub replies_along: bool,
    /// Comments whose replies were never asked for, by task.
    pub threads: BTreeMap<TaskId, BTreeSet<CommentId>>,
    pub last_success: Option<Timestamp>,
}

/// A walk through all tasks from the newest change to the oldest.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Descent {
    /// Everything changed at this time or later was read.
    pub until: Option<Timestamp>,
    pub count: u32,
    pub done: bool,
}

/// What has to be known about edits to judge them after a restart.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Notes {
    /// For comments and files: the ids of those that looked the same before the first attempt.
    pub before: BTreeMap<EditId, Vec<Id>>,
    /// Comments and files that certainly belong to an edit which is settled.
    pub ours: BTreeSet<Id>,
    pub moves: Vec<Move>,
    /// Dates that Wrike gave to a task because the user moved an earlier one. An edit that was
    /// made on top of the old dates does not conflict with them.
    pub moved: BTreeMap<EditId, Schedule>,
    /// Edits that left, and when the task was last changed before that. If that is still so, the
    /// edit did not arrive. New tasks are here as well, without a time.
    pub sent: BTreeMap<EditId, Option<Timestamp>>,
    /// Dates that Wrike made of those that the user asked for, where it had to correct them.
    pub given: BTreeMap<EditId, Schedule>,
    /// Tasks that edits can have moved, until it is clear that they are where the user put them.
    pub watched: BTreeMap<TaskId, Watched>,
    /// All tasks of the chains that the watched ones are in.
    pub rests: BTreeMap<TaskId, Rest>,
    /// Tasks after a moved one that are still where they were, and when that move arrived. Wrike may
    /// be slow, so if the user gives one of them dates soon, it is watched as well.
    pub unmoved: BTreeMap<TaskId, Option<Timestamp>>,
    /// How far the user's moves can take the tasks of `watched` and `unmoved`.
    pub pulls: BTreeMap<TaskId, Pull>,
    /// The edit whose dates Wrike got last, for the few tasks where the store takes another one for
    /// the later one: it cannot tell the order of two answers without a new action in between.
    pub latest: BTreeMap<TaskId, EditId>,
}

/// An edit that can make Wrike move other tasks.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Move {
    pub by: EditId,
    /// The dates before of the task that the user moves, if it is a move.
    #[serde(default)]
    pub from: Option<Schedule>,
    /// The dates of those tasks before.
    pub before: Vec<(TaskId, Schedule)>,
    /// When those tasks were last changed before.
    #[serde(default)]
    pub updated: BTreeMap<TaskId, Timestamp>,
    /// When the edit arrived, if its answer told. Later changes of the task do not count.
    #[serde(default)]
    pub arrived: Option<Timestamp>,
    /// Those that could not be read right before, so they may have had other dates than we know.
    #[serde(default)]
    pub unseen: BTreeSet<TaskId>,
}

impl Marks {
    /// Whether something was ever finished.
    pub fn was_done(&self, what: What) -> bool {
        self.times.iter().any(|(known, _)| *known == what)
    }

    /// A time that Wrike's clock has certainly reached.
    pub fn wrike_time(&self) -> Option<Timestamp> {
        let known = [self.changes, self.bin, self.folders, self.comments, self.newest_comment];
        known.into_iter().flatten().max()
    }

    pub fn set_time(&mut self, what: What, at: Timestamp) {
        self.times.retain(|(known, _)| *known != what);
        self.times.push((what, at));
        self.times.sort();
    }
}

pub(crate) fn load(view: &View<'_>) -> Result<(Marks, Notes), StoreError> {
    let read = |name| view.feed(name);
    let marks = read(MARKS)?.map(|json| serde_json::from_str(&json)).transpose()?;
    let notes = read(NOTES)?.map(|json| serde_json::from_str(&json)).transpose()?;
    let mut marks: Marks = marks.unwrap_or_default();
    // Notes from before these two were kept.
    let was_read = marks.was_done(What::Reference);
    marks.named |= was_read;
    marks.known |= was_read;
    Ok((marks, notes.unwrap_or_default()))
}

impl Engine {
    pub(crate) fn has_unsaved_marks(&self) -> bool {
        self.marks != self.saved || self.push.notes != self.push.saved || self.family.is_unsaved()
    }

    pub(crate) fn save_marks(&mut self, tx: &mut Tx<'_>) -> Result<(), StoreError> {
        if self.marks != self.saved {
            // Not a reason to write by itself, because it changes with every check.
            self.marks.last_success = self.last_success;
            tx.set_feed(MARKS, &serde_json::to_string(&self.marks)?)?;
            self.saved = self.marks.clone();
        }
        if self.push.notes != self.push.saved {
            tx.set_feed(NOTES, &serde_json::to_string(&self.push.notes)?)?;
            self.push.saved = self.push.notes.clone();
        }
        if let Some((name, state)) = self.family.unsaved()? {
            tx.set_feed(name, &state)?;
        }
        Ok(())
    }
}
