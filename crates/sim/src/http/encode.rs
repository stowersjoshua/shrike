//! From an [`api::Reply`] to Wrike's envelope.

use api::wire::Envelope;
use api::{Page, Reply, Request};
use serde::Serialize;

/// `None` for downloads, whose answer is the file itself.
pub(super) fn encode(request: &Request, reply: Reply) -> Option<serde_json::Result<Vec<u8>>> {
    Some(match reply {
        Reply::Account(account) => whole("accounts", vec![*account]),
        Reply::Contacts(rows) => whole("contacts", rows),
        Reply::Workflows(rows) => whole("workflows", rows),
        Reply::CustomFields(rows) => whole("customfields", rows),
        Reply::CustomItemTypes(rows) => whole("customItemTypes", rows),
        Reply::Colors(rows) => whole("colors", rows),
        Reply::Spaces(rows) => whole("spaces", rows),
        Reply::Folders(rows) => page("folders", rows),
        Reply::FolderTree(rows) => whole("folderTree", rows),
        Reply::Tasks(rows) => page("tasks", rows),
        Reply::Dependencies(rows) => whole("dependencies", rows),
        Reply::Comments(rows) => whole("comments", rows),
        Reply::Attachments(rows) => whole("attachments", rows),
        Reply::AttachmentUrls(rows) => whole("url", rows),
        Reply::Ids(rows) => whole("ids", rows),
        Reply::Approvals(rows) => page("approvals", rows),
        Reply::Timelogs(rows) => page("timelogs", rows),
        Reply::TimelogCategories(rows) => whole("timelogCategories", rows),
        Reply::WorkSchedules(rows) => whole("workschedules", rows),
        Reply::ScheduleExclusions(rows) => whole("workscheduleExclusions", rows),
        Reply::UserExclusions(rows) => whole("workscheduleUserExclusions", rows),
        Reply::Deleted => whole::<()>(
            match request {
                Request::DeleteDependency { .. } => "dependencies",
                Request::DeleteAttachment { .. } => "attachments",
                Request::DeleteTimelog { .. } => "timelogs",
                _ => "comments",
            },
            vec![],
        ),
        Reply::Saved { .. } => return None,
    })
}

fn whole<T: Serialize>(kind: &str, data: Vec<T>) -> serde_json::Result<Vec<u8>> {
    let envelope = Envelope { kind: kind.into(), next_page_token: None, response_size: None, data };
    serde_json::to_vec(&envelope)
}

fn page<T: Serialize>(kind: &str, page: Page<T>) -> serde_json::Result<Vec<u8>> {
    let envelope = Envelope {
        kind: kind.into(),
        response_size: page.next_page_token.is_some().then_some(page.items.len() as u64),
        next_page_token: page.next_page_token,
        data: page.items,
    };
    serde_json::to_vec(&envelope)
}
