use crate::wire;

/// One page of a list. For entities without paging, or when reading by id, it is the whole answer.
///
/// The token is an offset into live data, not a snapshot: rows that move during the walk can be
/// skipped or repeated. Absence from a paged list does not prove that something was deleted.
#[derive(Clone, Debug, PartialEq)]
pub struct Page<T> {
    /// In no particular order when read by id. Match on the id.
    pub items: Vec<T>,
    /// Send the same request again with this token to get the next page. `None` on the last one.
    pub next_page_token: Option<String>,
}

impl<T> Page<T> {
    /// A list that is complete in one page.
    pub fn whole(items: Vec<T>) -> Self {
        Self { items, next_page_token: None }
    }
}

/// The successful result of a [`Request`](crate::Request). Each request documents its variant.
///
/// Creating or changing something returns the full item in a list of one.
#[derive(Clone, Debug, PartialEq)]
pub enum Reply {
    Account(Box<wire::Account>),
    Contacts(Vec<wire::Contact>),
    Workflows(Vec<wire::Workflow>),
    CustomFields(Vec<wire::CustomField>),
    CustomItemTypes(Vec<wire::CustomItemType>),
    Colors(Vec<wire::Color>),
    Spaces(Vec<wire::Space>),
    Folders(Page<wire::Folder>),
    /// The short form that Wrike returns when folders are listed without any filter.
    FolderTree(Vec<wire::FolderNode>),
    Tasks(Page<wire::Task>),
    Dependencies(Vec<wire::Dependency>),
    Comments(Vec<wire::Comment>),
    Attachments(Vec<wire::Attachment>),
    AttachmentUrls(Vec<wire::AttachmentUrl>),
    Ids(Vec<wire::ConvertedId>),
    /// The bytes were written to the path named in the request.
    Saved {
        size: u64,
    },
    Approvals(Page<wire::Approval>),
    Timelogs(Page<wire::Timelog>),
    TimelogCategories(Vec<wire::TimelogCategory>),
    WorkSchedules(Vec<wire::WorkSchedule>),
    ScheduleExclusions(Vec<wire::ScheduleExclusion>),
    UserExclusions(Vec<wire::UserExclusion>),
    /// For the entities whose deletion returns nothing.
    Deleted,
}
