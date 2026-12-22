//! Checks of the manual order.

use std::sync::Arc;

use super::*;

/// Where the task is in the manual order of its folder.
fn place(probe: &Probe, id: TaskId) -> Option<usize> {
    let catalog = probe.backend.catalog();
    let set = probe.tasks(Scope::Folder(probe.folder));
    let (today, first_weekday) = (date(2027, 3, 1), jiff::civil::Weekday::Monday);
    let cx = query::Context { catalog: &catalog, today, zone: &TimeZone::UTC, first_weekday };
    let mut order: Vec<usize> = (0..set.tasks.len()).collect();
    query::sort(&set.tasks, &mut order, Sort::Manual, &cx);
    order.iter().position(|&i| set.tasks[i].id == id)
}

pub fn the_manual_order_follows_moves(backend: Arc<dyn Backend>) {
    let probe = Probe::new(backend);
    let [a, b, c] = ["A", "B", "C"].map(|title| probe.create(probe.new_task(title)));
    for (task, anchor, side) in
        [(c, a, Side::Above), (c, a, Side::Below), (b, a, Side::Below), (a, c, Side::Below)]
    {
        probe.submit(vec![Edit::MoveNextTo { task, anchor, side }]);
        let (Some(task), Some(anchor)) = (place(&probe, task), place(&probe, anchor)) else {
            panic!("a moved task is gone");
        };
        match side {
            Side::Above => assert_eq!(task + 1, anchor, "directly above its anchor"),
            Side::Below => assert_eq!(anchor + 1, task, "directly below its anchor"),
        }
    }
}

pub fn a_new_task_goes_where_it_was_typed(backend: Arc<dyn Backend>) {
    let probe = Probe::new(backend);
    let [a, b] = ["A", "B"].map(|title| probe.create(probe.new_task(title)));
    let beside = |title: &str, anchor, side| {
        probe.create(NewTask { place: Some((anchor, side)), ..probe.new_task(title) })
    };
    let below = beside("Below", b, Side::Below);
    let above = beside("Above", a, Side::Above);
    let order = [b, below, above, a].map(|id| place(&probe, id).unwrap_or(usize::MAX));
    assert!(order.is_sorted(), "the new tasks are not next to their neighbors: {order:?}");
    assert_eq!(order[3].checked_sub(order[0]), Some(3), "something got in between: {order:?}");

    let undone = NewTask { place: Some((b, Side::Below)), ..probe.new_task("Undone") };
    let receipt = probe.submit(vec![Edit::CreateTask(undone)]);
    ok(wait(probe.backend.undo(receipt.undo)), "undo");
    assert_eq!(place(&probe, receipt.created[0]), None, "one undo takes the task back");

    probe.submit(vec![Edit::DeleteTask(a)]);
    let late = beside("Late", a, Side::Below);
    assert!(place(&probe, late).is_some(), "a neighbor that is gone prevents no new task");
}
