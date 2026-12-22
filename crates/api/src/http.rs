//! Between [`Request`] and HTTP, without any I/O.

use std::path::PathBuf;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::params::{self, Pairs};
use crate::request::*;
use crate::wire::RelationType;
use crate::{DateRange, Id, InstantRange, NetError, Request};

/// What every path in [`HttpRequest`] is relative to.
pub const BASE_PATH: &str = "/api/v4";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Method {
    Get,
    Post,
    Put,
    Delete,
}

impl Method {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Delete => "DELETE",
        }
    }
}

/// A request ready to be sent. Contains what the user wrote, so do not log it; see
/// [`HttpRequest::endpoint`] for that.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpRequest {
    pub method: Method,
    /// Percent-encoded, below [`BASE_PATH`], such as `/tasks/ID1,ID2`.
    pub path: String,
    /// Percent-encoded, without the question mark. Empty if there are no parameters.
    pub query: String,
    pub body: Body,
    /// Where the answer's bytes go. `None` for an answer in JSON.
    pub save_to: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Body {
    Empty,
    /// `application/x-www-form-urlencoded`
    Form(String),
    /// The raw content of a file, `application/octet-stream`. The name goes in the header
    /// `X-File-Name`, encoded with [`Body::file_name_header`].
    File {
        name: String,
        source: PathBuf,
    },
}

impl Body {
    /// Percent-encoded UTF-8. How Wrike reads names outside ASCII is not documented.
    pub fn file_name_header(name: &str) -> String {
        params::percent_encode(name)
    }
}

impl HttpRequest {
    /// The path with ids replaced, such as `/tasks/_/comments`. Safe to log.
    pub fn endpoint(&self) -> String {
        // The path starts with a slash, so names are at odd places and ids at even ones.
        let segments = self.path.split('/').enumerate();
        let segments = segments.map(|(place, segment)| match place {
            0 => "",
            place if place % 2 == 0 => "_",
            _ => segment,
        });
        segments.collect::<Vec<_>>().join("/")
    }
}

/// Why a [`Request`] cannot be turned into HTTP. Becomes [`NetError::Invalid`].
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct InvalidRequest(String);

impl From<InvalidRequest> for NetError {
    fn from(error: InvalidRequest) -> Self {
        Self::Invalid { reason: error.0 }
    }
}

/// Why HTTP cannot be read as a [`Request`].
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    /// No operation has this method and path. Wrike says `method_not_found`.
    #[error("no operation has this method and path")]
    UnknownMethod,
    /// A parameter is unknown, missing or malformed. Wrike says `invalid_parameter`.
    #[error("{0}")]
    InvalidParameter(String),
}

// Parameters of requests whose fields are not a struct of their own.

#[derive(Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Nothing {}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Fields<F> {
    // Not `default` on the struct, which would ask for `F: Default`.
    #[serde(default = "Vec::new")]
    fields: Vec<F>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct WithDeleted {
    with_deleted: bool,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Versions {
    versions: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RecentAttachments {
    created_date: InstantRange,
    #[serde(default)]
    versions: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Preview {
    size: PreviewSize,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct PlainText {
    plain_text: bool,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct Within {
    date_range: DateRange,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum WorkScheduleField {
    UserIds,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DependencyForm {
    predecessor_id: Option<Id>,
    successor_id: Option<Id>,
    relation_type: RelationType,
    #[serde(default)]
    lag_time: i64,
}

impl Request {
    /// Turns the request into HTTP. Fails for an empty id, too many ids and the like, which
    /// could otherwise reach a different operation than the one intended.
    pub fn to_http(&self) -> Result<HttpRequest, InvalidRequest> {
        use Method::{Delete, Get, Post, Put};
        let none = &Nothing {};
        match self {
            Self::GetAccount { fields } => call(Get, "/account".into(), &with(fields)),

            Self::ListContacts(query) => call(Get, "/contacts".into(), query),
            Self::GetContacts { ids, fields } => call(Get, many("contacts", ids)?, &with(fields)),

            Self::ListWorkflows { space } => call(Get, in_space(space, "workflows")?, none),
            Self::ListCustomFields { space } => call(Get, in_space(space, "customfields")?, none),
            Self::ListCustomItemTypes { space, with_deleted } => {
                let params = WithDeleted { with_deleted: *with_deleted };
                call(Get, in_space(space, "custom_item_types")?, &params)
            }
            Self::ListColors => call(Get, "/colors".into(), none),

            Self::ListSpaces(query) => call(Get, "/spaces".into(), query),
            Self::ListFolders { scope, query } => {
                let path = match scope {
                    FolderScope::Account => "/folders".into(),
                    FolderScope::Space(id) => below("spaces", id, "folders")?,
                    FolderScope::Folder(id) => below("folders", id, "folders")?,
                };
                call(Get, path, query)
            }
            Self::GetFolders { ids, fields } => call(Get, many("folders", ids)?, &with(fields)),

            Self::ListTasks { scope, query } => {
                let (path, descendants) = match scope {
                    TaskScope::Account => ("/tasks".into(), None),
                    TaskScope::Space { id, descendants } => {
                        (below("spaces", id, "tasks")?, Some(descendants))
                    }
                    TaskScope::Folder { id, descendants } => {
                        (below("folders", id, "tasks")?, Some(descendants))
                    }
                };
                let mut pairs = pairs(query)?;
                if let Some(descendants) = descendants {
                    pairs.insert(0, ("descendants".into(), descendants.to_string()));
                }
                Ok(from_parts(Get, path, &pairs))
            }
            Self::GetTasks { ids, fields } => call(Get, many("tasks", ids)?, &with(fields)),
            Self::CreateTask { folder, task } => {
                call(Post, below("folders", folder, "tasks")?, task)
            }
            Self::UpdateTask { id, change } => call(Put, one("tasks", id)?, change),
            Self::UpdateTasks { ids, change } => {
                call(Put, at_most(MAX_IDS_PER_UPDATE, "tasks", ids)?, change)
            }
            Self::DeleteTask { id } => call(Delete, one("tasks", id)?, none),

            Self::ListDependencies { of } => call(Get, of_item(of, "dependencies")?, none),
            Self::GetDependencies { ids } => call(Get, many("dependencies", ids)?, none),
            Self::CreateDependency { of, dependency } => {
                let (predecessor_id, successor_id) = match &dependency.other {
                    OtherEnd::Predecessor(id) => (Some(id.clone()), None),
                    OtherEnd::Successor(id) => (None, Some(id.clone())),
                };
                let form = DependencyForm {
                    predecessor_id,
                    successor_id,
                    relation_type: dependency.relation_type.clone(),
                    lag_time: dependency.lag_time,
                };
                call(Post, of_item(of, "dependencies")?, &form)
            }
            Self::UpdateDependency { id, change } => call(Put, one("dependencies", id)?, change),
            Self::DeleteDependency { id } => call(Delete, one("dependencies", id)?, none),

            Self::ListRecentComments(query) => call(Get, "/comments".into(), query),
            Self::ListComments { of, query } => call(Get, of_item(of, "comments")?, query),
            Self::ListReplies { comment } => {
                call(Get, below("comments", comment, "comments")?, none)
            }
            Self::GetComments { ids, query } => call(Get, many("comments", ids)?, query),
            Self::CreateComment { on, comment } => {
                let path = match on {
                    CommentTarget::Task(id) => below("tasks", id, "comments")?,
                    CommentTarget::Folder(id) => below("folders", id, "comments")?,
                    CommentTarget::Comment(id) => below("comments", id, "comments")?,
                };
                call(Post, path, comment)
            }
            Self::UpdateComment { id, comment } => call(Put, one("comments", id)?, comment),
            Self::DeleteComment { id } => call(Delete, one("comments", id)?, none),

            Self::ListRecentAttachments { created, versions } => {
                let params = RecentAttachments { created_date: *created, versions: *versions };
                call(Get, "/attachments".into(), &params)
            }
            Self::ListAttachments { of, versions } => {
                call(Get, of_item(of, "attachments")?, &Versions { versions: *versions })
            }
            Self::GetAttachments { ids, versions } => {
                call(Get, many("attachments", ids)?, &Versions { versions: *versions })
            }
            Self::GetAttachmentUrl { id } => call(Get, below("attachments", id, "url")?, none),
            Self::DownloadAttachment { id, save_to } => {
                let request = call(Get, below("attachments", id, "download")?, none)?;
                Ok(HttpRequest { save_to: Some(save_to.clone()), ..request })
            }
            Self::DownloadPreview { id, size, save_to } => {
                let path = below("attachments", id, "preview")?;
                let request = call(Get, path, &Preview { size: *size })?;
                Ok(HttpRequest { save_to: Some(save_to.clone()), ..request })
            }
            Self::UploadAttachment { to, file_name, source } => {
                if file_name.is_empty() {
                    return Err(InvalidRequest("the attached file has no name".into()));
                }
                let (method, path) = match to {
                    UploadTarget::Task(id) => (Post, below("tasks", id, "attachments")?),
                    UploadTarget::Folder(id) => (Post, below("folders", id, "attachments")?),
                    UploadTarget::Attachment(id) => (Put, one("attachments", id)?),
                };
                let body = Body::File { name: file_name.clone(), source: source.clone() };
                Ok(HttpRequest { method, path, query: String::new(), body, save_to: None })
            }
            Self::DeleteAttachment { id } => call(Delete, one("attachments", id)?, none),

            Self::ListRecentApprovals(query) => call(Get, "/approvals".into(), query),
            Self::ListApprovals { of } => call(Get, of_item(of, "approvals")?, none),
            Self::GetApprovals { ids } => call(Get, many("approvals", ids)?, none),

            Self::ListTimelogs { scope, query } => {
                let path = match scope {
                    TimelogScope::Account => "/timelogs".into(),
                    TimelogScope::Task(id) => below("tasks", id, "timelogs")?,
                    TimelogScope::Folder(id) => below("folders", id, "timelogs")?,
                    TimelogScope::Contact(id) => below("contacts", id, "timelogs")?,
                };
                call(Get, path, query)
            }
            Self::GetTimelogs { ids, plain_text } => {
                call(Get, many("timelogs", ids)?, &PlainText { plain_text: *plain_text })
            }
            Self::CreateTimelog { task, timelog } => {
                finite(Some(timelog.hours))?;
                call(Post, below("tasks", task, "timelogs")?, timelog)
            }
            Self::UpdateTimelog { id, change } => {
                finite(change.hours)?;
                call(Put, one("timelogs", id)?, change)
            }
            Self::DeleteTimelog { id } => call(Delete, one("timelogs", id)?, none),
            Self::ListTimelogCategories => call(Get, "/timelog_categories".into(), none),

            Self::ListWorkSchedules { with_users } => {
                let fields = if *with_users { vec![WorkScheduleField::UserIds] } else { vec![] };
                call(Get, "/workschedules".into(), &with(&fields))
            }
            Self::ListScheduleExclusions { schedule, range } => {
                let path = below("workschedules", schedule, "workschedule_exclusions")?;
                call(Get, path, &Within { date_range: *range })
            }
            Self::ListUserExclusions(query) => call(Get, "/user_schedule_exclusions".into(), query),
        }
    }

    /// Reads HTTP as a request: the reverse of [`Request::to_http`], for a server that pretends
    /// to be Wrike. Stricter than Wrike: it accepts only what this crate can send.
    pub fn from_http(http: &HttpRequest) -> Result<Self, DecodeError> {
        use Method::{Delete, Get, Post, Put};
        let path = http.path.strip_prefix('/').ok_or(DecodeError::UnknownMethod)?;
        let segments: Vec<&str> = path.split('/').collect();

        if let Body::File { name, source } = &http.body {
            let to = match (http.method, segments.as_slice()) {
                (Post, ["tasks", id, "attachments"]) => UploadTarget::Task(read_id(id)?),
                (Post, ["folders", id, "attachments"]) => UploadTarget::Folder(read_id(id)?),
                (Put, ["attachments", id]) => UploadTarget::Attachment(read_id(id)?),
                _ => return Err(DecodeError::UnknownMethod),
            };
            return Ok(Self::UploadAttachment {
                to,
                file_name: name.clone(),
                source: source.clone(),
            });
        }

        let form = if let Body::Form(form) = &http.body { form } else { "" };
        let malformed = || DecodeError::InvalidParameter("malformed percent-encoding".into());
        let mut pairs = params::decode(&http.query).ok_or_else(malformed)?;
        pairs.extend(params::decode(form).ok_or_else(malformed)?);
        let save_to = || {
            let missing = || DecodeError::InvalidParameter("no place to save the answer".into());
            http.save_to.clone().ok_or_else(missing)
        };

        let request = match (http.method, segments.as_slice()) {
            (Get, ["account"]) => Self::GetAccount { fields: fields(pairs)? },

            (Get, ["contacts"]) => Self::ListContacts(read(pairs)?),
            (Get, ["contacts", ids]) => {
                Self::GetContacts { ids: read_ids(ids)?, fields: fields(pairs)? }
            }

            (Get, ["workflows"]) => nothing(pairs, Self::ListWorkflows { space: None })?,
            (Get, ["spaces", id, "workflows"]) => {
                nothing(pairs, Self::ListWorkflows { space: Some(read_id(id)?) })?
            }
            (Get, ["customfields"]) => nothing(pairs, Self::ListCustomFields { space: None })?,
            (Get, ["spaces", id, "customfields"]) => {
                nothing(pairs, Self::ListCustomFields { space: Some(read_id(id)?) })?
            }
            (Get, ["custom_item_types"]) => {
                let WithDeleted { with_deleted } = read(pairs)?;
                Self::ListCustomItemTypes { space: None, with_deleted }
            }
            (Get, ["spaces", id, "custom_item_types"]) => {
                let WithDeleted { with_deleted } = read(pairs)?;
                Self::ListCustomItemTypes { space: Some(read_id(id)?), with_deleted }
            }
            (Get, ["colors"]) => nothing(pairs, Self::ListColors)?,

            (Get, ["spaces"]) => Self::ListSpaces(read(pairs)?),
            (Get, ["folders"]) => {
                Self::ListFolders { scope: FolderScope::Account, query: read(pairs)? }
            }
            (Get, ["spaces", id, "folders"]) => {
                Self::ListFolders { scope: FolderScope::Space(read_id(id)?), query: read(pairs)? }
            }
            (Get, ["folders", id, "folders"]) => {
                Self::ListFolders { scope: FolderScope::Folder(read_id(id)?), query: read(pairs)? }
            }
            (Get, ["folders", ids]) => {
                Self::GetFolders { ids: read_ids(ids)?, fields: fields(pairs)? }
            }

            (Get, ["tasks"]) => Self::ListTasks { scope: TaskScope::Account, query: read(pairs)? },
            (Get, ["spaces", id, "tasks"]) => {
                let (id, descendants) = (read_id(id)?, take_descendants(&mut pairs)?);
                Self::ListTasks { scope: TaskScope::Space { id, descendants }, query: read(pairs)? }
            }
            (Get, ["folders", id, "tasks"]) => {
                let (id, descendants) = (read_id(id)?, take_descendants(&mut pairs)?);
                Self::ListTasks {
                    scope: TaskScope::Folder { id, descendants },
                    query: read(pairs)?,
                }
            }
            (Get, ["tasks", ids]) => Self::GetTasks { ids: read_ids(ids)?, fields: fields(pairs)? },
            (Post, ["folders", id, "tasks"]) => {
                Self::CreateTask { folder: read_id(id)?, task: read(pairs)? }
            }
            // One id allows more changes, so a bulk change of one task reads as a single one.
            (Put, ["tasks", ids]) if ids.contains(',') => {
                Self::UpdateTasks { ids: read_ids(ids)?, change: read(pairs)? }
            }
            (Put, ["tasks", id]) => Self::UpdateTask { id: read_id(id)?, change: read(pairs)? },
            (Delete, ["tasks", id]) => nothing(pairs, Self::DeleteTask { id: read_id(id)? })?,

            (Get, ["dependencies", ids]) => {
                nothing(pairs, Self::GetDependencies { ids: read_ids(ids)? })?
            }
            (Put, ["dependencies", id]) => {
                Self::UpdateDependency { id: read_id(id)?, change: read(pairs)? }
            }
            (Delete, ["dependencies", id]) => {
                nothing(pairs, Self::DeleteDependency { id: read_id(id)? })?
            }

            (Get, ["comments"]) => Self::ListRecentComments(read(pairs)?),
            (Get, ["comments", id, "comments"]) => {
                nothing(pairs, Self::ListReplies { comment: read_id(id)? })?
            }
            (Get, ["comments", ids]) => {
                Self::GetComments { ids: read_ids(ids)?, query: read(pairs)? }
            }
            (Post, ["tasks", id, "comments"]) => {
                Self::CreateComment { on: CommentTarget::Task(read_id(id)?), comment: read(pairs)? }
            }
            (Post, ["folders", id, "comments"]) => Self::CreateComment {
                on: CommentTarget::Folder(read_id(id)?),
                comment: read(pairs)?,
            },
            (Post, ["comments", id, "comments"]) => Self::CreateComment {
                on: CommentTarget::Comment(read_id(id)?),
                comment: read(pairs)?,
            },
            (Put, ["comments", id]) => {
                Self::UpdateComment { id: read_id(id)?, comment: read(pairs)? }
            }
            (Delete, ["comments", id]) => nothing(pairs, Self::DeleteComment { id: read_id(id)? })?,

            (Get, ["attachments"]) => {
                let RecentAttachments { created_date, versions } = read(pairs)?;
                Self::ListRecentAttachments { created: created_date, versions }
            }
            (Get, ["attachments", id, "url"]) => {
                nothing(pairs, Self::GetAttachmentUrl { id: read_id(id)? })?
            }
            (Get, ["attachments", id, "download"]) => {
                let request = Self::DownloadAttachment { id: read_id(id)?, save_to: save_to()? };
                nothing(pairs, request)?
            }
            (Get, ["attachments", id, "preview"]) => {
                let Preview { size } = read(pairs)?;
                Self::DownloadPreview { id: read_id(id)?, size, save_to: save_to()? }
            }
            (Get, ["attachments", ids]) => {
                let Versions { versions } = read(pairs)?;
                Self::GetAttachments { ids: read_ids(ids)?, versions }
            }
            (Delete, ["attachments", id]) => {
                nothing(pairs, Self::DeleteAttachment { id: read_id(id)? })?
            }

            (Get, ["approvals"]) => Self::ListRecentApprovals(read(pairs)?),
            (Get, ["approvals", ids]) => {
                nothing(pairs, Self::GetApprovals { ids: read_ids(ids)? })?
            }

            (Get, ["timelogs"]) => {
                Self::ListTimelogs { scope: TimelogScope::Account, query: read(pairs)? }
            }
            (Get, ["tasks", id, "timelogs"]) => {
                Self::ListTimelogs { scope: TimelogScope::Task(read_id(id)?), query: read(pairs)? }
            }
            (Get, ["folders", id, "timelogs"]) => Self::ListTimelogs {
                scope: TimelogScope::Folder(read_id(id)?),
                query: read(pairs)?,
            },
            (Get, ["contacts", id, "timelogs"]) => Self::ListTimelogs {
                scope: TimelogScope::Contact(read_id(id)?),
                query: read(pairs)?,
            },
            (Get, ["timelogs", ids]) => {
                let PlainText { plain_text } = read(pairs)?;
                Self::GetTimelogs { ids: read_ids(ids)?, plain_text }
            }
            (Post, ["tasks", id, "timelogs"]) => {
                Self::CreateTimelog { task: read_id(id)?, timelog: read(pairs)? }
            }
            (Put, ["timelogs", id]) => {
                Self::UpdateTimelog { id: read_id(id)?, change: read(pairs)? }
            }
            (Delete, ["timelogs", id]) => nothing(pairs, Self::DeleteTimelog { id: read_id(id)? })?,
            (Get, ["timelog_categories"]) => nothing(pairs, Self::ListTimelogCategories)?,

            (Get, ["workschedules"]) => {
                let fields: Vec<WorkScheduleField> = fields(pairs)?;
                Self::ListWorkSchedules { with_users: !fields.is_empty() }
            }
            (Get, ["workschedules", id, "workschedule_exclusions"]) => {
                let Within { date_range } = read(pairs)?;
                Self::ListScheduleExclusions { schedule: read_id(id)?, range: date_range }
            }
            (Get, ["user_schedule_exclusions"]) => Self::ListUserExclusions(read(pairs)?),

            (method, [kind @ ("tasks" | "folders"), id, list]) => {
                let id = read_id(id)?;
                let of = if *kind == "tasks" { Item::Task(id) } else { Item::Folder(id) };
                match (method, *list) {
                    (Get, "dependencies") => nothing(pairs, Self::ListDependencies { of })?,
                    (Post, "dependencies") => {
                        Self::CreateDependency { of, dependency: read_dependency(pairs)? }
                    }
                    (Get, "comments") => Self::ListComments { of, query: read(pairs)? },
                    (Get, "attachments") => {
                        let Versions { versions } = read(pairs)?;
                        Self::ListAttachments { of, versions }
                    }
                    (Get, "approvals") => nothing(pairs, Self::ListApprovals { of })?,
                    _ => return Err(DecodeError::UnknownMethod),
                }
            }
            _ => return Err(DecodeError::UnknownMethod),
        };
        Ok(request)
    }
}

// Encoding.

fn with<F: Clone>(fields: &[F]) -> Fields<F> {
    Fields { fields: fields.to_vec() }
}

fn pairs<P: Serialize>(params: &P) -> Result<Pairs, InvalidRequest> {
    params::to_pairs(params).map_err(|_| InvalidRequest("a parameter cannot be written".into()))
}

fn call<P: Serialize>(
    method: Method,
    path: String,
    params: &P,
) -> Result<HttpRequest, InvalidRequest> {
    Ok(from_parts(method, path, &pairs(params)?))
}

/// Parameters of a write go in the body: it has no length limit and does not end up in logs.
fn from_parts(method: Method, path: String, pairs: &Pairs) -> HttpRequest {
    let encoded = params::encode(pairs);
    let (query, body) = match method {
        Method::Get | Method::Delete => (encoded, Body::Empty),
        Method::Post | Method::Put => (String::new(), Body::Form(encoded)),
    };
    HttpRequest { method, path, query, body, save_to: None }
}

fn segment(id: &Id) -> Result<String, InvalidRequest> {
    match id.as_str() {
        "" => Err(InvalidRequest("an id is empty".into())),
        // These change the path even when percent-encoded.
        "." | ".." => Err(InvalidRequest("an id is not usable in an address".into())),
        id => Ok(params::percent_encode(id)),
    }
}

fn one(entity: &str, id: &Id) -> Result<String, InvalidRequest> {
    Ok(format!("/{entity}/{}", segment(id)?))
}

fn below(entity: &str, id: &Id, list: &str) -> Result<String, InvalidRequest> {
    Ok(format!("/{entity}/{}/{list}", segment(id)?))
}

fn in_space(space: &Option<Id>, list: &str) -> Result<String, InvalidRequest> {
    match space {
        Some(id) => below("spaces", id, list),
        None => Ok(format!("/{list}")),
    }
}

fn of_item(item: &Item, list: &str) -> Result<String, InvalidRequest> {
    match item {
        Item::Task(id) => below("tasks", id, list),
        Item::Folder(id) => below("folders", id, list),
    }
}

fn many(entity: &str, ids: &[Id]) -> Result<String, InvalidRequest> {
    at_most(MAX_IDS_PER_READ, entity, ids)
}

fn at_most(limit: usize, entity: &str, ids: &[Id]) -> Result<String, InvalidRequest> {
    if ids.is_empty() {
        return Err(InvalidRequest("no ids were given".into()));
    }
    if ids.len() > limit {
        return Err(InvalidRequest(format!("{} ids were given, at most {limit} fit", ids.len())));
    }
    let ids: Vec<_> = ids.iter().map(segment).collect::<Result<_, _>>()?;
    Ok(format!("/{entity}/{}", ids.join(",")))
}

/// JSON has no way to write the others, so they would be dropped silently.
fn finite(hours: Option<f64>) -> Result<(), InvalidRequest> {
    match hours {
        Some(hours) if !hours.is_finite() => {
            Err(InvalidRequest("the number of hours is not a number".into()))
        }
        _ => Ok(()),
    }
}

// Decoding.

fn read<P: DeserializeOwned>(pairs: Pairs) -> Result<P, DecodeError> {
    params::from_pairs(pairs).map_err(DecodeError::InvalidParameter)
}

fn fields<F: DeserializeOwned>(pairs: Pairs) -> Result<Vec<F>, DecodeError> {
    read::<Fields<F>>(pairs).map(|params| params.fields)
}

fn nothing(pairs: Pairs, request: Request) -> Result<Request, DecodeError> {
    read::<Nothing>(pairs).map(|Nothing {}| request)
}

fn read_id(segment: &str) -> Result<Id, DecodeError> {
    match params::percent_decode(segment) {
        Some(id) if !id.is_empty() => Ok(Id::new(id)),
        _ => Err(DecodeError::InvalidParameter("malformed id".into())),
    }
}

fn read_ids(segment: &str) -> Result<Vec<Id>, DecodeError> {
    segment.split(',').map(read_id).collect()
}

fn take_descendants(pairs: &mut Pairs) -> Result<bool, DecodeError> {
    let place = pairs.iter().position(|(name, _)| name == "descendants");
    let value = place.map(|place| pairs.remove(place).1);
    value.and_then(|value| value.parse().ok()).ok_or_else(|| {
        DecodeError::InvalidParameter("`descendants` must be `true` or `false`".into())
    })
}

fn read_dependency(pairs: Pairs) -> Result<NewDependency, DecodeError> {
    let form: DependencyForm = read(pairs)?;
    let other = match (form.predecessor_id, form.successor_id) {
        (Some(id), None) => OtherEnd::Predecessor(id),
        (None, Some(id)) => OtherEnd::Successor(id),
        _ => {
            let message = "give either `predecessorId` or `successorId`";
            return Err(DecodeError::InvalidParameter(message.into()));
        }
    };
    Ok(NewDependency { other, relation_type: form.relation_type, lag_time: form.lag_time })
}
