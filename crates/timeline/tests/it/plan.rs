use model::{LinkKind, TaskId, TaskPatch};

use crate::fixture::{link, plan, planned, task};

fn title(plan: &timeline::Plan, id: i64) -> Option<&str> {
    plan.task(TaskId(id)).map(|t| t.title.as_str())
}

fn patch(generation: u64) -> TaskPatch {
    TaskPatch { generation, ..TaskPatch::default() }
}

#[test]
fn a_patch_replaces_tasks_and_their_links() {
    let dates = planned((1, 4), (1, 8));
    let mut plan = plan(
        (1..=4).map(|id| task(id, "Old", dates)).collect(),
        vec![
            link(1, 1, 2, LinkKind::FinishToStart, 0),
            link(2, 3, 4, LinkKind::FinishToStart, 0),
            link(3, 2, 3, LinkKind::FinishToStart, 0),
        ],
    );
    plan.apply(TaskPatch {
        present: vec![task(1, "New", dates), task(5, "Added", dates)],
        absent: vec![TaskId(2)],
        links: vec![link(4, 1, 5, LinkKind::StartToStart, 0)],
        ..patch(2)
    });
    assert_eq!(title(&plan, 1), Some("New"));
    assert_eq!(title(&plan, 2), None);
    assert_eq!(title(&plan, 4), Some("Old"));
    assert_eq!(title(&plan, 5), Some("Added"));
    let mut links: Vec<i64> = plan.links().iter().map(|l| l.id.0).collect();
    links.sort_unstable();
    assert_eq!(links, [2, 4]);
}

#[test]
fn patches_that_arrive_late_do_not_undo_newer_ones() {
    let dates = planned((1, 4), (1, 8));
    let mut plan = plan((1..=3).map(|id| task(id, "First", dates)).collect(), Vec::new());
    plan.apply(TaskPatch {
        present: vec![task(1, "Third", dates)],
        absent: vec![TaskId(3)],
        links: vec![link(2, 1, 2, LinkKind::StartToStart, 0)],
        ..patch(3)
    });
    plan.apply(TaskPatch {
        present: vec![task(1, "Second", dates), task(2, "Second", dates), task(3, "Second", dates)],
        links: vec![link(1, 1, 2, LinkKind::FinishToStart, 0)],
        ..patch(2)
    });
    assert_eq!(title(&plan, 1), Some("Third"));
    assert_eq!(title(&plan, 2), Some("Second"));
    assert_eq!(title(&plan, 3), None);
    assert_eq!(plan.links().iter().map(|l| l.id.0).collect::<Vec<_>>(), [2]);
}
