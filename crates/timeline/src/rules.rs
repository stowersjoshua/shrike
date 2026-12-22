//! Which links are allowed.

use model::{LinkKind, StatusGroup, TaskId};

use crate::geometry::ends;
use crate::{End, Plan, Span};

/// Why a link cannot be created. [`LinkRefusal::message`] explains it to the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LinkRefusal {
    SameTask,
    /// Wrike allows one link between two tasks.
    AlreadyLinked,
    /// The predecessor already waits for the successor, directly or through other tasks.
    Cycle {
        predecessor: TaskId,
        successor: TaskId,
    },
    Unscheduled(TaskId),
    /// A milestone is a point in time: it has a finish but no start.
    MilestoneStart(TaskId),
    /// Cancelled and deferred tasks cannot be linked.
    Inactive(TaskId),
    /// Completed tasks can only be predecessors.
    CompletedSuccessor(TaskId),
    /// The task is not in the plan any more.
    Gone,
}

impl LinkRefusal {
    pub fn message(&self, plan: &Plan) -> String {
        let title = |id: &TaskId| plan.task(*id).map_or("This task", |t| &t.title);
        match self {
            Self::SameTask => "A task cannot wait for itself.".into(),
            Self::AlreadyLinked => {
                "These tasks are already linked. Change the existing link instead.".into()
            }
            Self::Cycle { predecessor, successor } => format!(
                "“{}” already waits for “{}”. Remove a link between them first.",
                title(predecessor),
                title(successor)
            ),
            Self::Unscheduled(id) => {
                format!("“{}” has no dates. Schedule it first, then link it.", title(id))
            }
            Self::MilestoneStart(id) => {
                format!("“{}” is a milestone and has no start. Link to its finish.", title(id))
            }
            Self::Inactive(id) => format!(
                "“{}” is cancelled or deferred. Make it active first, then link it.",
                title(id)
            ),
            Self::CompletedSuccessor(id) => {
                format!("“{}” is already completed and cannot wait for another task.", title(id))
            }
            Self::Gone => "This task no longer exists.".into(),
        }
    }
}

/// The kind of link between the predecessor's end and the successor's end.
pub fn link_kind(predecessor: End, successor: End) -> LinkKind {
    match (predecessor, successor) {
        (End::Finish, End::Start) => LinkKind::FinishToStart,
        (End::Start, End::Start) => LinkKind::StartToStart,
        (End::Finish, End::Finish) => LinkKind::FinishToFinish,
        (End::Start, End::Finish) => LinkKind::StartToFinish,
    }
}

/// Checks a new link against Wrike's rules and the links in the plan. Tasks outside the plan are
/// not known here, so Wrike may still refuse a link that passes.
pub fn check_link(
    plan: &Plan,
    predecessor: TaskId,
    successor: TaskId,
    kind: LinkKind,
) -> Result<(), LinkRefusal> {
    if predecessor == successor {
        return Err(LinkRefusal::SameTask);
    }
    let from = plan.position(predecessor).ok_or(LinkRefusal::Gone)?;
    let to = plan.position(successor).ok_or(LinkRefusal::Gone)?;
    let (from_end, to_end) = ends(kind);
    for (at, end) in [(from, from_end), (to, to_end)] {
        let task = plan.at(at);
        if matches!(plan.group(task), StatusGroup::Cancelled | StatusGroup::Deferred) {
            return Err(LinkRefusal::Inactive(task.id));
        }
        match Span::of(&task.schedule) {
            None => return Err(LinkRefusal::Unscheduled(task.id)),
            Some(Span::Milestone(_)) if end == End::Start => {
                return Err(LinkRefusal::MilestoneStart(task.id));
            }
            Some(_) => {}
        }
    }
    if plan.group(plan.at(to)) == StatusGroup::Completed {
        return Err(LinkRefusal::CompletedSuccessor(successor));
    }
    if plan.graph.successors(from).any(|(_, next)| next == to) {
        return Err(LinkRefusal::AlreadyLinked);
    }
    if reaches(plan, to, from) {
        return Err(LinkRefusal::Cycle { predecessor, successor });
    }
    Ok(())
}

fn reaches(plan: &Plan, from: u32, target: u32) -> bool {
    let mut seen = vec![false; plan.tasks().len()];
    let mut todo = vec![from];
    while let Some(at) = todo.pop() {
        if at == target {
            return true;
        }
        if !std::mem::replace(&mut seen[at as usize], true) {
            todo.extend(plan.graph.successors(at).map(|(_, next)| next));
        }
    }
    false
}
