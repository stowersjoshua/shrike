//! What the engine can ask Wrike for.

use std::collections::BTreeMap;

use api::Id;
use model::{CommentId, EditId, FolderId, LinkId, TaskId};
use serde::{Deserialize, Serialize};
use store::RequestNo;

use crate::{Ms, Priority};

/// The reason for one request.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Job {
    /// Send these edits, in one request.
    Write(Vec<EditId>),
    /// Read tasks by id.
    Tasks(Vec<Id>),
    /// Read links by id.
    Links(Vec<Id>),
    LinksOf(TaskId),
    Comments(TaskId),
    Replies(CommentId),
    Comment(CommentId),
    /// Known comments that the list of their task did not name.
    MissingComments(TaskId, Vec<Id>),
    Files(TaskId),
    Approvals(TaskId),
    /// Look for a task that may have been created, in the recycle bin or outside.
    Created(EditId, bool),
    /// Look for a folder that may have been created.
    CreatedFolder(EditId),
    /// Read one folder by id.
    OneFolder(FolderId),
    /// The tasks in one folder, to know whether it is empty.
    Inside(FolderId),
    /// The next page of the first full load, newest change first.
    First,
    /// The same with descriptions, which are too large to wait for.
    Texts,
    /// Tasks changed lately.
    Changes,
    /// Tasks deleted lately.
    Bin,
    /// Folders changed lately.
    Folders,
    AllFolders,
    RecentComments,
    LastWeek,
    /// All ids in a folder.
    Scan(Id),
    Reference(Item),
    /// Is Wrike there again?
    Ping,
}

impl Job {
    /// The same for all requests that fail and wait together.
    pub fn key(&self) -> Self {
        match self {
            Self::Tasks(_) => Self::Tasks(Vec::new()),
            Self::Links(_) => Self::Links(Vec::new()),
            other => other.clone(),
        }
    }
}

/// One piece of the reference data. `None` stands for the account, otherwise a space.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Item {
    Account,
    Me,
    Contacts,
    DeletedContacts,
    Colors,
    Spaces,
    Fields,
    Workflows(Option<Id>),
    Types(Option<Id>),
}

/// Things that are done from time to time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) enum What {
    Changes,
    Bin,
    Folders,
    AllFolders,
    RecentComments,
    LastWeek,
    Reference,
    Tidy,
    /// Parts of the open task.
    OpenTask,
    OpenLinks,
    OpenComments,
    OpenFiles,
    OpenApprovals,
}

/// A request that waits for its turn.
#[derive(Clone, Debug)]
pub(crate) struct Want {
    pub priority: Priority,
    pub job: Job,
}

/// A request on its way.
#[derive(Clone, Debug)]
pub(crate) struct Flight {
    pub job: Job,
    pub priority: Priority,
    /// When it left.
    pub at: Ms,
    /// How often the user had signed in by then.
    pub sign_ins: u32,
}

pub(crate) type Flights = BTreeMap<RequestNo, Flight>;

/// Something that can be read to find out what became of an edit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Subject {
    Task(TaskId),
    Link(LinkId),
    LinksOf(TaskId),
    Comment(CommentId),
    Comments(TaskId),
    Replies(CommentId),
    Files(TaskId),
    Created(EditId),
    Folder(FolderId),
    /// The tasks in a folder.
    Inside(FolderId),
}

/// What a read has shown, and when it was asked.
#[derive(Clone, Debug)]
pub(crate) struct Look {
    pub at: Ms,
    /// When the answer came.
    pub came: Ms,
    pub found: Found,
    /// How many answers in a row took so long that they were old when they came.
    pub slow: u32,
}

#[derive(Clone, Debug)]
pub(crate) enum Found {
    /// The store has it now.
    Stored,
    /// Wrike does not know it, or does not show it to us.
    Gone,
    Links(Vec<api::wire::Dependency>),
    Comments(Vec<api::wire::Comment>),
    Files(Vec<api::wire::Attachment>),
    /// The store has it now, as far as it did not know anything newer.
    Folder(Box<api::wire::Folder>),
    Tasks(Vec<api::wire::Task>),
    /// Wrike does not tell enough to answer the question.
    Unclear,
}
