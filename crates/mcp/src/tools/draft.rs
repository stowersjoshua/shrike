//! Collects the edits of one call. Each builds on the ones before it, and those that would change
//! nothing are left out.

use std::collections::{HashMap, HashSet};

use jiff::Timestamp;
use model::replay::{self, Effect};
use model::{Comment, CommentId, Edit, FolderId, Link, LinkId, Task, TaskDetail, TaskId};

use super::Said;
use super::sight::{Sight, no_task, sorry};

/// What the edits are about, as it was before them. Whoever decides about an edit looks here, and
/// refuses what is missing.
#[derive(Debug, Default)]
pub(super) struct Known {
    pub tasks: HashMap<TaskId, Task>,
    pub descriptions: HashMap<TaskId, String>,
    pub links: HashMap<LinkId, Link>,
    pub comments: HashMap<CommentId, (TaskId, Comment)>,
    /// The titles of what is in the recycle bin, as far as this agent put it there or sees it in a
    /// snapshot.
    pub gone: HashMap<TaskId, String>,
    pub gone_folders: HashMap<FolderId, String>,
    /// Those of them that the agent sees in a snapshot, where it could have changed them, each with
    /// the tasks below it or in it that come back too. The titles of all are above.
    pub was_there: HashMap<TaskId, HashSet<TaskId>>,
    pub was_there_folders: HashMap<FolderId, HashSet<TaskId>>,
    /// When that snapshot was taken.
    pub taken: Option<Timestamp>,
    /// What the agent should hear about it, besides the outcome.
    pub notes: Vec<String>,
    /// For each edit, which one it was in the request, if they are in another order.
    pub order: Vec<usize>,
}

impl Known {
    /// Which one an edit was in the request.
    pub fn asked(&self, nth: usize) -> usize {
        self.order.get(nth).copied().unwrap_or(nth)
    }
}

pub(super) struct Draft<'a> {
    pub sight: &'a Sight,
    pub known: Known,
    /// The tasks with the edits so far.
    after: HashMap<TaskId, Task>,
    pub edits: Vec<Edit>,
}

impl<'a> Draft<'a> {
    pub fn new(sight: &'a Sight) -> Self {
        Self { sight, known: Known::default(), after: HashMap::new(), edits: Vec::new() }
    }

    /// To be called before anything else is done with these tasks.
    pub async fn load(&mut self, ids: &[TaskId]) -> Said<()> {
        let missing: Vec<TaskId> =
            ids.iter().copied().filter(|id| !self.after.contains_key(id)).collect();
        if missing.is_empty() {
            return Ok(());
        }
        let found = self.sight.some(&missing).await?;
        if let Some(id) = missing.iter().find(|id| !found.contains_key(id)) {
            return Err(no_task(*id));
        }
        self.after.extend(found.clone());
        self.known.tasks.extend(found);
        Ok(())
    }

    /// The task with the edits so far.
    pub fn task(&self, id: TaskId) -> Said<&Task> {
        self.after.get(&id).ok_or_else(|| no_task(id))
    }

    /// Remembers what a task has besides its row.
    pub async fn detail(&mut self, id: TaskId) -> Said<TaskDetail> {
        self.load(&[id]).await?;
        let detail = self.sight.detail(id).await?;
        self.known.descriptions.entry(id).or_insert_with(|| detail.description.clone());
        self.known.links.extend(detail.links.iter().map(|(link, _)| (link.id, *link)));
        let comments = detail.comments.iter();
        self.known.comments.extend(comments.map(|one| (one.id, (id, one.clone()))));
        Ok(detail)
    }

    /// The description with the edits so far.
    pub async fn description(&mut self, id: TaskId) -> Said<String> {
        let written = self.edits.iter().rev().find_map(|edit| match edit {
            Edit::SetDescription(task, text) if *task == id => Some(text.clone()),
            _ => None,
        });
        match written {
            Some(text) => Ok(text),
            None => Ok(self.detail(id).await?.description),
        }
    }

    pub fn push(&mut self, edit: Edit) -> Said<()> {
        replay::check(&edit).map_err(|error| sorry(&error))?;
        let task = edit.task().and_then(|id| self.after.get_mut(&id));
        // These do not show in a row, so it cannot tell whether they change something.
        let shows = !matches!(
            edit,
            Edit::SetDescription(..) | Edit::AddComment { .. } | Edit::MoveNextTo { .. }
        );
        if let Some(task) = task {
            let cx = replay::Context {
                catalog: &self.sight.catalog,
                at: self.sight.now.timestamp(),
                rank: None,
            };
            if replay::apply(task, &edit, &cx) == Effect::Unchanged && shows {
                return Ok(());
            }
        }
        self.edits.push(edit);
        Ok(())
    }
}
