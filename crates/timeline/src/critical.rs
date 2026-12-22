//! The critical path: which tasks decide when the plan ends.
//!
//! Current dates are taken as they are, because Wrike decides them. Total float is how much later a
//! task could be before the last finish moves, if every later task is pushed only when it must be.

use std::collections::{HashMap, HashSet};

use jiff::civil::Date;
use model::{LinkId, TaskId};

use crate::Plan;
use crate::work::{Interval, WorkLine};

/// In working minutes. Negative values mean that the dates already contradict a link.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Float {
    /// Possible delay before the end of the plan moves.
    pub total: i64,
    /// Possible delay before any linked task has to move.
    pub free: i64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CriticalPath {
    floats: HashMap<TaskId, Float>,
    links: HashSet<LinkId>,
    finish: Option<Date>,
    circular: Vec<LinkId>,
}

impl CriticalPath {
    /// `None` for tasks that take no part: unscheduled, completed, cancelled or deferred.
    pub fn float(&self, task: TaskId) -> Option<Float> {
        self.floats.get(&task).copied()
    }

    /// Whether any delay of this task delays the end of the plan.
    pub fn is_critical(&self, task: TaskId) -> bool {
        self.floats.get(&task).is_some_and(|f| f.total <= 0)
    }

    /// Whether the link joins two critical tasks without any room between them.
    pub fn is_critical_link(&self, link: LinkId) -> bool {
        self.links.contains(&link)
    }

    /// Critical tasks in no particular order.
    pub fn tasks(&self) -> impl Iterator<Item = TaskId> {
        self.floats.iter().filter(|(_, f)| f.total <= 0).map(|(id, _)| *id)
    }

    /// The last day of the plan. `None` if nothing active is scheduled.
    pub fn finish(&self) -> Option<Date> {
        self.finish
    }

    /// Links that were left out because their tasks wait for each other in a circle.
    pub fn circular_links(&self) -> &[LinkId] {
        &self.circular
    }
}

pub fn critical_path(plan: &Plan) -> CriticalPath {
    let line = WorkLine::new(plan);
    let interval =
        |at: u32| plan.is_active(at).then(|| line.interval(&plan.at(at).schedule)).flatten();
    let count = plan.tasks().len() as u32;
    let intervals: Vec<Option<Interval>> = (0..count).map(interval).collect();
    let Some(end) = intervals.iter().flatten().map(|i| i.finish).max() else {
        return CriticalPath::default();
    };

    let of = |at: u32| intervals[at as usize];
    let groups = plan.graph.components(|at| of(at).is_some());
    let circular = |a: u32, b: u32| groups.group[a as usize] == groups.group[b as usize];
    let mut path = CriticalPath::default();
    let mut total = vec![0i64; count as usize];
    for &at in &groups.order {
        let Some(own) = of(at) else { continue };
        let mut float = Float { total: end - own.finish, free: end - own.finish };
        for (link, next) in plan.graph.successors(at) {
            let Some(successor) = of(next) else { continue };
            let link = &plan.links()[link as usize];
            if circular(at, next) {
                path.circular.push(link.id);
                continue;
            }
            let slack = own.slack(successor, link);
            let through = slack.saturating_add(total[next as usize]);
            float.free = float.free.min(slack);
            float.total = float.total.min(through);
            if slack <= 0 && total[next as usize] <= 0 {
                path.links.insert(link.id);
            }
        }
        total[at as usize] = float.total;
        path.floats.insert(plan.at(at).id, float);
    }
    path.circular.sort_unstable();
    let last = plan.tasks().iter().filter(|t| path.floats.contains_key(&t.id));
    path.finish = last.filter_map(|t| t.schedule.due()).max();
    path
}
