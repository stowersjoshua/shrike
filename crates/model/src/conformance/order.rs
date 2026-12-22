//! Checks of the manual order.

use std::sync::Arc;

use super::*;

pub fn the_manual_order_follows_moves(backend: Arc<dyn Backend>) {
    let probe = Probe::new(backend);
    let [a, b, c] = ["A", "B", "C"].map(|title| probe.create(probe.new_task(title)));
    let catalog = probe.backend.catalog();
    let place = |id: TaskId| {
        let set = probe.tasks(Scope::Folder(probe.folder));
        let (today, first_weekday) = (date(2027, 3, 1), jiff::civil::Weekday::Monday);
        let cx = query::Context { catalog: &catalog, today, zone: &TimeZone::UTC, first_weekday };
        let mut order: Vec<usize> = (0..set.tasks.len()).collect();
        query::sort(&set.tasks, &mut order, Sort::Manual, &cx);
        order.iter().position(|&i| set.tasks[i].id == id)
    };
    for (task, anchor, side) in
        [(c, a, Side::Above), (c, a, Side::Below), (b, a, Side::Below), (a, c, Side::Below)]
    {
        probe.submit(vec![Edit::MoveNextTo { task, anchor, side }]);
        let (Some(task), Some(anchor)) = (place(task), place(anchor)) else {
            panic!("a moved task is gone");
        };
        match side {
            Side::Above => assert_eq!(task + 1, anchor, "directly above its anchor"),
            Side::Below => assert_eq!(anchor + 1, task, "directly below its anchor"),
        }
    }
}
