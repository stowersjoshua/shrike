//! From the user's edits to Wrike's requests.

use api::request::{
    CommentTarget, CommentText, CustomFieldChange, Dates, DependencyChange, FolderChange, Item,
    MetadataChange, NewDependency, NewFolder, NewTask, OtherEnd, TaskChange, UploadTarget,
};
use api::wire::{Importance as WireImportance, RelationType};
use api::{Id, Request};
use model::{ContactId, Edit, FieldValue, FolderId, Importance, LinkKind, Schedule, Side, TaskId};
use store::{Entity, Intent, MARK_KEY, StoreError, View};

/// `Err` holds the reason why Wrike cannot do it, for the user.
type Translated<T> = Result<T, String>;

const NOT_KNOWN: &str = "Something this change names no longer exists in Wrike. \
    Make the change again, or discard it.";

/// Puts edits of one kind of thing into one request. Several edits are allowed only for changes
/// of one task, see [`shares_request`].
pub(crate) fn request(
    view: &View<'_>,
    edits: &[Intent],
) -> Result<Translated<Request>, StoreError> {
    let Some(first) = edits.first() else { return Ok(Err(NOT_KNOWN.into())) };
    let translate = Translate { view };
    translate.request(first, edits)
}

/// Whether an edit is one of the changes that `PUT /tasks/{id}` can combine.
pub(crate) fn shares_request(edit: &Edit) -> bool {
    matches!(
        edit,
        Edit::SetTitle(..)
            | Edit::SetStatus(..)
            | Edit::SetImportance(..)
            | Edit::SetSchedule(..)
            | Edit::SetField(..)
            | Edit::SetDescription(..)
            | Edit::MoveNextTo { .. }
    ) || moves_task(edit)
        || matches!(edit, Edit::AddAssignee(..) | Edit::RemoveAssignee(..))
}

/// Changes of a task's homes. They stay together, because Wrike deletes or refuses a task that
/// has no home for a moment.
pub(crate) fn moves_task(edit: &Edit) -> bool {
    matches!(
        edit,
        Edit::AddFolder(..) | Edit::RemoveFolder(..) | Edit::AddParent(..) | Edit::RemoveParent(..)
    )
}

struct Translate<'a> {
    view: &'a View<'a>,
}

/// Leaves the current function with a reason for the user if something has no id in Wrike.
macro_rules! known {
    ($found:expr) => {
        match $found? {
            Some(id) => id,
            None => return Ok(Err(NOT_KNOWN.into())),
        }
    };
}

macro_rules! sendable {
    ($translated:expr) => {
        match $translated? {
            Ok(value) => value,
            Err(reason) => return Ok(Err(reason)),
        }
    };
}

impl Translate<'_> {
    fn request(&self, first: &Intent, edits: &[Intent]) -> Result<Translated<Request>, StoreError> {
        let own = || self.view.remote_id(first.entity);
        Ok(Ok(match &first.edit {
            Edit::CreateTask(new) => {
                let folder = known!(match new.folder {
                    Some(folder) => self.folder(folder),
                    None => self.view.root_folder(),
                });
                let mut super_tasks = Vec::new();
                if let Some(parent) = new.parent {
                    super_tasks.push(known!(self.task(parent)));
                }
                let custom_status = match new.status {
                    Some(status) => Some(known!(self.view.remote_status(status))),
                    None => None,
                };
                let mut responsibles = Vec::new();
                for who in &new.assignees {
                    responsibles.push(known!(self.person(*who)));
                }
                let (priority_before, priority_after) = match new.place {
                    Some((neighbor, side)) => next_to(known!(self.task(neighbor)), side),
                    None => (None, None),
                };
                let task = NewTask {
                    title: new.title.clone(),
                    description: Some(new.description.clone()).filter(|text| !text.is_empty()),
                    importance: Some(importance(new.importance)),
                    custom_status,
                    dates: Some(new.schedule)
                        .filter(|schedule| *schedule != Schedule::UNSCHEDULED)
                        .map(|schedule| dates(&schedule)),
                    super_tasks,
                    responsibles,
                    priority_before,
                    priority_after,
                    metadata: vec![mark(first)],
                    ..Default::default()
                };
                Request::CreateTask { folder, task }
            }
            Edit::DeleteTask(_) => Request::DeleteTask { id: known!(own()) },
            Edit::RestoreTask(_) => {
                let change = TaskChange { restore: Some(true), ..Default::default() };
                Request::UpdateTask { id: known!(own()), change }
            }
            Edit::AddLink { predecessor, successor, kind, lag } => {
                let (first, second) =
                    (known!(self.task(*predecessor)), known!(self.task(*successor)));
                let dependency = NewDependency {
                    other: OtherEnd::Successor(second),
                    relation_type: relation(*kind),
                    lag_time: *lag,
                };
                Request::CreateDependency { of: Item::Task(first), dependency }
            }
            Edit::ChangeLink { kind, lag, .. } => {
                let change =
                    DependencyChange { relation_type: relation(*kind), lag_time: Some(*lag) };
                Request::UpdateDependency { id: known!(own()), change }
            }
            Edit::RemoveLink(_) => Request::DeleteDependency { id: known!(own()) },
            Edit::AddComment { task, markup, reply_to } => {
                let on = match reply_to {
                    Some(root) => {
                        CommentTarget::Comment(known!(self.view.remote_id(Entity::Comment(*root))))
                    }
                    None => CommentTarget::Task(known!(self.task(*task))),
                };
                Request::CreateComment { on, comment: text(markup) }
            }
            Edit::ChangeComment { markup, .. } => {
                Request::UpdateComment { id: known!(own()), comment: text(markup) }
            }
            Edit::DeleteComment(_) => Request::DeleteComment { id: known!(own()) },
            Edit::AddAttachment { task, path } => Request::UploadAttachment {
                to: UploadTarget::Task(known!(self.task(*task))),
                file_name: file_name(path),
                source: path.clone(),
            },
            Edit::CreateFolder(new) => {
                let folder = NewFolder { title: new.title.clone(), metadata: vec![mark(first)] };
                Request::CreateFolder { parent: known!(self.folder(new.parent)), folder }
            }
            Edit::RenameFolder(_, title) => {
                let change = FolderChange { title: Some(title.clone()), ..Default::default() };
                Request::UpdateFolder { id: known!(own()), change }
            }
            Edit::RestoreFolder(_) => {
                let change = FolderChange { restore: Some(true), ..Default::default() };
                Request::UpdateFolder { id: known!(own()), change }
            }
            Edit::DeleteFolder(_) => Request::DeleteFolder { id: known!(own()) },
            Edit::SetTitle(..)
            | Edit::SetStatus(..)
            | Edit::SetImportance(..)
            | Edit::SetSchedule(..)
            | Edit::SetDescription(..)
            | Edit::SetField(..)
            | Edit::AddAssignee(..)
            | Edit::RemoveAssignee(..)
            | Edit::AddFolder(..)
            | Edit::RemoveFolder(..)
            | Edit::AddParent(..)
            | Edit::RemoveParent(..)
            | Edit::MoveNextTo { .. } => {
                let id = known!(own());
                let mut change = TaskChange::default();
                for edit in edits {
                    sendable!(self.add(&mut change, &edit.edit));
                }
                Request::UpdateTask { id, change }
            }
        }))
    }

    /// Adds one edit to a change of its task.
    fn add(&self, change: &mut TaskChange, edit: &Edit) -> Result<Translated<()>, StoreError> {
        match edit {
            Edit::SetTitle(_, title) => change.title = Some(title.clone()),
            Edit::SetStatus(_, status) => {
                change.custom_status = Some(known!(self.view.remote_status(*status)));
            }
            Edit::SetImportance(_, wanted) => change.importance = Some(importance(*wanted)),
            Edit::SetSchedule(_, schedule) => change.dates = Some(dates(schedule)),
            Edit::SetDescription(_, markup) => change.description = Some(markup.clone()),
            Edit::SetField(_, field, value) => {
                let id = known!(self.view.remote_field(*field));
                change.custom_fields.push(sendable!(self.field(id, value.as_ref())));
            }
            Edit::AddAssignee(_, who) => {
                change.add_responsibles.push(known!(self.person(*who)));
            }
            Edit::RemoveAssignee(_, who) => {
                change.remove_responsibles.push(known!(self.person(*who)));
            }
            Edit::AddFolder(_, folder) => change.add_parents.push(known!(self.folder(*folder))),
            Edit::RemoveFolder(_, folder) => {
                change.remove_parents.push(known!(self.folder(*folder)));
            }
            Edit::AddParent(_, parent) => {
                change.add_super_tasks.push(known!(self.task(*parent)));
            }
            Edit::RemoveParent(_, parent) => {
                change.remove_super_tasks.push(known!(self.task(*parent)));
            }
            Edit::MoveNextTo { anchor, side, .. } => {
                (change.priority_before, change.priority_after) =
                    next_to(known!(self.task(*anchor)), *side);
            }
            _ => return Ok(Err(NOT_KNOWN.into())),
        }
        Ok(Ok(()))
    }

    fn field(
        &self,
        id: Id,
        value: Option<&FieldValue>,
    ) -> Result<Translated<CustomFieldChange>, StoreError> {
        let Some(value) = value else { return Ok(Ok(CustomFieldChange::clear(id))) };
        Ok(Ok(match value {
            // Text fields hold HTML, and the user typed plain text.
            FieldValue::Text(text) => CustomFieldChange::text(id, escaped(text)),
            FieldValue::Number(text) | FieldValue::Choice(text) => {
                CustomFieldChange::text(id, text)
            }
            FieldValue::Date(date) => CustomFieldChange::text(id, date.to_string()),
            FieldValue::Duration(minutes) => {
                CustomFieldChange::text(id, format!("{:02}:{:02}", minutes / 60, minutes % 60))
            }
            FieldValue::Checkbox(on) => CustomFieldChange::text(id, on.to_string()),
            FieldValue::Choices(choices) => CustomFieldChange::choices(id, choices),
            FieldValue::Contacts(people) => {
                let mut ids = Vec::new();
                for who in people {
                    ids.push(known!(self.person(*who)));
                }
                CustomFieldChange::contacts(id, &ids)
            }
            FieldValue::Raw(_) => {
                return Ok(Err("This value can only be edited in Wrike.".into()));
            }
        }))
    }

    fn task(&self, id: TaskId) -> Result<Option<Id>, StoreError> {
        self.view.remote_id(Entity::Task(id))
    }

    fn folder(&self, id: FolderId) -> Result<Option<Id>, StoreError> {
        self.view.remote_folder(id)
    }

    fn person(&self, id: ContactId) -> Result<Option<Id>, StoreError> {
        self.view.remote_contact(id)
    }
}

/// What a new thing is recognized by if the answer is lost.
fn mark(create: &Intent) -> MetadataChange {
    MetadataChange { key: MARK_KEY.into(), value: Some(create.mark.clone()) }
}

pub(crate) fn file_name(path: &std::path::Path) -> String {
    path.file_name().map_or_else(|| "file".into(), |name| name.to_string_lossy().into_owned())
}

fn text(markup: &str) -> CommentText {
    CommentText { text: markup.to_owned(), plain_text: None }
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// `priorityBefore` and `priorityAfter`. The order is descending, so "before" is above.
fn next_to(neighbor: Id, side: Side) -> (Option<Id>, Option<Id>) {
    match side {
        Side::Above => (Some(neighbor), None),
        Side::Below => (None, Some(neighbor)),
    }
}

fn importance(importance: Importance) -> WireImportance {
    match importance {
        Importance::Low => WireImportance::Low,
        Importance::Normal => WireImportance::Normal,
        Importance::High => WireImportance::High,
    }
}

pub(crate) fn relation(kind: LinkKind) -> RelationType {
    match kind {
        LinkKind::FinishToStart => RelationType::FinishToStart,
        LinkKind::StartToStart => RelationType::StartToStart,
        LinkKind::FinishToFinish => RelationType::FinishToFinish,
        LinkKind::StartToFinish => RelationType::StartToFinish,
    }
}

/// Always the whole schedule, and never a duration next to dates: Wrike would have to choose.
fn dates(schedule: &Schedule) -> Dates {
    match schedule {
        Schedule::Backlog { duration } => Dates::backlog(*duration),
        Schedule::Milestone { due } => Dates::milestone(*due),
        Schedule::Planned { start, due, work_on_weekends, .. } => {
            Dates::span(*start, *due).with_work_on_weekends(*work_on_weekends)
        }
    }
}
