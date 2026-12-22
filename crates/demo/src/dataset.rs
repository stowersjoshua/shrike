//! The invented plan.

use jiff::Timestamp;
use model::{
    Approval, Attachment, Catalog, Comment, ContactId, Edit, Link, Problem, Task, TaskDetail,
    TaskId,
};

use crate::builder::Builder;
use crate::clock::Clock;
use crate::{data, generate};

/// Everything the demo starts with. Plain data: use it directly when a test needs no backend.
#[derive(Clone, Debug, PartialEq)]
pub struct DataSet {
    pub catalog: Catalog,
    /// Tasks as Wrike has them, without the user's unsent edits.
    pub records: Vec<Record>,
    pub links: Vec<Link>,
    /// Edits the user made earlier that are still waiting or in trouble, oldest first.
    pub seeds: Vec<Seed>,
    pub last_sync: Timestamp,
}

impl DataSet {
    /// About 180 tasks in four spaces. Dates surround the clock's current week.
    pub fn new(clock: &Clock) -> Self {
        let mut builder = Builder::new(clock.now());
        data::fill(&mut builder);
        builder.finish()
    }

    /// The same plan plus a project with `count` generated tasks, for measuring large views.
    /// The same count always gives the same tasks.
    pub fn with_generated(clock: &Clock, count: usize) -> Self {
        let mut builder = Builder::new(clock.now());
        data::fill(&mut builder);
        generate::fill(&mut builder, count);
        builder.finish()
    }

    pub fn record(&self, id: TaskId) -> Option<&Record> {
        self.records.iter().find(|record| record.task.id == id)
    }
}

/// A task and everything that is only shown in its detail pane.
#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    pub task: Task,
    pub description: String,
    pub followers: Vec<ContactId>,
    pub comments: Vec<Comment>,
    pub attachments: Vec<Attachment>,
    pub approvals: Vec<Approval>,
    /// False if comments, attachments and approvals were never loaded.
    pub loaded: bool,
    /// In the recycle bin.
    pub deleted: bool,
}

impl Record {
    pub(crate) fn new(task: Task) -> Self {
        Self {
            followers: task.author.into_iter().collect(),
            task,
            description: String::new(),
            comments: Vec::new(),
            attachments: Vec::new(),
            approvals: Vec::new(),
            loaded: true,
            deleted: false,
        }
    }

    /// Call after adding or removing comments.
    pub(crate) fn count_comments(&mut self) {
        self.task.comment_count = u32::try_from(self.comments.len()).unwrap_or(u32::MAX);
    }

    pub(crate) fn detail(&self) -> TaskDetail {
        TaskDetail {
            task: self.task.clone(),
            description: self.description.clone(),
            subtasks: Vec::new(),
            parents: Vec::new(),
            links: Vec::new(),
            followers: self.followers.clone(),
            comments: self.comments.clone(),
            attachments: self.attachments.clone(),
            approvals: self.approvals.clone(),
            complete: self.loaded,
        }
    }
}

/// An edit that exists before the demo starts.
#[derive(Clone, Debug, PartialEq)]
pub struct Seed {
    pub label: String,
    pub edit: Edit,
    /// `None` for an edit that merely waits to be sent.
    pub problem: Option<Problem>,
}
