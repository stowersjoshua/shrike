//! From an HTTP answer to a [`Reply`] or a [`NetError`], without any I/O.

use std::time::Duration;

use serde::Deserialize;
use serde::de::{DeserializeOwned, IgnoredAny};

use crate::wire::{self, Envelope, ErrorBody};
use crate::{NetError, Page, Reply, Request};

/// The parts of an HTTP answer that matter.
#[derive(Clone, Copy, Debug, Default)]
pub struct HttpResponse<'a> {
    pub status: u16,
    /// The header `Retry-After`: seconds or a date.
    pub retry_after: Option<&'a str>,
    /// The header `Date`, needed to understand a `Retry-After` date without a clock of our own.
    pub date: Option<&'a str>,
    pub body: &'a [u8],
}

impl Request {
    /// Reads Wrike's answer to this request.
    ///
    /// A successful status with an unreadable body is [`NetError::Ambiguous`]: a write was
    /// probably applied, but we do not know the result.
    pub fn read_response(&self, response: HttpResponse<'_>) -> Result<Reply, NetError> {
        if !(200..300).contains(&response.status) {
            return Err(read_error(response));
        }
        let body = response.body;
        match self {
            Self::GetAccount { .. } => match list(body)?.pop() {
                Some(account) => Ok(Reply::Account(Box::new(account))),
                None => Err(unreadable("there is no account in it")),
            },
            Self::ListContacts(_) | Self::GetContacts { .. } => list(body).map(Reply::Contacts),
            Self::ListWorkflows { .. } => list(body).map(Reply::Workflows),
            Self::ListCustomFields { .. } => list(body).map(Reply::CustomFields),
            Self::ListCustomItemTypes { .. } => list(body).map(Reply::CustomItemTypes),
            Self::ListColors => list(body).map(Reply::Colors),
            Self::ListSpaces(_) => list(body).map(Reply::Spaces),
            // Which form it is depends on the parameters in ways Wrike does not fully document.
            Self::ListFolders { .. } if kind(body)? == "folderTree" => {
                list::<wire::FolderNode>(body).map(Reply::FolderTree)
            }
            Self::ListFolders { .. }
            | Self::GetFolders { .. }
            | Self::CreateFolder { .. }
            | Self::UpdateFolder { .. }
            | Self::DeleteFolder { .. } => page(body).map(Reply::Folders),
            Self::ListTasks { .. }
            | Self::GetTasks { .. }
            | Self::CreateTask { .. }
            | Self::UpdateTask { .. }
            | Self::UpdateTasks { .. }
            | Self::DeleteTask { .. } => page(body).map(Reply::Tasks),
            Self::ListDependencies { .. }
            | Self::GetDependencies { .. }
            | Self::CreateDependency { .. }
            | Self::UpdateDependency { .. } => list(body).map(Reply::Dependencies),
            Self::ListRecentComments(_)
            | Self::ListComments { .. }
            | Self::ListReplies { .. }
            | Self::GetComments { .. }
            | Self::CreateComment { .. }
            | Self::UpdateComment { .. } => list(body).map(Reply::Comments),
            Self::ListRecentAttachments { .. }
            | Self::ListAttachments { .. }
            | Self::GetAttachments { .. }
            | Self::UploadAttachment { .. } => list(body).map(Reply::Attachments),
            Self::GetAttachmentUrl { .. } => list(body).map(Reply::AttachmentUrls),
            Self::ConvertAttachmentNumbers { .. } => list(body).map(Reply::Ids),
            Self::DownloadAttachment { .. } | Self::DownloadPreview { .. } => {
                Ok(Reply::Saved { size: body.len() as u64 })
            }
            Self::ListRecentApprovals(_)
            | Self::ListApprovals { .. }
            | Self::GetApprovals { .. } => page(body).map(Reply::Approvals),
            Self::ListTimelogs { .. }
            | Self::GetTimelogs { .. }
            | Self::CreateTimelog { .. }
            | Self::UpdateTimelog { .. } => page(body).map(Reply::Timelogs),
            Self::ListTimelogCategories => list(body).map(Reply::TimelogCategories),
            Self::ListWorkSchedules { .. } => list(body).map(Reply::WorkSchedules),
            Self::ListScheduleExclusions { .. } => list(body).map(Reply::ScheduleExclusions),
            Self::ListUserExclusions(_) => list(body).map(Reply::UserExclusions),
            Self::DeleteDependency { .. }
            | Self::DeleteComment { .. }
            | Self::DeleteAttachment { .. }
            | Self::DeleteTimelog { .. } => list::<IgnoredAny>(body).map(|_| Reply::Deleted),
        }
    }
}

fn page<T: DeserializeOwned>(body: &[u8]) -> Result<Page<T>, NetError> {
    let envelope: Envelope<T> = json(body)?;
    let next_page_token = envelope.next_page_token.filter(|token| !token.is_empty());
    Ok(Page { items: envelope.data, next_page_token })
}

fn list<T: DeserializeOwned>(body: &[u8]) -> Result<Vec<T>, NetError> {
    page(body).map(|page| page.items)
}

fn kind(body: &[u8]) -> Result<String, NetError> {
    #[derive(Deserialize)]
    struct Kind {
        #[serde(default)]
        kind: String,
    }
    json::<Kind>(body).map(|envelope| envelope.kind)
}

fn json<T: DeserializeOwned>(body: &[u8]) -> Result<T, NetError> {
    // The error's own text can quote the body, which must not end up in a log.
    serde_json::from_slice(body).map_err(|error| {
        let problem = if error.is_data() { "unexpected content" } else { "not JSON" };
        let (line, column) = (error.line(), error.column());
        unreadable(&format!("{problem} at line {line}, column {column}"))
    })
}

fn unreadable(problem: &str) -> NetError {
    NetError::Ambiguous { reason: format!("the answer could not be read: {problem}") }
}

fn read_error(response: HttpResponse<'_>) -> NetError {
    let code = response.status;
    let retry_after = response.retry_after.and_then(|value| read_retry_after(value, response.date));
    match serde_json::from_slice::<ErrorBody>(response.body) {
        Ok(body) => NetError::Status {
            code,
            error: Some(body.error),
            description: body.error_description,
            retry_after,
        },
        Err(_) => NetError::Status {
            code,
            error: None,
            description: "the answer has no explanation in Wrike's format".into(),
            retry_after,
        },
    }
}

fn read_retry_after(value: &str, now: Option<&str>) -> Option<Duration> {
    let value = value.trim();
    if let Ok(seconds) = value.parse() {
        return Some(Duration::from_secs(seconds));
    }
    let instant = |text: &str| jiff::fmt::rfc2822::DateTimeParser::new().parse_timestamp(text).ok();
    let wait = instant(value)?.duration_since(instant(now?.trim())?);
    // A date in the past means now.
    Some(Duration::try_from(wait).unwrap_or_default())
}
