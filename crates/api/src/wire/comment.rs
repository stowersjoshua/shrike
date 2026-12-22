use jiff::Timestamp;

use crate::Id;

open_enum! {
    pub enum CommentType {
        Regular = "Regular",
        Email = "Email",
    }
}

open_enum! {
    pub enum EmailDirection {
        Incoming = "Incoming",
        Outgoing = "Outgoing",
    }
}

record! {
    /// A comment on a task or on a folder.
    ///
    /// An edit leaves no trace: `updated_date` holds the created date. To notice edits and
    /// deletions, read all comments of the item again.
    pub struct Comment {
        id: Id,
    } optional {
        author_id: Id,
        /// HTML, or plain text if requested.
        text: String,
        created_date: Timestamp,
        /// Deprecated by Wrike, equal to `created_date`.
        updated_date: Timestamp,
        task_id: Id,
        folder_id: Id,
        /// The comment this one replies to.
        root_comment_id: Id,
        #[serde(rename = "type")]
        kind: CommentType,
        direction: EmailDirection,
        email_subject: String,
        external_requester: ExternalRequester,
    }
}

record! {
    /// Someone without an account who wrote by email.
    pub struct ExternalRequester {
        id: Id,
    } optional {
        email: String,
        first_name: String,
        last_name: String,
    }
}
