//! Task dates.

use jiff::civil::{Date, DateTime};
use serde::{Deserialize, Serialize};

use crate::{LinkId, TaskId};

/// Working minutes in one day, as Wrike counts them.
pub const MINUTES_PER_DAY: i64 = 480;

/// When a task happens. Dates have no time zone: Wrike stores wall-clock values.
///
/// The three cases match Wrike's. They are always written as a whole, because sending a duration
/// without its dates makes the server clear the dates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Schedule {
    /// Not scheduled. May still carry an estimate, in working minutes.
    Backlog { duration: Option<i64> },
    /// A single point in time.
    Milestone { due: DateTime },
    /// A span. `duration` is in working minutes, and the server has the final say on it.
    Planned { start: DateTime, due: DateTime, duration: i64, work_on_weekends: bool },
}

impl Schedule {
    pub const UNSCHEDULED: Self = Self::Backlog { duration: None };

    pub fn start(&self) -> Option<Date> {
        match self {
            Self::Planned { start, .. } => Some(start.date()),
            Self::Backlog { .. } | Self::Milestone { .. } => None,
        }
    }

    pub fn due(&self) -> Option<Date> {
        match self {
            Self::Planned { due, .. } | Self::Milestone { due } => Some(due.date()),
            Self::Backlog { .. } => None,
        }
    }

    /// First and last calendar day, both inclusive. A milestone covers its own day.
    pub fn span(&self) -> Option<(Date, Date)> {
        let due = self.due()?;
        Some((self.start().unwrap_or(due), due))
    }

    pub fn duration(&self) -> Option<i64> {
        match self {
            Self::Planned { duration, .. } => Some(*duration),
            Self::Backlog { duration } => *duration,
            Self::Milestone { .. } => None,
        }
    }

    pub fn is_milestone(&self) -> bool {
        matches!(self, Self::Milestone { .. })
    }
}

/// How two tasks are linked. The first word is the predecessor's end, the second the successor's.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LinkKind {
    #[default]
    FinishToStart,
    StartToStart,
    FinishToFinish,
    StartToFinish,
}

/// A dependency: `successor` waits for `predecessor`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Link {
    pub id: LinkId,
    pub predecessor: TaskId,
    pub successor: TaskId,
    pub kind: LinkKind,
    /// Working minutes between the two ends. Negative means overlap (lead).
    pub lag: i64,
}
