//! What one agent may see and change.

use std::collections::{BTreeMap, BTreeSet};

use model::{Edit, FolderId};
use serde::{Deserialize, Serialize};

use crate::book;

/// A kind of change that can be allowed on its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Create,
    Text,
    Status,
    Dates,
    People,
    Fields,
    Places,
    Links,
    Comments,
    Mentions,
    Files,
    Folders,
    Delete,
}

impl Kind {
    pub const ALL: [Self; 13] = [
        Self::Create,
        Self::Text,
        Self::Status,
        Self::Dates,
        Self::People,
        Self::Fields,
        Self::Places,
        Self::Links,
        Self::Comments,
        Self::Mentions,
        Self::Files,
        Self::Folders,
        Self::Delete,
    ];

    /// As the preferences show it.
    pub fn title(self) -> &'static str {
        match self {
            Self::Create => "Create tasks",
            Self::Text => "Titles and descriptions",
            Self::Status => "Status",
            Self::Dates => "Dates",
            Self::People => "Assignees",
            Self::Fields => "Importance and custom fields",
            Self::Places => "Move tasks",
            Self::Links => "Links between tasks",
            Self::Comments => "Comments",
            Self::Mentions => "Mention people",
            Self::Files => "Attach files",
            Self::Folders => "Create and rename folders",
            Self::Delete => "Delete and restore",
        }
    }

    /// What else is good to know, or nothing.
    pub fn note(self) -> &'static str {
        match self {
            Self::Text => "Replacing a description replaces all of it",
            Self::Places => "Between folders, below other tasks, and in the manual order",
            Self::Comments => "Everybody who can see the task can read them",
            Self::Mentions => "Notifies people, which cannot be taken back",
            Self::Files => "Any file on this computer that you can read",
            Self::Delete => "Goes to the recycle bin of Wrike",
            _ => "",
        }
    }

    /// The kind that an edit is of. Whether it mentions people is a question of its own.
    pub fn of(edit: &Edit) -> Self {
        match edit {
            Edit::CreateTask(_) => Self::Create,
            Edit::DeleteTask(_)
            | Edit::RestoreTask(_)
            | Edit::DeleteFolder(_)
            | Edit::RestoreFolder(_) => Self::Delete,
            Edit::SetTitle(..) | Edit::SetDescription(..) => Self::Text,
            Edit::SetStatus(..) => Self::Status,
            Edit::SetSchedule(..) => Self::Dates,
            Edit::AddAssignee(..) | Edit::RemoveAssignee(..) => Self::People,
            Edit::SetImportance(..) | Edit::SetField(..) => Self::Fields,
            Edit::AddFolder(..)
            | Edit::RemoveFolder(..)
            | Edit::AddParent(..)
            | Edit::RemoveParent(..)
            | Edit::MoveNextTo { .. } => Self::Places,
            Edit::AddLink { .. } | Edit::ChangeLink { .. } | Edit::RemoveLink(_) => Self::Links,
            Edit::AddComment { .. } | Edit::ChangeComment { .. } | Edit::DeleteComment(_) => {
                Self::Comments
            }
            Edit::AddAttachment { .. } => Self::Files,
            Edit::CreateFolder(_) | Edit::RenameFolder(..) => Self::Folders,
        }
    }
}

/// What happens when an agent wants to make a change.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rule {
    #[default]
    Never,
    /// The user is asked each time.
    Ask,
    Allow,
}

/// What one agent may see and change. The default is to see everything and change nothing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Access {
    /// What is in these folders and below them. `None` for everything.
    pub folders: Option<Vec<FolderId>>,
    /// Only tasks that are assigned to the user.
    pub only_mine: bool,
    pub descriptions: bool,
    pub comments: bool,
    pub files: bool,
    pub fields: bool,
    /// A kind that is missing is never allowed.
    pub rules: BTreeMap<Kind, Rule>,
    /// Where it may change something, within what it may see. `None` for everywhere.
    pub change_folders: Option<Vec<FolderId>>,
    /// Change only tasks that are assigned to the user.
    pub change_only_mine: bool,
    /// Changed tasks, comments and folders in an hour. `None` for no limit.
    pub per_hour: Option<u32>,
}

/// Changes in an hour, unless the user chooses something else.
pub const USUAL_LIMIT: u32 = 100;

impl Default for Access {
    fn default() -> Self {
        Self {
            folders: None,
            only_mine: false,
            descriptions: true,
            comments: true,
            files: true,
            fields: true,
            rules: BTreeMap::new(),
            change_folders: None,
            change_only_mine: false,
            per_hour: Some(USUAL_LIMIT),
        }
    }
}

impl Access {
    /// Sees everything, and the user is asked about each change.
    pub fn asking() -> Self {
        Self { rules: Kind::ALL.map(|kind| (kind, Rule::Ask)).into(), ..Self::default() }
    }

    /// Changes things without a question, except where that cannot be taken back or goes far.
    pub fn trusted() -> Self {
        let rule = |kind| match kind {
            Kind::Mentions | Kind::Files | Kind::Delete => Rule::Ask,
            _ => Rule::Allow,
        };
        Self { rules: Kind::ALL.map(|kind| (kind, rule(kind))).into(), ..Self::default() }
    }

    pub fn rule(&self, kind: Kind) -> Rule {
        self.rules.get(&kind).copied().unwrap_or_default()
    }

    pub fn may_change(&self) -> bool {
        self.rules.values().any(|rule| *rule != Rule::Never)
    }

    /// The strictest rule for a change that is of several kinds, or a kind that is not allowed.
    pub(crate) fn rule_for(&self, kinds: &BTreeSet<Kind>) -> Result<Rule, Kind> {
        let mut strictest = Rule::Allow;
        for kind in kinds {
            match self.rule(*kind) {
                Rule::Never => return Err(*kind),
                rule => strictest = strictest.min(rule),
            }
        }
        Ok(strictest)
    }

    /// The same for two that may change the same tasks and folders. Which kinds of changes they may
    /// make does not matter.
    pub(crate) fn reach(&self) -> String {
        let reach = (&self.folders, self.only_mine, &self.change_folders, self.change_only_mine);
        book::version(&format!("{reach:?}"))
    }

    /// In a few words, for a list of agents.
    pub fn summary(&self) -> String {
        let sees = match (&self.folders, self.only_mine) {
            (None, false) => "Sees everything",
            (None, true) => "Sees your tasks",
            (Some(_), false) => "Sees some folders",
            (Some(_), true) => "Sees your tasks in some folders",
        };
        let rules = || self.rules.values().filter(|rule| **rule != Rule::Never);
        let changes = match rules().count() {
            0 => "changes nothing",
            _ if rules().all(|rule| *rule == Rule::Ask) => "asks before changes",
            n if n == Kind::ALL.len() && rules().all(|rule| *rule == Rule::Allow) => {
                "changes everything"
            }
            _ => "changes some things",
        };
        format!("{sees}, {changes}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_strictest_rule_counts_and_a_missing_one_is_a_no() {
        let mut access = Access::trusted();
        let kinds = |kinds: &[Kind]| kinds.iter().copied().collect();
        assert_eq!(access.rule_for(&kinds(&[Kind::Status, Kind::Dates])), Ok(Rule::Allow));
        assert_eq!(access.rule_for(&kinds(&[Kind::Status, Kind::Delete])), Ok(Rule::Ask));
        access.rules.remove(&Kind::Dates);
        assert_eq!(access.rule_for(&kinds(&[Kind::Status, Kind::Dates])), Err(Kind::Dates));
        assert!(!Access::default().may_change());
    }

    #[test]
    fn a_summary_does_not_promise_too_much() {
        assert_eq!(Access::default().summary(), "Sees everything, changes nothing");
        assert_eq!(Access::asking().summary(), "Sees everything, asks before changes");
        assert_eq!(Access::trusted().summary(), "Sees everything, changes some things");
        let some = Access { folders: Some(vec![]), only_mine: true, ..Access::default() };
        assert_eq!(some.summary(), "Sees your tasks in some folders, changes nothing");
    }
}
