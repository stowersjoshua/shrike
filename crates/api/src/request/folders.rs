//! Parameters of requests about folders.

use super::MetadataChange;
use crate::{Id, InstantRange};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum FolderScope {
    /// Everything the user can see.
    Account,
    Space(Id),
    /// Folders below this one.
    Folder(Id),
}

parameters! {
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

    /// A folder to create. Only the title is required.
    pub struct NewFolder {
        pub title: String,
        /// At most 100. A unique entry here is the way to find the folder again if the answer to
        /// the create request is lost.
        pub metadata: Vec<MetadataChange>,
    }

    /// What to change on one folder. Everything that is not set stays as it is.
    pub struct FolderChange {
        pub title: Option<String>,
        /// `true` takes the folder out of the recycle bin.
        pub restore: Option<bool>,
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
