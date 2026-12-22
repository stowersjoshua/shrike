//! Measures the targets of the task. Run it alone and optimized:
//! `cargo nextest run -p timeline --release --run-ignored only --no-capture`

use std::hint::black_box;
use std::time::{Duration, Instant};

use jiff::civil::Weekday;
use model::{Link, LinkKind, Scope, Task, TaskId, TaskPatch, WorkCalendar};
use timeline::{Command, Input, Interaction, Plan, critical_path, nudge, nudge_all};

use crate::fixture::{
    AIRFRAME, NAVIGATION, ROOT, Screen, TODAY, TaskExt, day, everything, link, milestone, plan,
    planned, query, task,
};

/// 5,000 tasks over three years in two folders, with subtasks, and 3,000 links.
fn large() -> (Vec<Task>, Vec<Link>) {
    let tasks = (0..5_000i64).map(|id| {
        let week = id * 156 / 5_000;
        let schedule = match id % 10 {
            9 => milestone(1, 8),
            n => planned((1, 4 + (n % 3) as i8), (1, 8 + (n * 2) as i8)),
        };
        let schedule = WorkCalendar::default().move_by(schedule, week * 5);
        let task = task(id, &format!("Task {id}"), schedule);
        let task = task.within([ROOT, AIRFRAME, NAVIGATION][(id % 3) as usize]).by(&[1 + id % 3]);
        if id % 4 == 3 { task.below(&[id - 3]) } else { task }
    });
    // One chain through the first 1,000 tasks, then shorter ones and some long jumps.
    let links = (0..3_000i64).map(|id| {
        let from = if id < 1_000 { id } else { id * 2 - 1_001 };
        let to = match id {
            ..1_000 => from + 1,
            _ if id % 10 == 9 => (from + 400).min(4_999),
            _ => (from + 2).min(4_999),
        };
        let kind = if to % 10 == 9 || from % 10 == 9 {
            LinkKind::FinishToFinish
        } else {
            LinkKind::FinishToStart
        };
        link(id, from, to, kind, 0)
    });
    (tasks.collect(), links.filter(|l| l.predecessor != l.successor).collect())
}

/// Median and worst of many runs.
fn measure<T>(name: &str, limit: Duration, mut run: impl FnMut() -> T) {
    let mut times: Vec<Duration> = (0..200)
        .map(|_| {
            let start = Instant::now();
            black_box(run());
            start.elapsed()
        })
        .collect();
    times.sort_unstable();
    let (median, worst) = (times[100], times[199]);
    println!("{name:<44} median {median:>9.1?}  worst {worst:>9.1?}  limit {limit:?}");
    assert!(cfg!(debug_assertions) || median < limit, "{name} is too slow");
}

#[test]
#[ignore = "a measurement; run it optimized and alone"]
fn targets_for_a_large_plan() {
    let ms = Duration::from_millis;
    let (tasks, links) = large();
    let settings = everything();
    let query = query(Scope::Folder(ROOT), &settings);
    let mut screen = Screen::new(plan(tasks.clone(), links.clone()));
    screen.view.width = 1_600.0;
    screen.view.height = 1_000.0;
    println!("{} tasks, {} links, {} rows", tasks.len(), links.len(), screen.rows.len());

    for (name, zoom) in [("weeks", 16.0), ("years", 0.6)] {
        screen.scale = screen.scale.zoom_to(zoom, 0.0);
        screen.view.scroll = 20_000.0;
        let (rows, scale) = (&screen.rows, screen.scale);
        let first = rows.as_slice()[715].span.unwrap().days().start;
        let scale = scale.reveal(f64::from(first)..f64::from(first + 5), 1_600.0, 200.0);
        let metrics = timeline::Metrics::COMPACT;
        let scene = timeline::layout(rows, scale, screen.view, &metrics, TODAY, None);
        println!("{} bars and {} links in view", scene.bars.len(), scene.links.len());
        measure(&format!("lay out one viewport ({name})"), ms(1), || {
            timeline::layout(rows, scale, screen.view, &metrics, TODAY, None)
        });
        measure(&format!("date header ({name})"), ms(1), || {
            timeline::header(scale, 1_600.0, &metrics, Weekday::Monday)
        });
    }

    // Cloning the data is not part of the work, so it happens before the clock starts.
    let mut plans: Vec<Plan> = (0..20).map(|_| plan(tasks.clone(), links.clone())).collect();
    let mut sets: Vec<_> = (0..200).map(|_| (tasks.clone(), links.clone())).collect();
    measure("rebuild plan and rows from a task set", ms(10), || {
        let (tasks, links) = sets.pop().unwrap();
        let plan = plan(tasks, links);
        let mut rows = timeline::Rows::new();
        rows.refresh(&plan, &query);
        (plan, rows)
    });
    let mut generation = 1;
    let changed = &mut plans[0];
    measure("patch one task and refresh the rows", ms(10), || {
        generation += 1;
        let present = vec![tasks[2_500].clone()];
        let id = TaskId(2_500);
        let links = links.iter().filter(|l| l.predecessor == id || l.successor == id);
        let links = links.copied().collect();
        changed.apply(TaskPatch { generation, present, absent: Vec::new(), links });
        screen.rows.refresh(changed, &query)
    });
    let whole = &screen.plan;
    println!("{} critical tasks", critical_path(whole).tasks().count());
    measure("critical path", ms(20), || critical_path(whole));
    measure("preview of a move with dependents", ms(2), || {
        nudge(whole, TaskId(0), Command::Move(1))
    });
    println!("{} dependents", {
        let moved = nudge(whole, TaskId(0), Command::Move(1)).unwrap();
        moved.may_move().len()
    });
    let chain = nudge(whole, TaskId(0), Command::Chain(1)).unwrap();
    println!("{} tasks in the chain", chain.changes().len());
    measure("preview of a chain", ms(8), || nudge(whole, TaskId(0), Command::Chain(1)));
    let selected: Vec<TaskId> = (0..200).map(|at| TaskId(at * 23)).collect();
    let mut days = 0;
    measure("preview of 200 selected tasks", ms(2), || {
        days = days % 40 + 1;
        nudge_all(whole, selected[7], &selected, Command::Move(days))
    });
    measure("the same, years away", ms(2), || {
        nudge_all(whole, selected[7], &selected, Command::Move(2_000))
    });
    measure("the same, beyond the last date", ms(4), || {
        nudge_all(whole, selected[7], &selected, Command::Move(200_000))
    });
    measure("lay out one viewport with that preview", ms(1), || {
        let metrics = timeline::Metrics::COMPACT;
        timeline::layout(&screen.rows, screen.scale, screen.view, &metrics, TODAY, Some(&chain))
    });

    screen.scale = timeline::Scale::new(16.0, f64::from(timeline::day_number(day(1, 4))), 0.0);
    screen.view.scroll = 0.0;
    screen.draw(None);
    let mut interaction = Interaction::new();
    let at = screen.at(0, day(1, 5));
    measure("pointer motion", ms(1), || {
        interaction.handle(&screen.stage(), Input::Motion { at, shift: false })
    });
}
