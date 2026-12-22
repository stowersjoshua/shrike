//! Filtering, sorting, grouping and arranging tasks for a view.
//!
//! Everything returns positions in the slice of tasks it was given, so no task is copied. All of
//! it is quick enough to run again after every keystroke or change, for any folder.
//!
//! - [`table()`] for the table and the Gantt: a tree with optional groups
//! - [`board()`] for the board: one column per status
//! - [`my_work()`] for My Work: grouped by urgency
//! - [`filter()`], [`sort()`] and [`group()`] are the parts they are made of

mod arrange;
mod filter;
mod group;
mod sort;

use jiff::civil::{Date, Weekday};
use jiff::tz::TimeZone;

use crate::{Catalog, ContactId, FolderId, StatusId};

pub use arrange::{Row, Section, Table, board, my_work, table};
pub use filter::{Matcher, field_text, filter, week_start};
pub use group::{Group, Key, Label, When, group};
pub use sort::sort;

/// What the meaning of a task's values depends on.
#[derive(Clone, Copy, Debug)]
pub struct Context<'a> {
    pub catalog: &'a Catalog,
    pub today: Date,
    /// Decides on which day something was created, updated or completed.
    pub zone: &'a TimeZone,
    /// Where "this week" begins. It follows the user's region, which this crate cannot know.
    pub first_weekday: Weekday,
}

impl<'a> Context<'a> {
    fn person(&self, id: ContactId) -> &'a str {
        self.catalog.contacts.get(&id).map_or("Unknown person", |c| c.name.as_str())
    }

    fn folder(&self, id: FolderId) -> &'a str {
        self.catalog.folders.get(&id).map_or("Unknown folder", |f| f.title.as_str())
    }

    fn status(&self, id: StatusId) -> &'a str {
        self.catalog.statuses.get(&id).map_or("Unknown status", |s| s.name.as_str())
    }
}
