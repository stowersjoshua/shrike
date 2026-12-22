use super::{CustomFieldValue, Metadata};
use crate::Id;

open_enum! {
    pub enum ContactType {
        Person = "Person",
        Group = "Group",
        Asset = "Asset",
        Robot = "Robot",
        ServiceAccount = "ServiceAccount",
        Workmate = "Workmate",
    }
}

open_enum! {
    pub enum UserRole {
        User = "User",
        Collaborator = "Collaborator",
    }
}

record! {
    /// A person, group or other actor.
    pub struct Contact {
        id: Id,
    } optional {
        /// A group has its title here and an empty last name.
        first_name: String,
        last_name: String,
        #[serde(rename = "type")]
        kind: ContactType,
        profiles: Vec<Profile>,
        avatar_url: String,
        /// IANA name.
        timezone: String,
        locale: String,
        /// Deleted people still appear on old tasks and comments.
        deleted: bool,
        /// Present only on the token's own user.
        me: bool,
        /// Groups only.
        member_ids: Vec<Id>,
        my_team: bool,
        title: String,
        company_name: String,
        phone: String,
        location: String,
        primary_email: String,
        job_role_id: Id,
        work_schedule_id: Id,
        metadata: Vec<Metadata>,
        custom_fields: Vec<CustomFieldValue>,
    }
}

record! {
    pub struct Profile {
        account_id: Id,
    } optional {
        email: String,
        role: UserRole,
        external: bool,
        admin: bool,
        owner: bool,
        active: bool,
    }
}

record! {
    pub struct Group {
        id: Id,
    } optional {
        account_id: Id,
        title: String,
        member_ids: Vec<Id>,
        child_ids: Vec<Id>,
        parent_ids: Vec<Id>,
        avatar_url: String,
        my_team: bool,
        metadata: Vec<Metadata>,
    }
}
