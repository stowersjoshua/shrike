//! The user's edits as the outbox keeps them.

use jiff::Timestamp;
use model::{
    AttachmentId, CommentId, ContactId, Edit, EditId, FieldId, FieldValue, FolderId, Importance,
    LinkId, LinkKind, Problem, Schedule, Side, StatusId, TaskId,
};
use rusqlite::{Connection, Row, params};
use serde::{Deserialize, Serialize};

use crate::error::{Result, StoreError};
use crate::record::{collect, damaged, run, time};

/// The thing an edit changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Entity {
    Task(TaskId),
    Link(LinkId),
    Comment(CommentId),
    Attachment(AttachmentId),
    Folder(FolderId),
}

impl Entity {
    pub(crate) fn code(self) -> (i64, i64) {
        match self {
            Self::Task(id) => (0, id.0),
            Self::Link(id) => (1, id.0),
            Self::Comment(id) => (2, id.0),
            Self::Attachment(id) => (3, id.0),
            Self::Folder(id) => (4, id.0),
        }
    }

    pub(crate) fn from_code(kind: i64, id: i64) -> Result<Self> {
        Ok(match kind {
            0 => Self::Task(TaskId(id)),
            1 => Self::Link(LinkId(id)),
            2 => Self::Comment(CommentId(id)),
            3 => Self::Attachment(AttachmentId(id)),
            4 => Self::Folder(FolderId(id)),
            other => return Err(damaged("entity kind", other)),
        })
    }

    /// The table that holds Wrike's id for it.
    pub(crate) fn table(self) -> &'static str {
        match self {
            Self::Task(_) => "task_base",
            Self::Link(_) => "link_base",
            Self::Comment(_) => "comment_base",
            Self::Attachment(_) => "attachment_base",
            Self::Folder(_) => "folder",
        }
    }
}

/// The part of an entity that an edit sets. Two edits of one slot replace each other.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Slot {
    /// Whether the entity is there at all.
    Exists,
    Title,
    Status,
    Importance,
    Schedule,
    Description,
    Field(FieldId),
    Assignee(ContactId),
    Folder(FolderId),
    Parent(TaskId),
    /// The place in the manual order.
    Place,
    /// A link or a comment as a whole, including whether it is there.
    Whole,
}

impl Slot {
    pub(crate) fn key(self) -> String {
        match self {
            Self::Exists => "exists".into(),
            Self::Title => "title".into(),
            Self::Status => "status".into(),
            Self::Importance => "importance".into(),
            Self::Schedule => "schedule".into(),
            Self::Description => "description".into(),
            Self::Field(id) => format!("field:{}", id.0),
            Self::Assignee(id) => format!("assignee:{}", id.0),
            Self::Folder(id) => format!("folder:{}", id.0),
            Self::Parent(id) => format!("parent:{}", id.0),
            Self::Place => "place".into(),
            Self::Whole => "whole".into(),
        }
    }

    /// Whether [`model::NewTask`] has room for it, so that it can travel with a create request.
    pub(crate) fn fits_new_task(self) -> bool {
        matches!(
            self,
            Self::Title
                | Self::Status
                | Self::Importance
                | Self::Schedule
                | Self::Description
                | Self::Assignee(_)
        )
    }
}

/// What a slot holds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Value {
    Exists(bool),
    /// A title or a description.
    Text(String),
    Status(StatusId),
    Importance(Importance),
    Schedule(Schedule),
    Field(Option<FieldValue>),
    /// Whether the person, folder or parent task of the slot is in the list.
    Member(bool),
    /// The place in the manual order, and a neighbor that can bring the task back to it.
    Place {
        rank: String,
        next: Option<(TaskId, Side)>,
    },
    /// `None` if there is no such link.
    Link(Option<(LinkKind, i64)>),
    /// The text. `None` if there is no such comment.
    Comment(Option<String>),
}

/// Where an edit is on its way to Wrike.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IntentState {
    /// Waits to be sent. Wrike does not have it.
    Queued,
    /// The request may be on its way.
    Sending,
    /// It was sent, but the answer is missing. Look before sending it again.
    Uncertain,
    /// Waits for the user, because Wrike has something else than the user saw.
    Parked,
    /// Refused.
    Failed,
    Acknowledged,
    /// A later edit carries its effect.
    Replaced,
    /// Changed nothing, or was taken back before it was sent.
    Void,
    /// Undone before it was sent.
    Canceled,
    /// Given up by the user after a problem.
    Discarded,
}

impl IntentState {
    pub(crate) fn code(self) -> i64 {
        match self {
            Self::Queued => 0,
            Self::Sending => 1,
            Self::Uncertain => 2,
            Self::Parked => 3,
            Self::Failed => 4,
            Self::Acknowledged => 5,
            Self::Replaced => 6,
            Self::Void => 7,
            Self::Canceled => 8,
            Self::Discarded => 9,
        }
    }

    pub(crate) fn from_code(code: i64) -> Result<Self> {
        Ok(match code {
            0 => Self::Queued,
            1 => Self::Sending,
            2 => Self::Uncertain,
            3 => Self::Parked,
            4 => Self::Failed,
            5 => Self::Acknowledged,
            6 => Self::Replaced,
            7 => Self::Void,
            8 => Self::Canceled,
            9 => Self::Discarded,
            other => return Err(damaged("edit state", other)),
        })
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Sending => "sending",
            Self::Uncertain => "uncertain",
            Self::Parked => "parked",
            Self::Failed => "failed",
            Self::Acknowledged => "acknowledged",
            Self::Replaced => "replaced",
            Self::Void => "void",
            Self::Canceled => "canceled",
            Self::Discarded => "discarded",
        }
    }

    /// Accepted by us and not yet settled with Wrike.
    pub fn is_live(self) -> bool {
        matches!(self, Self::Queued | Self::Sending | Self::Uncertain)
    }

    /// The user has to decide.
    pub fn needs_attention(self) -> bool {
        matches!(self, Self::Parked | Self::Failed)
    }

    /// Wrike certainly does not have it, and it still counts.
    pub(crate) fn is_unsent(self) -> bool {
        matches!(self, Self::Queued | Self::Parked | Self::Failed)
    }
}

/// Why an edit waits for the user, as stored. The texts of a conflict are made when it is shown.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum StoredProblem {
    Conflict,
    TaskGone,
    FolderGone,
    Rejected(String),
    MaybeSent,
}

impl StoredProblem {
    /// The state of an edit that has this problem.
    pub fn state(&self) -> IntentState {
        match self {
            Self::Conflict | Self::TaskGone | Self::FolderGone => IntentState::Parked,
            Self::Rejected(_) | Self::MaybeSent => IntentState::Failed,
        }
    }

    /// `folder` is the title of the folder that the edit names.
    pub fn show(self, mine: String, theirs: String, folder: String) -> Problem {
        match self {
            Self::Conflict => Problem::Conflict { mine, theirs },
            Self::TaskGone => Problem::TaskGone,
            Self::FolderGone => Problem::FolderGone { title: folder },
            Self::Rejected(message) => Problem::Rejected { message },
            Self::MaybeSent => Problem::MaybeSent,
        }
    }
}

/// An edit on its way to Wrike, as the sync engine sees it.
#[derive(Clone, Debug, PartialEq)]
pub struct Intent {
    pub id: EditId,
    pub entity: Entity,
    pub slot: Slot,
    /// What to send. For a create this includes the later edits that travel with it, and a place
    /// only if Wrike has the task next to it.
    pub edit: Edit,
    /// What Wrike must still have for the edit to go through without asking.
    pub expected: Value,
    /// What Wrike will have afterward.
    pub wanted: Value,
    /// A provisional place in the manual order. For display only, never send it.
    pub rank: Option<String>,
    pub state: IntentState,
    /// How often sending was tried and counted.
    pub attempts: u32,
    /// Do not send it before this time.
    pub next_at: Option<Timestamp>,
    pub created: Timestamp,
    /// The action that it belongs to. Edits that the user made at once have the same number.
    pub action: i64,
    /// Unique text to put on a created task or folder, so that it can be recognized if the answer is lost.
    pub mark: String,
    /// Everything that must exist in Wrike before it can be sent, and the thing it changes.
    pub names: Vec<Entity>,
    /// The task that a new one was put next to, also if Wrike does not have that one yet.
    pub beside: Option<TaskId>,
    /// A link that comes back with a task whose deletion was undone. Unlike a link that the user
    /// makes, it needs a look first: it can be there already, and it must not move any task. Not
    /// set any more once the user has decided about it.
    pub comes_back: bool,
    /// It comes back, but somebody else may have removed it. So the user has to decide.
    pub is_in_doubt: bool,
}

/// One outbox row.
#[derive(Clone, Debug)]
pub(crate) struct Entry {
    pub id: EditId,
    pub batch: i64,
    pub entity: Entity,
    pub slot: Slot,
    /// As the user made it, without later edits.
    pub edit: Edit,
    pub seen: Value,
    pub expected: Value,
    /// Provisional place in the manual order, for moves and new tasks.
    pub rank: Option<String>,
    /// Provisional status, for new tasks that leave it to Wrike.
    pub status: Option<StatusId>,
    pub state: IntentState,
    pub replaced_by: Option<EditId>,
    pub sent_upto: Option<i64>,
    pub attempts: u32,
    pub next_at: Option<Timestamp>,
    pub created: Timestamp,
    pub problem: Option<StoredProblem>,
    pub returns: Returns,
}

/// Whether an edit makes a link again that went with a deleted task.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Returns {
    No,
    Yes,
    /// The user was asked about it and wants it.
    Decided,
    /// Like `Yes`, but it is not certain that the deletion has cut it.
    InDoubt,
}

impl Returns {
    pub fn code(self) -> i64 {
        match self {
            Self::No => 0,
            Self::Yes => 1,
            Self::Decided => 2,
            Self::InDoubt => 3,
        }
    }
}

impl Entry {
    /// The edit that brings its entity into being.
    pub fn creates(&self) -> bool {
        creates(&self.edit)
    }

    /// Whether views show its effect. A failed create stays visible, so that nothing that was
    /// typed disappears.
    pub fn shows(&self) -> bool {
        self.state.is_live() || (self.state.needs_attention() && self.creates() && !self.is_link())
    }

    fn is_link(&self) -> bool {
        matches!(self.entity, Entity::Link(_))
    }
}

pub(crate) fn creates(edit: &Edit) -> bool {
    matches!(
        edit,
        Edit::CreateTask(_)
            | Edit::AddLink { .. }
            | Edit::AddComment { .. }
            | Edit::AddAttachment { .. }
            | Edit::CreateFolder(_)
    )
}

/// The slot an edit sets and the value it wants there. `rank` is for moves only.
pub(crate) fn target(edit: &Edit, rank: Option<&str>) -> (Slot, Value) {
    match edit {
        Edit::CreateTask(_)
        | Edit::RestoreTask(_)
        | Edit::AddAttachment { .. }
        | Edit::CreateFolder(_)
        | Edit::RestoreFolder(_) => (Slot::Exists, Value::Exists(true)),
        Edit::DeleteTask(_) | Edit::DeleteFolder(_) => (Slot::Exists, Value::Exists(false)),
        Edit::SetTitle(_, title) | Edit::RenameFolder(_, title) => {
            (Slot::Title, Value::Text(title.clone()))
        }
        Edit::SetStatus(_, status) => (Slot::Status, Value::Status(*status)),
        Edit::SetImportance(_, importance) => (Slot::Importance, Value::Importance(*importance)),
        Edit::SetSchedule(_, schedule) => (Slot::Schedule, Value::Schedule(*schedule)),
        Edit::SetField(_, field, value) => (Slot::Field(*field), Value::Field(value.clone())),
        Edit::SetDescription(_, markup) => (Slot::Description, Value::Text(markup.clone())),
        Edit::AddAssignee(_, id) => (Slot::Assignee(*id), Value::Member(true)),
        Edit::RemoveAssignee(_, id) => (Slot::Assignee(*id), Value::Member(false)),
        Edit::AddFolder(_, id) => (Slot::Folder(*id), Value::Member(true)),
        Edit::RemoveFolder(_, id) => (Slot::Folder(*id), Value::Member(false)),
        Edit::AddParent(_, id) => (Slot::Parent(*id), Value::Member(true)),
        Edit::RemoveParent(_, id) => (Slot::Parent(*id), Value::Member(false)),
        Edit::MoveNextTo { anchor, side, .. } => (
            Slot::Place,
            Value::Place {
                rank: rank.unwrap_or_default().to_owned(),
                next: Some((*anchor, *side)),
            },
        ),
        Edit::AddLink { kind, lag, .. } | Edit::ChangeLink { kind, lag, .. } => {
            (Slot::Whole, Value::Link(Some((*kind, *lag))))
        }
        Edit::RemoveLink(_) => (Slot::Whole, Value::Link(None)),
        Edit::AddComment { markup, .. } | Edit::ChangeComment { markup, .. } => {
            (Slot::Whole, Value::Comment(Some(markup.clone())))
        }
        Edit::DeleteComment(_) => (Slot::Whole, Value::Comment(None)),
    }
}

/// The edit that puts `value` back, or a reason why Wrike cannot do that.
pub(crate) fn inverse(entry: &Entry) -> Result<Edit> {
    let refuse = |why: &str| Err(StoreError::Invalid(why.to_owned()));
    Ok(match (&entry.edit, &entry.seen, entry.entity) {
        (Edit::CreateTask(_) | Edit::RestoreTask(_), _, Entity::Task(id)) => Edit::DeleteTask(id),
        (Edit::DeleteTask(id), ..) => Edit::RestoreTask(*id),
        (Edit::CreateFolder(_) | Edit::RestoreFolder(_), _, Entity::Folder(id)) => {
            Edit::DeleteFolder(id)
        }
        (Edit::DeleteFolder(id), ..) => Edit::RestoreFolder(*id),
        (Edit::RenameFolder(id, _), Value::Text(old), _) => Edit::RenameFolder(*id, old.clone()),
        (Edit::SetTitle(id, _), Value::Text(old), _) => Edit::SetTitle(*id, old.clone()),
        (Edit::SetStatus(id, _), Value::Status(old), _) => Edit::SetStatus(*id, *old),
        (Edit::SetImportance(id, _), Value::Importance(old), _) => Edit::SetImportance(*id, *old),
        (Edit::SetSchedule(id, _), Value::Schedule(old), _) => Edit::SetSchedule(*id, *old),
        (Edit::SetField(id, field, _), Value::Field(old), _) => {
            if matches!(old, Some(FieldValue::Raw(_))) {
                return refuse("The old value of this field can only be restored in Wrike.");
            }
            Edit::SetField(*id, *field, old.clone())
        }
        (Edit::SetDescription(id, _), Value::Text(old), _) => {
            Edit::SetDescription(*id, old.clone())
        }
        (Edit::AddAssignee(id, who), ..) => Edit::RemoveAssignee(*id, *who),
        (Edit::RemoveAssignee(id, who), ..) => Edit::AddAssignee(*id, *who),
        (Edit::AddFolder(id, folder), ..) => Edit::RemoveFolder(*id, *folder),
        (Edit::RemoveFolder(id, folder), ..) => Edit::AddFolder(*id, *folder),
        (Edit::AddParent(id, parent), ..) => Edit::RemoveParent(*id, *parent),
        (Edit::RemoveParent(id, parent), ..) => Edit::AddParent(*id, *parent),
        (Edit::MoveNextTo { task, .. }, Value::Place { next: Some((anchor, side)), .. }, _) => {
            Edit::MoveNextTo { task: *task, anchor: *anchor, side: *side }
        }
        (Edit::AddLink { .. }, _, Entity::Link(id)) => Edit::RemoveLink(id),
        (Edit::ChangeLink { link, .. }, Value::Link(Some((kind, lag))), _) => {
            Edit::ChangeLink { link: *link, kind: *kind, lag: *lag }
        }
        (Edit::AddComment { .. }, _, Entity::Comment(id)) => Edit::DeleteComment(id),
        (Edit::ChangeComment { comment, .. }, Value::Comment(Some(old)), _) => {
            Edit::ChangeComment { comment: *comment, markup: old.clone() }
        }
        (Edit::DeleteComment(_), ..) => {
            return refuse("Wrike cannot bring back a deleted comment.");
        }
        (Edit::AddAttachment { .. }, ..) => {
            return refuse("The file was already sent. It can only be removed in Wrike.");
        }
        _ => return refuse("This change cannot be undone."),
    })
}

/// Lets a create carry a later edit.
pub(crate) fn fold(into: &mut Edit, later: &Edit) {
    match (into, later) {
        (Edit::CreateTask(new), later) => match later {
            Edit::SetTitle(_, title) => new.title.clone_from(title),
            Edit::SetStatus(_, status) => new.status = Some(*status),
            Edit::SetImportance(_, importance) => new.importance = *importance,
            Edit::SetSchedule(_, schedule) => new.schedule = *schedule,
            Edit::SetDescription(_, markup) => new.description.clone_from(markup),
            Edit::AddAssignee(_, who) if !new.assignees.contains(who) => new.assignees.push(*who),
            Edit::RemoveAssignee(_, who) => new.assignees.retain(|other| other != who),
            _ => {}
        },
        (Edit::CreateFolder(new), Edit::RenameFolder(_, title)) => new.title.clone_from(title),
        (Edit::AddLink { kind, lag, .. }, Edit::ChangeLink { kind: k, lag: l, .. }) => {
            (*kind, *lag) = (*k, *l);
        }
        (Edit::AddComment { markup, .. }, Edit::ChangeComment { markup: new, .. }) => {
            markup.clone_from(new);
        }
        _ => {}
    }
}

const ENTRY_COLUMNS: &str = "o.seq, o.entity_kind, o.entity, o.edit, o.seen, o.expected, o.rank, \
    o.state, o.replaced_by, o.sent_upto, o.attempts, o.next_at, o.created, o.problem, o.status, o.batch, \
    o.returns";

fn read_entry(row: &Row<'_>) -> Result<Entry> {
    fn json<T: serde::de::DeserializeOwned>(row: &Row<'_>, index: usize) -> Result<T> {
        let text = row.get_ref(index)?.as_str().map_err(|_| damaged("outbox column", index))?;
        Ok(serde_json::from_str(text)?)
    }
    let edit: Edit = json(row, 3)?;
    let rank: Option<String> = row.get(6)?;
    let slot = target(&edit, None).0;
    let problem: Option<String> = row.get(13)?;
    Ok(Entry {
        id: EditId(row.get(0)?),
        entity: Entity::from_code(row.get(1)?, row.get(2)?)?,
        slot,
        edit,
        seen: json(row, 4)?,
        expected: json(row, 5)?,
        rank,
        state: IntentState::from_code(row.get(7)?)?,
        replaced_by: row.get::<_, Option<i64>>(8)?.map(EditId),
        sent_upto: row.get(9)?,
        attempts: row.get(10)?,
        next_at: row.get::<_, Option<i64>>(11)?.map(time).transpose()?,
        created: time(row.get(12)?)?,
        problem: problem.map(|text| serde_json::from_str(&text)).transpose()?,
        status: row.get::<_, Option<i64>>(14)?.map(StatusId),
        batch: row.get(15)?,
        returns: match row.get(16)? {
            0 => Returns::No,
            1 => Returns::Yes,
            2 => Returns::Decided,
            _ => Returns::InDoubt,
        },
    })
}

/// Outbox rows in the order they were made. `rest` continues the query after `FROM outbox o`.
pub(crate) fn entries(
    conn: &Connection,
    rest: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<Entry>> {
    let sql = format!("SELECT {ENTRY_COLUMNS} FROM outbox o {rest} ORDER BY o.seq");
    collect(conn, &sql, params, read_entry)
}

pub(crate) fn entry(conn: &Connection, id: EditId) -> Result<Entry> {
    entries(conn, "WHERE o.seq = ?1", [id.0])?.pop().ok_or(StoreError::NotFound)
}

/// Unsettled edits that a task shows as its own, on the task itself or on something it has.
pub(crate) fn unsettled_of_task(conn: &Connection, task: i64) -> Result<Vec<Entry>> {
    entries(
        conn,
        "JOIN outbox_target x ON x.seq = o.seq
         WHERE x.kind = 0 AND x.lid = ?1 AND x.own = 1 AND o.state <= 4",
        [task],
    )
}

pub(crate) fn unsettled_of(conn: &Connection, entity: Entity) -> Result<Vec<Entry>> {
    entries(conn, "WHERE o.entity_kind = ?1 AND o.entity = ?2 AND o.state <= 4", entity.code())
}

/// What a create sends or shows: itself and the later edits that travel with it.
pub(crate) fn folded(conn: &Connection, entry: &Entry) -> Result<Edit> {
    let mut edit = entry.edit.clone();
    if entry.creates() {
        let carried = entries(conn, "WHERE o.replaced_by = ?1 AND o.state = 6", [entry.id.0])?;
        for later in carried {
            fold(&mut edit, &later.edit);
        }
    }
    Ok(edit)
}

pub(crate) fn set_state(conn: &Connection, id: EditId, state: IntentState) -> Result<()> {
    run(conn, "UPDATE outbox SET state = ?2 WHERE seq = ?1", params![id.0, state.code()])?;
    Ok(())
}
