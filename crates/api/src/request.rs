//! Everything we can ask Wrike to do, as plain data.
//!
//! Parameters follow three rules:
//!
//! - `None` and empty lists are not sent. For a filter that means "do not filter", for a change it
//!   means "leave as it is".
//! - Relations are changed with `add_…` and `remove_…`, never by sending the full list.
//! - Lists have a `fields` parameter that names the optional fields to return. The allowed names
//!   differ between lists and by-id reads, so each has its own type.
//!
//! Only parameters that the application needs are here. Wrike has more; add them when needed.

use std::path::PathBuf;

use jiff::civil::Date;
use serde::{Deserialize, Serialize};

use crate::wire::{ApprovalStatus, CommentType, DatesType, Importance, RelationType, StatusGroup};
use crate::{DateOrTime, DateRange, Id, InstantRange, LocalRange};

/// The most ids one by-id read may name. Wrike allows 1000, but its servers refuse such a long
/// address; 500 were seen to work.
pub const MAX_IDS_PER_READ: usize = 400;

/// The most tasks one [`Request::UpdateTasks`] may name.
pub const MAX_IDS_PER_UPDATE: usize = 100;

/// The largest page of tasks, folders and time entries.
pub const MAX_PAGE_SIZE: u32 = 1000;

/// One call to Wrike. The comment on each variant names the endpoint and the
/// [`Reply`](crate::Reply) variant it returns.
///
/// By-id reads fail as a whole when one id is malformed or erased, and answer in any order.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    /// `GET /account` → `Account`
    GetAccount { fields: Vec<AccountField> },

    /// `GET /contacts` → `Contacts`. With `me`, also the check whether a token works.
    ListContacts(ContactQuery),
    /// `GET /contacts/{ids}` → `Contacts`. Also finds deleted people.
    GetContacts { ids: Vec<Id>, fields: Vec<ContactField> },

    /// `GET /workflows` or `GET /spaces/{id}/workflows` → `Workflows`.
    /// The account's list leaves out the workflows of spaces.
    ListWorkflows { space: Option<Id> },
    /// `GET /customfields` or `GET /spaces/{id}/customfields` → `CustomFields`.
    /// The account's list includes the fields of spaces.
    ListCustomFields { space: Option<Id> },
    /// `GET /custom_item_types` or `GET /spaces/{id}/custom_item_types` → `CustomItemTypes`.
    /// The account's list leaves out the types of spaces.
    ListCustomItemTypes { space: Option<Id>, with_deleted: bool },
    /// `GET /colors` → `Colors`
    ListColors,

    /// `GET /spaces` → `Spaces`
    ListSpaces(SpaceQuery),
    /// `GET /folders`, `GET /spaces/{id}/folders` or `GET /folders/{id}/folders` → `FolderTree`
    /// if the query [has no filter](FolderQuery::is_tree), otherwise `Folders`.
    ListFolders { scope: FolderScope, query: FolderQuery },
    /// `GET /folders/{ids}` → `Folders`
    GetFolders { ids: Vec<Id>, fields: Vec<FolderField> },

    /// `GET /tasks`, `GET /spaces/{id}/tasks` or `GET /folders/{id}/tasks` → `Tasks`.
    /// Deleted tasks are listed under the account's recycle bin folder.
    ListTasks { scope: TaskScope, query: TaskQuery },
    /// `GET /tasks/{ids}` → `Tasks`
    GetTasks { ids: Vec<Id>, fields: Vec<TaskField> },
    /// `POST /folders/{id}/tasks` → `Tasks`. For a task that is only a subtask, use the account's
    /// root folder and set [`NewTask::super_tasks`].
    CreateTask { folder: Id, task: NewTask },
    /// `PUT /tasks/{id}` → `Tasks`
    UpdateTask { id: Id, change: TaskChange },
    /// `PUT /tasks/{ids}` → `Tasks`. Makes the same change to every task.
    UpdateTasks { ids: Vec<Id>, change: BulkTaskChange },
    /// `DELETE /tasks/{id}` → `Tasks`. Moves the task to the recycle bin.
    DeleteTask { id: Id },

    /// `GET /tasks/{id}/dependencies` or `GET /folders/{id}/dependencies` → `Dependencies`.
    /// A folder must be a project.
    ListDependencies { of: Item },
    /// `GET /dependencies/{ids}` → `Dependencies`
    GetDependencies { ids: Vec<Id> },
    /// `POST /tasks/{id}/dependencies` or `POST /folders/{id}/dependencies` → `Dependencies`
    CreateDependency { of: Item, dependency: NewDependency },
    /// `PUT /dependencies/{id}` → `Dependencies`. The ends cannot be changed.
    UpdateDependency { id: Id, change: DependencyChange },
    /// `DELETE /dependencies/{id}` → `Deleted`
    DeleteDependency { id: Id },

    /// `GET /comments` → `Comments`. Covers at most 7 days per request.
    ListRecentComments(RecentCommentQuery),
    /// `GET /tasks/{id}/comments` or `GET /folders/{id}/comments` → `Comments`, in no documented
    /// order.
    ListComments { of: Item, query: CommentQuery },
    /// `GET /comments/{id}/comments` → `Comments`
    ListReplies { comment: Id },
    /// `GET /comments/{ids}` → `Comments`
    GetComments { ids: Vec<Id>, query: CommentQuery },
    /// `POST /tasks/{id}/comments`, `POST /folders/{id}/comments` or
    /// `POST /comments/{id}/comments` → `Comments`. Notifies people.
    CreateComment { on: CommentTarget, comment: CommentText },
    /// `PUT /comments/{id}` → `Comments`. Only within 5 minutes after it was written.
    UpdateComment { id: Id, comment: CommentText },
    /// `DELETE /comments/{id}` → `Deleted`
    DeleteComment { id: Id },

    /// `GET /attachments` → `Attachments`. The range must be shorter than 31 days.
    ListRecentAttachments { created: InstantRange, versions: bool },
    /// `GET /tasks/{id}/attachments` or `GET /folders/{id}/attachments` → `Attachments`.
    /// Without `versions`, only the newest version of each file.
    ListAttachments { of: Item, versions: bool },
    /// `GET /attachments/{ids}` → `Attachments`
    GetAttachments { ids: Vec<Id>, versions: bool },
    /// `GET /attachments/{id}/url` → `AttachmentUrls`
    GetAttachmentUrl { id: Id },
    /// `GET /attachments/{id}/download` → `Saved`. The file appears at `save_to` only when it is
    /// complete, and replaces what was there.
    DownloadAttachment { id: Id, save_to: PathBuf },
    /// `GET /attachments/{id}/preview` → `Saved`, as for a download.
    DownloadPreview { id: Id, size: PreviewSize, save_to: PathBuf },
    /// `POST /tasks/{id}/attachments`, `POST /folders/{id}/attachments` or
    /// `PUT /attachments/{id}` → `Attachments`. Sends the content of the file at `source`.
    UploadAttachment { to: UploadTarget, file_name: String, source: PathBuf },
    /// `DELETE /attachments/{id}` → `Deleted`. **Cannot be undone**, not even in Wrike.
    DeleteAttachment { id: Id },

    /// `GET /approvals` → `Approvals`
    ListRecentApprovals(ApprovalQuery),
    /// `GET /tasks/{id}/approvals` or `GET /folders/{id}/approvals` → `Approvals`
    ListApprovals { of: Item },
    /// `GET /approvals/{ids}` → `Approvals`
    GetApprovals { ids: Vec<Id> },

    /// `GET /timelogs`, or the same below a task, folder or contact → `Timelogs`
    ListTimelogs { scope: TimelogScope, query: TimelogQuery },
    /// `GET /timelogs/{ids}` → `Timelogs`
    GetTimelogs { ids: Vec<Id>, plain_text: bool },
    /// `POST /tasks/{id}/timelogs` → `Timelogs`
    CreateTimelog { task: Id, timelog: NewTimelog },
    /// `PUT /timelogs/{id}` → `Timelogs`
    UpdateTimelog { id: Id, change: TimelogChange },
    /// `DELETE /timelogs/{id}` → `Deleted`
    DeleteTimelog { id: Id },
    /// `GET /timelog_categories` → `TimelogCategories`
    ListTimelogCategories,

    /// `GET /workschedules` → `WorkSchedules`. Like the next two, needs a permission that many
    /// tokens lack; the application must work when this fails with 403.
    ListWorkSchedules { with_users: bool },
    /// `GET /workschedules/{id}/workschedule_exclusions` → `ScheduleExclusions`
    ListScheduleExclusions { schedule: Id, range: DateRange },
    /// `GET /user_schedule_exclusions` → `UserExclusions`
    ListUserExclusions(UserExclusionQuery),
}

/// Something that comments, files and links can belong to.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Item {
    Task(Id),
    /// A folder or project.
    Folder(Id),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum FolderScope {
    /// Everything the user can see.
    Account,
    Space(Id),
    /// Folders below this one.
    Folder(Id),
}

/// `descendants` also returns tasks in folders below. It must always be chosen, because Wrike does
/// not document what happens without it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TaskScope {
    /// Everything the user can see.
    Account,
    Space {
        id: Id,
        descendants: bool,
    },
    Folder {
        id: Id,
        descendants: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum CommentTarget {
    Task(Id),
    Folder(Id),
    /// Reply to this comment.
    Comment(Id),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum UploadTarget {
    Task(Id),
    Folder(Id),
    /// Add a new version, which gets its own id, to this attachment.
    Attachment(Id),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TimelogScope {
    /// Everything the user can see.
    Account,
    Task(Id),
    Folder(Id),
    /// Time spent by this person.
    Contact(Id),
}

/// Declares parameters that are all optional.
macro_rules! parameters {
    ($($(#[$meta:meta])* pub struct $name:ident { $($body:tt)* })*) => {$(
        $(#[$meta])*
        #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
        #[serde(default, rename_all = "camelCase", deny_unknown_fields)]
        pub struct $name { $($body)* }
    )*};
}

parameters! {
    pub struct ContactQuery {
        /// Only the token's own user.
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        pub me: bool,
        /// Whether to return deleted or existing contacts. What Wrike does without it is unknown.
        pub deleted: Option<bool>,
        pub fields: Vec<ContactField>,
    }

    pub struct SpaceQuery {
        pub with_archived: Option<bool>,
        pub user_is_member: Option<bool>,
        pub fields: Vec<SpaceField>,
    }

    /// Any filter switches the answer from the short tree form to full folders, which is also the
    /// only form with pages. To list all folders in full, deleted ones included, filter by an
    /// `updated_date` since the year 2000.
    pub struct FolderQuery {
        pub permalink: Option<String>,
        /// Contains this text.
        pub title: Option<String>,
        /// `false` returns direct children only. Wrike's default is `true`.
        pub descendants: Option<bool>,
        /// `true` for projects only, `false` for folders only.
        pub project: Option<bool>,
        /// Look in the recycle bin. Not a filter in the sense above, and not allowed below a
        /// folder.
        pub deleted: Option<bool>,
        pub updated_date: Option<InstantRange>,
        pub page_size: Option<u32>,
        /// Expires after one hour.
        pub next_page_token: Option<String>,
        pub fields: Vec<FolderListField>,
    }

    /// Repeat every parameter, not only the token, when asking for the next page.
    pub struct TaskQuery {
        /// Contains this text.
        pub title: Option<String>,
        /// The task's link, exactly.
        pub permalink: Option<String>,
        pub status: Vec<StatusGroup>,
        pub custom_statuses: Vec<Id>,
        /// Any of these.
        pub authors: Vec<Id>,
        /// Any of these.
        pub responsibles: Vec<Id>,
        pub metadata: Option<MetadataFilter>,
        pub start_date: Option<LocalRange>,
        pub due_date: Option<LocalRange>,
        pub created_date: Option<InstantRange>,
        pub updated_date: Option<InstantRange>,
        pub completed_date: Option<InstantRange>,
        /// Whether to return subtasks as well. Always sent, because Wrike leaves them out silently.
        pub sub_tasks: bool,
        pub sort_field: Option<TaskSort>,
        pub sort_order: Option<SortOrder>,
        /// Always give one, at most [`MAX_PAGE_SIZE`].
        pub page_size: Option<u32>,
        pub next_page_token: Option<String>,
        /// Remove the markup from custom fields of type `Text`.
        pub plain_text_custom_fields: Option<bool>,
        pub fields: Vec<TaskListField>,
    }

    /// A task to create. Only the title is required.
    pub struct NewTask {
        pub title: String,
        /// HTML.
        pub description: Option<String>,
        pub importance: Option<Importance>,
        /// `None` lets Wrike choose the default.
        pub custom_status: Option<Id>,
        /// `None` creates an unscheduled task.
        pub dates: Option<Dates>,
        /// More folders, besides the one it is created in.
        pub parents: Vec<Id>,
        /// Parent tasks.
        pub super_tasks: Vec<Id>,
        pub responsibles: Vec<Id>,
        pub followers: Vec<Id>,
        /// Place it directly before this task in the manual order. Give this or `priority_after`.
        pub priority_before: Option<Id>,
        pub priority_after: Option<Id>,
        /// At most 100. A unique entry here is the way to find the task again if the answer to
        /// the create request is lost.
        pub metadata: Vec<MetadataChange>,
        /// At most 100.
        pub custom_fields: Vec<CustomFieldChange>,
        pub custom_item_type_id: Option<Id>,
        /// Extra fields to return.
        pub fields: Vec<TaskWriteField>,
    }

    /// What to change on one task. Everything that is not set stays as it is, except that `dates`
    /// always replaces the whole schedule.
    pub struct TaskChange {
        pub title: Option<String>,
        /// HTML. Wrike may store it in a slightly different form; keep what it returns.
        pub description: Option<String>,
        pub importance: Option<Importance>,
        pub custom_status: Option<Id>,
        pub dates: Option<Dates>,
        /// To move a task, add and remove in one request.
        pub add_parents: Vec<Id>,
        pub remove_parents: Vec<Id>,
        /// Parent tasks.
        pub add_super_tasks: Vec<Id>,
        pub remove_super_tasks: Vec<Id>,
        pub add_responsibles: Vec<Id>,
        pub remove_responsibles: Vec<Id>,
        /// There is no way to remove a follower.
        pub add_followers: Vec<Id>,
        /// Whether the token's own user follows the task.
        pub follow: Option<bool>,
        /// Place it directly before this task in the manual order. Give this or `priority_after`.
        pub priority_before: Option<Id>,
        pub priority_after: Option<Id>,
        /// At most 100.
        pub metadata: Vec<MetadataChange>,
        /// At most 100. Fields that are not named keep their value.
        pub custom_fields: Vec<CustomFieldChange>,
        /// `true` takes the task out of the recycle bin.
        pub restore: Option<bool>,
        pub convert_to_custom_item_type: Option<Id>,
        /// Extra fields to return.
        pub fields: Vec<TaskWriteField>,
    }

    /// What can be changed on many tasks at once. Title, dates and importance cannot.
    pub struct BulkTaskChange {
        /// HTML.
        pub description: Option<String>,
        pub custom_status: Option<Id>,
        pub add_parents: Vec<Id>,
        pub remove_parents: Vec<Id>,
        pub add_responsibles: Vec<Id>,
        pub remove_responsibles: Vec<Id>,
        /// At most 100.
        pub custom_fields: Vec<CustomFieldChange>,
        pub convert_to_custom_item_type: Option<Id>,
    }

    pub struct CommentQuery {
        /// Return plain text instead of HTML.
        pub plain_text: Option<bool>,
        /// Empty means regular comments only.
        pub types: Vec<CommentType>,
        pub fields: Vec<CommentField>,
    }

    pub struct RecentCommentQuery {
        /// At most 7 days. Without it, the last 7 days.
        pub created_date: Option<InstantRange>,
        /// Return plain text instead of HTML.
        pub plain_text: Option<bool>,
        /// Empty means regular comments only.
        pub types: Vec<CommentType>,
        /// Wrike's default is 1000. There are no pages.
        pub limit: Option<u32>,
        pub fields: Vec<CommentField>,
    }

    pub struct CommentText {
        /// HTML. Mentions work only in HTML.
        pub text: String,
        /// `true` if `text` is not HTML.
        pub plain_text: Option<bool>,
    }

    pub struct ApprovalQuery {
        pub statuses: Vec<ApprovalStatus>,
        pub updated_date: Option<InstantRange>,
        /// Any of these.
        pub approvers: Vec<Id>,
        /// Any of these still has to decide.
        pub pending_approvers: Vec<Id>,
        pub page_size: Option<u32>,
        pub next_page_token: Option<String>,
    }

    pub struct TimelogQuery {
        pub created_date: Option<InstantRange>,
        pub updated_date: Option<InstantRange>,
        pub tracked_date: Option<LocalRange>,
        /// Only the token's own user.
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        pub me: bool,
        /// Below a folder, also its subfolders. Wrike's default is `true`.
        pub descendants: Option<bool>,
        pub plain_text: Option<bool>,
        /// Without it, everything comes in one answer.
        pub page_size: Option<u32>,
        pub next_page_token: Option<String>,
        pub fields: Vec<TimelogField>,
    }

    pub struct TimelogChange {
        pub comment: Option<String>,
        /// 0 to 24.
        pub hours: Option<f64>,
        pub tracked_date: Option<Date>,
        pub category_id: Option<Id>,
        /// `true` if `comment` is not HTML.
        pub plain_text: Option<bool>,
    }

    pub struct UserExclusionQuery {
        pub date_range: Option<DateRange>,
        pub user_ids: Vec<Id>,
    }
}

impl FolderQuery {
    /// Whether Wrike answers with the short tree form, which has no pages.
    pub fn is_tree(&self) -> bool {
        self.permalink.is_none()
            && self.title.is_none()
            && self.descendants != Some(false)
            && self.project.is_none()
            && self.updated_date.is_none()
    }
}

/// The other end of a new link, seen from the item in the request.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum OtherEnd {
    /// This one comes first.
    Predecessor(Id),
    /// This one waits for the item in the request.
    Successor(Id),
}

/// Both ends must be tasks or both projects. Creating a link that exists is an error.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct NewDependency {
    pub other: OtherEnd,
    pub relation_type: RelationType,
    /// Working minutes. Negative means overlap.
    pub lag_time: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DependencyChange {
    /// Always required, even when only the lag changes.
    pub relation_type: RelationType,
    /// Working minutes. `None` keeps the current lag.
    pub lag_time: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewTimelog {
    pub comment: String,
    /// 0 to 24.
    pub hours: f64,
    pub tracked_date: Date,
    pub category_id: Option<Id>,
    /// `true` if `comment` is not HTML.
    pub plain_text: Option<bool>,
}

/// A schedule to send. Always complete: Wrike treats it as a whole.
///
/// The fields are public so that the simulator can interpret any combination, including harmful
/// ones: a duration without dates **clears the dates**, and a due date alone makes a milestone.
/// Build it with the functions below instead.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Dates {
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<DatesType>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<DateOrTime>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due: Option<DateOrTime>,
    /// Working minutes, 480 per day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_on_weekends: Option<bool>,
}

impl Dates {
    /// Not scheduled, with an optional estimate in working minutes.
    pub fn backlog(duration: Option<i64>) -> Self {
        Self { kind: Some(DatesType::Backlog), duration, ..Self::default() }
    }

    pub fn milestone(due: impl Into<DateOrTime>) -> Self {
        Self { kind: Some(DatesType::Milestone), due: Some(due.into()), ..Self::default() }
    }

    /// From start to due. Wrike works out the duration.
    pub fn span(start: impl Into<DateOrTime>, due: impl Into<DateOrTime>) -> Self {
        Self {
            kind: Some(DatesType::Planned),
            start: Some(start.into()),
            due: Some(due.into()),
            ..Self::default()
        }
    }

    /// From start, for this many working minutes. Wrike works out the due date.
    pub fn length(start: impl Into<DateOrTime>, duration: i64) -> Self {
        Self {
            kind: Some(DatesType::Planned),
            start: Some(start.into()),
            duration: Some(duration),
            ..Self::default()
        }
    }

    pub fn with_work_on_weekends(self, work_on_weekends: bool) -> Self {
        Self { work_on_weekends: Some(work_on_weekends), ..self }
    }
}

/// Sets or removes one custom field. For the format of the text see
/// [`wire::CustomFieldValue`](crate::wire::CustomFieldValue).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomFieldChange {
    pub id: Id,
    /// At most 4000 characters. `None` removes the value.
    pub value: Option<String>,
}

impl CustomFieldChange {
    /// For every type whose text is the value itself.
    pub fn text(id: impl Into<Id>, value: impl Into<String>) -> Self {
        Self { id: id.into(), value: Some(value.into()) }
    }

    /// For a `Multiple` field: a JSON list inside the string.
    pub fn choices<S: AsRef<str>>(id: impl Into<Id>, choices: &[S]) -> Self {
        let choices = choices.iter().map(|choice| choice.as_ref().into()).collect();
        Self::text(id, serde_json::Value::Array(choices).to_string())
    }

    /// For a `Contacts` field.
    pub fn contacts(id: impl Into<Id>, contacts: &[Id]) -> Self {
        let contacts: Vec<_> = contacts.iter().map(Id::as_str).collect();
        Self::text(id, contacts.join(", "))
    }

    pub fn clear(id: impl Into<Id>) -> Self {
        Self { id: id.into(), value: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetadataChange {
    /// Fewer than 50 characters from `A-Z a-z 0-9 _ -`.
    pub key: String,
    /// Fewer than 1000 characters. `None` removes the entry.
    pub value: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetadataFilter {
    pub key: String,
    /// `None` finds every item that has the key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

closed_enum! {
    pub enum TaskSort {
        CreatedDate = "CreatedDate",
        UpdatedDate = "UpdatedDate",
        CompletedDate = "CompletedDate",
        DueDate = "DueDate",
        Status = "Status",
        Importance = "Importance",
        Title = "Title",
        LastAccessDate = "LastAccessDate",
    }
}

closed_enum! {
    pub enum SortOrder {
        Ascending = "Asc",
        Descending = "Desc",
    }
}

closed_enum! {
    pub enum AccountField {
        Metadata = "metadata",
        CustomFields = "customFields",
        Subscription = "subscription",
    }
}

closed_enum! {
    pub enum ContactField {
        Metadata = "metadata",
        CustomFields = "customFields",
        JobRoleId = "jobRoleId",
        WorkScheduleId = "workScheduleId",
    }
}

closed_enum! {
    pub enum SpaceField {
        Members = "members",
        WorkScheduleId = "workScheduleId",
    }
}

closed_enum! {
    /// Extra fields for [`Request::ListFolders`]. Wrike ignores them in the tree form.
    pub enum FolderListField {
        SuperParentIds = "superParentIds",
        Metadata = "metadata",
        CustomItemTypeId = "customItemTypeId",
        CustomFields = "customFields",
        CustomColumnIds = "customColumnIds",
        ContractType = "contractType",
        Description = "description",
        AttachmentCount = "attachmentCount",
        HasAttachments = "hasAttachments",
        BriefDescription = "briefDescription",
        Space = "space",
        /// Only below a folder.
        Finance = "finance",
    }
}

closed_enum! {
    /// Extra fields for [`Request::GetFolders`]. The description, metadata and custom fields are
    /// always returned.
    pub enum FolderField {
        CustomItemTypeId = "customItemTypeId",
        CustomColumnIds = "customColumnIds",
        ContractType = "contractType",
        AttachmentCount = "attachmentCount",
        BriefDescription = "briefDescription",
        Finance = "finance",
    }
}

closed_enum! {
    /// Extra fields for [`Request::ListTasks`]. Leave `Description` out of large lists.
    pub enum TaskListField {
        AuthorIds = "authorIds",
        ResponsibleIds = "responsibleIds",
        ResponsiblePlaceholderIds = "responsiblePlaceholderIds",
        /// Also returns `followed_by_me`.
        FollowerIds = "followerIds",
        SharedIds = "sharedIds",
        ParentIds = "parentIds",
        SuperParentIds = "superParentIds",
        SuperTaskIds = "superTaskIds",
        SubTaskIds = "subTaskIds",
        DependencyIds = "dependencyIds",
        Description = "description",
        BriefDescription = "briefDescription",
        CustomFields = "customFields",
        CustomItemTypeId = "customItemTypeId",
        Metadata = "metadata",
        HasAttachments = "hasAttachments",
        AttachmentCount = "attachmentCount",
        Recurrent = "recurrent",
        BillingType = "billingType",
        WorkScheduleId = "workScheduleId",
        EffortAllocation = "effortAllocation",
        /// Only below a folder.
        Finance = "finance",
    }
}

closed_enum! {
    /// Extra fields for [`Request::GetTasks`]. Everything else is always returned.
    pub enum TaskField {
        /// Returned as `cascading_field_settings`.
        CascadingFields = "cascadingFields",
        CustomItemTypeId = "customItemTypeId",
        BillingType = "billingType",
        AttachmentCount = "attachmentCount",
        WorkScheduleId = "workScheduleId",
        ResponsiblePlaceholderIds = "responsiblePlaceholderIds",
        EffortAllocation = "effortAllocation",
        Recurrent = "recurrent",
        Finance = "finance",
    }
}

closed_enum! {
    /// Extra fields to return after creating or changing a task.
    pub enum TaskWriteField {
        /// Only when creating.
        CustomItemTypeId = "customItemTypeId",
        BillingType = "billingType",
        WorkScheduleId = "workScheduleId",
        EffortAllocation = "effortAllocation",
        ResponsiblePlaceholderIds = "responsiblePlaceholderIds",
    }
}

closed_enum! {
    pub enum CommentField {
        Type = "type",
    }
}

closed_enum! {
    pub enum TimelogField {
        ApprovalStatus = "approvalStatus",
        LockStatus = "lockStatus",
        ExportStatus = "exportStatus",
        BillingType = "billingType",
        /// Not in the account-wide list.
        Finance = "finance",
    }
}

closed_enum! {
    /// Width (`W`) or height (`H`) in pixels.
    pub enum PreviewSize {
        W44 = "w44",
        W100 = "w100",
        W200 = "w200",
        W300 = "w300",
        W400 = "w400",
        H400 = "h400",
    }
}
