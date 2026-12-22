//! Several selected bars that move as one, and where changes stop.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use jiff::civil::{Date, date};
use model::calendar::add_days;
use model::{
    Edit, Link, LinkId, LinkKind, Schedule, Task, TaskId, TaskPatch, TaskSet, WorkCalendar,
};
use proptest::prelude::*;
use timeline::{
    Change, Command, Input, Interaction, Limit, Plan, Point, Preview, Reaction, Role, announce,
    hidden_text, lag_text, nudge, nudge_all, parse_lag, tooltip,
};

use crate::fixture::{
    DONE, Screen, TODAY, TaskExt, catalog, day, link, milestone, plan, planned, task,
};

const FS: LinkKind = LinkKind::FinishToStart;

/// Survey is followed by Report, and Report by Print. Budget has Rent as its subtask.
fn screen() -> Screen {
    let tasks = vec![
        task(1, "Survey", planned((1, 11), (1, 13))),
        task(2, "Report", planned((1, 14), (1, 15))),
        task(3, "Print", planned((1, 18), (1, 19))),
        task(4, "Review", milestone(1, 22)),
        task(5, "Notes", Schedule::UNSCHEDULED),
        task(6, "Budget", planned((1, 13), (1, 20))),
        task(7, "Rent", planned((1, 14), (1, 14))).below(&[6]),
        task(8, "Archive", planned((1, 12), (1, 12))).status(DONE),
    ];
    Screen::new(plan(tasks, vec![link(1, 1, 2, FS, 0), link(2, 2, 3, FS, 0)]))
}

fn ids(ids: &[i64]) -> Vec<TaskId> {
    ids.iter().map(|id| TaskId(*id)).collect()
}

fn select(screen: &mut Screen, chosen: &[i64]) {
    screen.selected = ids(chosen).into_iter().collect();
}

/// Presses on the bar of a task and moves by calendar days.
fn drag(screen: &mut Screen, id: i64, days: f64, shift: bool) -> (Interaction, Point) {
    let bar = screen.scene.bars.iter().find(|b| b.task() == Some(TaskId(id))).unwrap();
    let at = Point { x: bar.rect.x + bar.rect.width / 2.0, y: bar.rect.middle() };
    let to = Point { x: at.x + days * screen.scale.pixels_per_day(), ..at };
    let mut interaction = Interaction::new();
    interaction.handle(&screen.stage(), Input::Motion { at, shift });
    interaction.handle(&screen.stage(), Input::Press { at, shift });
    interaction.handle(&screen.stage(), Input::Motion { at: to, shift });
    screen.draw(interaction.preview());
    (interaction, to)
}

fn starts(preview: &Preview) -> Vec<(i64, Date, Role)> {
    let start = |s: &Schedule| s.span().unwrap().0;
    preview.changes().iter().map(|c| (c.task.0, start(&c.to), c.role)).collect()
}

fn edited(reaction: &Reaction) -> Vec<(i64, Date)> {
    let edits = reaction.edits.iter().flat_map(|batch| &batch.edits);
    let edited = edits.map(|edit| match edit {
        Edit::SetSchedule(id, schedule) => (id.0, schedule.span().unwrap().0),
        other => panic!("unexpected {other:?}"),
    });
    edited.collect()
}

#[test]
fn cap_gantt_edit__several_bars_move_by_the_same_working_days_as_one_change() {
    let mut screen = screen();
    select(&mut screen, &[1, 4, 6]);
    // From Monday to Saturday, which becomes the next Monday: five working days.
    let (mut interaction, at) = drag(&mut screen, 1, 5.0, false);
    let preview = interaction.preview().unwrap();
    assert_eq!((preview.change, preview.days, preview.selected()), (Change::Move, 5, 3));
    assert_eq!(
        starts(preview),
        [
            (1, day(1, 18), Role::Dragged),
            (2, day(1, 21), Role::Estimate),
            (3, day(1, 25), Role::Estimate),
            (4, day(1, 29), Role::Selected),
            (6, day(1, 20), Role::Selected),
        ]
    );
    assert_eq!(preview.may_move(), ids(&[2, 3]));
    assert_eq!(
        tooltip(&screen.plan, preview, TODAY),
        ["3 tasks, 5 working days later", "Jan 18 → Jan 20 · 3 days", "2 dependents may move"]
    );
    assert_eq!(
        announce(&screen.plan, preview, TODAY),
        "Moved 3 tasks 5 working days later, Survey to January 18 to 20, 2 dependents may move"
    );
    let drawn = screen.scene.bars.iter().filter(|bar| bar.preview).count();
    assert_eq!(drawn, 5, "estimates are drawn too");

    let release = Input::Release { at, shift: false };
    let reaction = interaction.handle(&screen.stage(), release);
    let mut edits = edited(&reaction);
    edits.sort_unstable();
    assert_eq!(edits, [(1, day(1, 18)), (4, day(1, 29)), (6, day(1, 20))]);
    assert_eq!(reaction.edits.unwrap().label, "Move 3 tasks");
}

#[test]
fn cap_gantt_edit__several_move_by_key_as_by_pointer() {
    let mut screen = screen();
    select(&mut screen, &[1, 4, 6]);
    let (interaction, _) = drag(&mut screen, 1, 2.0, false);
    let by_key = nudge_all(&screen.plan, TaskId(1), &ids(&[1, 4, 6]), Command::Move(2)).unwrap();
    assert_eq!(interaction.preview(), Some(&by_key));
    // The due date is a matter of one task.
    let due = nudge_all(&screen.plan, TaskId(1), &ids(&[1, 4, 6]), Command::Due(1)).unwrap();
    assert_eq!(due.own().count(), 1);
}

#[test]
fn cap_gantt_edit__several_stay_when_an_unselected_bar_is_dragged() {
    let mut screen = screen();
    select(&mut screen, &[1, 4, 6]);
    let (interaction, _) = drag(&mut screen, 3, 1.0, false);
    assert_eq!(starts(interaction.preview().unwrap()), [(3, day(1, 19), Role::Dragged)]);
}

#[test]
fn cap_gantt_edit__several_ignores_what_has_no_dates_and_says_so() {
    let screen = screen();
    let moved = nudge_all(&screen.plan, TaskId(1), &ids(&[1, 5, 4, 99]), Command::Move(1)).unwrap();
    assert_eq!((moved.selected(), moved.without_dates), (2, 1));
    let lines = tooltip(&screen.plan, &moved, TODAY);
    assert_eq!(lines[0], "2 tasks, 1 working day later");
    assert!(lines.contains(&"1 task has no dates and stays".to_owned()), "{lines:?}");
}

#[test]
fn cap_gantt_edit__several_move_a_summary_task_without_its_subtasks() {
    let screen = screen();
    // Wrike does not move subtasks with their parent either, unless they are selected too.
    let moved = nudge_all(&screen.plan, TaskId(6), &ids(&[6, 8]), Command::Move(1)).unwrap();
    let moved: Vec<i64> = moved.own().map(|c| c.task.0).collect();
    assert_eq!(moved, [6, 8], "a finished task moves, because the user chose it");
    let moved = nudge_all(&screen.plan, TaskId(6), &ids(&[6, 7]), Command::Move(1)).unwrap();
    assert_eq!(moved.own().count(), 2);
}

#[test]
fn cap_gantt_edit__several_linked_tasks_get_the_dates_of_the_user() {
    let mut screen = screen();
    // Survey and Print are selected, Report between them is not.
    select(&mut screen, &[1, 3]);
    let (interaction, at) = drag(&mut screen, 3, 1.0, false);
    let preview = interaction.preview().unwrap();
    assert_eq!(
        starts(preview),
        [
            (1, day(1, 12), Role::Selected),
            (2, day(1, 15), Role::Estimate),
            (3, day(1, 19), Role::Dragged),
        ]
    );
    assert!(!preview.conflict(LinkId(1)).unwrap() && !preview.conflict(LinkId(2)).unwrap());
    assert!(!preview.holds_start, "nothing gets more room than it had");
    let mut interaction = interaction;
    let reaction = interaction.handle(&screen.stage(), Input::Release { at, shift: false });
    // Predecessors first: whatever Wrike does to Print, its own dates arrive last.
    assert_eq!(edited(&reaction), [(1, day(1, 12)), (3, day(1, 19))]);
}

#[test]
fn cap_gantt_edit__several_with_shift_take_each_chain_along_once() {
    let mut screen = screen();
    select(&mut screen, &[1, 3, 4]);
    let (interaction, _) = drag(&mut screen, 1, 1.0, true);
    let preview = interaction.preview().unwrap();
    assert_eq!(
        starts(preview),
        [
            (1, day(1, 12), Role::Dragged),
            (2, day(1, 15), Role::Chain),
            (3, day(1, 19), Role::Selected),
            (4, day(1, 25), Role::Selected),
        ]
    );
    let lines = tooltip(&screen.plan, preview, TODAY);
    assert_eq!(lines[0], "3 tasks, 1 working day later");
    assert!(lines.contains(&"1 linked task moves too".to_owned()), "{lines:?}");
}

#[test]
fn cap_gantt_edit__several_in_closed_rows_move_and_are_counted() {
    let mut screen = screen();
    let moved = |screen: &Screen| {
        nudge_all(&screen.plan, TaskId(6), &ids(&[1, 6, 7]), Command::Move(1)).unwrap()
    };
    assert_eq!(hidden_text(&moved(&screen), &screen.rows), None);
    let summary = screen.rows.as_slice().iter().find(|row| row.task() == Some(TaskId(6)));
    let id = summary.unwrap().id;
    screen.rows.set_collapsed(id, true);
    let settings = crate::fixture::everything();
    let query = crate::fixture::query(model::Scope::Folder(crate::fixture::ROOT), &settings);
    screen.rows.refresh(&screen.plan, &query);
    let preview = moved(&screen);
    assert_eq!(preview.own().count(), 3);
    assert_eq!(
        hidden_text(&preview, &screen.rows).as_deref(),
        Some("1 of them is hidden in the list")
    );
}

#[test]
fn a_group_is_fixed_when_the_drag_begins() {
    let mut screen = screen();
    select(&mut screen, &[1, 4, 6]);
    let (mut interaction, at) = drag(&mut screen, 1, 1.0, false);
    // A colleague deletes one of them and moves another; the selection changes too.
    select(&mut screen, &[3]);
    let moved = task(6, "Budget", planned((2, 1), (2, 2)));
    let patch = TaskPatch {
        generation: 2,
        present: vec![moved],
        absent: vec![TaskId(4)],
        ..TaskPatch::default()
    };
    screen.plan.apply(patch);
    interaction.handle(&screen.stage(), Input::Refresh);
    let own: Vec<_> = interaction.preview().unwrap().own().map(|c| c.task.0).collect();
    assert_eq!(own, [1, 6]);
    let reaction = interaction.handle(&screen.stage(), Input::Release { at, shift: false });
    let mut edits = edited(&reaction);
    edits.sort_unstable();
    assert_eq!(edits, [(1, day(1, 12)), (6, day(2, 2))]);

    // Escape leaves everything as it was.
    screen.draw(None);
    select(&mut screen, &[1, 6]);
    let (mut interaction, at) = drag(&mut screen, 1, 1.0, false);
    assert!(interaction.handle(&screen.stage(), Input::Escape).canceled);
    let reaction = interaction.handle(&screen.stage(), Input::Release { at, shift: false });
    assert_eq!(reaction.edits, None);
}

// ---- The dates that Wrike accepts ----

fn whole_days(first: Date, last: Date) -> Schedule {
    WorkCalendar::default().plan(first, last, false)
}

#[test]
fn changes_stop_at_the_dates_that_wrike_accepts_and_say_why() {
    let tasks = vec![
        // December 31, 2099 is a Thursday, and January 1, 1970 is one too.
        task(1, "Late", whole_days(date(2099, 12, 24), date(2099, 12, 28))),
        task(2, "Early", whole_days(date(1970, 1, 5), date(1970, 1, 6))),
        task(3, "Now", planned((1, 11), (1, 13))),
    ];
    let plan = plan(tasks, Vec::new());
    let moved = |id, command| nudge(&plan, TaskId(id), command).unwrap();
    let last = |preview: &Preview, id| preview.change_of(TaskId(id)).unwrap().to.span().unwrap();

    let there = moved(1, Command::Move(3));
    assert_eq!((last(&there, 1).1, there.stopped), (date(2099, 12, 31), None));
    let beyond = moved(1, Command::Move(4));
    assert_eq!(beyond.changes(), there.changes());
    assert_eq!(beyond.stopped.unwrap().limit, Limit::Last);
    let text = "December 31, 2099 is the last date that Wrike accepts";
    assert_eq!(tooltip(&plan, &beyond, TODAY).last().unwrap(), text);
    assert!(announce(&plan, &beyond, TODAY).ends_with(text));

    let due = moved(1, Command::Due(40));
    assert_eq!((last(&due, 1).1, due.stopped.is_some()), (date(2099, 12, 31), true));
    let early = moved(2, Command::Move(-100_000));
    assert_eq!((last(&early, 2).0, early.stopped.unwrap().limit), (date(1970, 1, 1), Limit::First));

    // One of several holds back all of them, and it is named.
    let all = nudge_all(&plan, TaskId(3), &ids(&[1, 3]), Command::Move(10)).unwrap();
    assert_eq!((all.days, all.stopped.unwrap().task), (3, TaskId(1)));
    assert_eq!(last(&all, 3).0, day(1, 14));
    let text = tooltip(&plan, &all, TODAY).pop().unwrap();
    assert!(text.starts_with("“Late” can go no further: December 31, 2099"), "{text}");
}

#[test]
fn the_pointer_stops_at_the_same_dates() {
    let tasks = vec![
        task(1, "Late", whole_days(date(2099, 12, 21), date(2099, 12, 28))),
        task(2, "Notes", Schedule::UNSCHEDULED),
        task(3, "Early", whole_days(date(1970, 1, 5), date(1970, 1, 9))),
    ];
    let mut screen = Screen::new(plan(tasks, Vec::new()));
    let first = f64::from(timeline::day_number(date(2099, 12, 14)));
    screen.scale = timeline::Scale::new(16.0, first, 0.0);
    screen.draw(None);
    let bar = screen.scene.bars.iter().find(|b| b.task() == Some(TaskId(1))).unwrap().rect;
    let run = |screen: &Screen, from: Point, days: f64| {
        let mut interaction = Interaction::new();
        let to = Point { x: from.x + days * 16.0, ..from };
        interaction.handle(&screen.stage(), Input::Press { at: from, shift: false });
        interaction.handle(&screen.stage(), Input::Motion { at: to, shift: false });
        interaction.preview().unwrap().clone()
    };
    let middle = Point { x: bar.x + bar.width / 2.0, y: bar.middle() };
    let edge = Point { x: bar.right() - 1.0, ..middle };
    let row = Point { x: 40.0, y: middle.y + timeline::Metrics::COMPACT.row_height };
    for (from, change) in [(middle, Change::Move), (edge, Change::Due), (row, Change::Schedule)] {
        let preview = run(&screen, from, 30.0);
        assert_eq!(preview.change, change);
        let to = preview.change_of(preview.task).unwrap().to;
        assert_eq!(to.due().unwrap(), date(2099, 12, 31), "{change:?}");
        assert_eq!(preview.stopped.unwrap().limit, Limit::Last);
    }
    screen.scale = timeline::Scale::new(16.0, 0.0, 0.0);
    screen.draw(None);
    let bar = screen.scene.bars.iter().find(|b| b.task() == Some(TaskId(3))).unwrap().rect;
    let preview = run(&screen, Point { x: bar.x + 1.0, y: bar.middle() }, -60_000.0);
    assert_eq!(preview.stopped.unwrap().limit, Limit::First);
    let to = preview.change_of(TaskId(3)).unwrap().to;
    assert_eq!(to.start().unwrap(), date(1970, 1, 1));
}

/// Whole weeks of five days from January 4, 2027, a Monday.
fn weeks(id: i64, title: &str, count: i32) -> model::Task {
    let last = timeline::date_of(timeline::day_number(day(1, 4)) + count * 7 - 3);
    task(id, title, whole_days(day(1, 4), last))
}

#[test]
fn a_task_gets_no_longer_than_wrike_accepts() {
    // Wrike refuses 1,800,000 minutes, which are 750 of these weeks.
    let tasks =
        vec![weeks(1, "Long", 749), weeks(2, "Short", 1), task(3, "Notes", Schedule::UNSCHEDULED)];
    let plan = plan(tasks, Vec::new());
    let minutes =
        |preview: &Preview, id| preview.change_of(TaskId(id)).unwrap().to.duration().unwrap();
    let text = "3,749 working days are the longest duration that Wrike accepts";

    let fits = nudge(&plan, TaskId(1), Command::Due(4)).unwrap();
    assert_eq!((minutes(&fits, 1), fits.stopped), (3_749 * 480, None));
    for days in [5, 6, 5_000] {
        let beyond = nudge(&plan, TaskId(1), Command::Due(days)).unwrap();
        assert_eq!(beyond.changes(), fits.changes(), "{days}");
        assert_eq!(beyond.stopped.unwrap().limit, Limit::Longest);
        assert_eq!(tooltip(&plan, &beyond, TODAY).last().unwrap(), text);
        assert!(announce(&plan, &beyond, TODAY).ends_with(text));
    }
    // It can still move, and a move does not change how long it is.
    let moved = nudge(&plan, TaskId(1), Command::Move(9)).unwrap();
    assert_eq!((minutes(&moved, 1), moved.stopped), (3_745 * 480, None));

    // By the pointer, from both ends and where a task had no dates.
    let mut screen = Screen::new(plan);
    let ppd = 1.0;
    screen.scale = timeline::Scale::new(ppd, f64::from(timeline::day_number(day(1, 4))), 300.0);
    screen.draw(None);
    let bar = |id| screen.scene.bars.iter().find(|b| b.task() == Some(TaskId(id))).unwrap().rect;
    let run = |from: Point, days: f64| {
        let mut interaction = Interaction::new();
        let to = Point { x: from.x + days * ppd, ..from };
        interaction.handle(&screen.stage(), Input::Press { at: from, shift: false });
        interaction.handle(&screen.stage(), Input::Motion { at: to, shift: false });
        interaction.preview().unwrap().clone()
    };
    let long = bar(1);
    let row = Point { x: 40.0, y: bar(2).middle() + timeline::Metrics::COMPACT.row_height };
    for (from, days, change) in [
        (Point { x: long.right() - 1.0, y: long.middle() }, 7_000.0, Change::Due),
        (Point { x: long.x + 1.0, y: long.middle() }, -7_000.0, Change::Start),
        (row, 7_000.0, Change::Schedule),
        (Point { x: 9_000.0, ..row }, -7_000.0, Change::Schedule),
    ] {
        let preview = run(from, days);
        assert_eq!(preview.change, change);
        assert_eq!(minutes(&preview, preview.task.0), 3_749 * 480, "{change:?}");
        assert_eq!(preview.stopped.unwrap().limit, Limit::Longest, "{change:?}");
    }
}

#[test]
fn a_task_outside_of_the_limits_only_moves_to_where_wrike_accepts_it() {
    let tasks = vec![
        task(1, "Late", whole_days(date(2100, 3, 1), date(2100, 3, 5))),
        task(2, "Early", whole_days(date(1969, 6, 2), date(1970, 6, 5))),
        weeks(3, "Endless", 800),
    ];
    let plan = plan(tasks, Vec::new());
    for (id, command, limit) in [
        // A day back is no help, and January 1, 1970 has nothing to do with it.
        (1, Command::Move(-1), Limit::Last),
        (1, Command::Move(1), Limit::Last),
        (2, Command::Move(1), Limit::First),
        // The start stays too early wherever the due date goes.
        (2, Command::Due(5), Limit::First),
        (3, Command::Move(3), Limit::Longest),
    ] {
        let preview = nudge(&plan, TaskId(id), command).unwrap();
        assert_eq!(preview.stopped.unwrap().limit, limit, "{id} {command:?}");
        assert_eq!(preview.batch(&plan), None, "{id} {command:?}");
    }
    let back = nudge(&plan, TaskId(1), Command::Move(-60)).unwrap();
    assert_eq!(back.stopped, None);
    assert!(back.batch(&plan).is_some());
    let shorter = nudge(&plan, TaskId(3), Command::Due(-1_000)).unwrap();
    assert_eq!(shorter.stopped, None);
    assert!(shorter.batch(&plan).is_some());
}

// ---- Lag ----

#[test]
fn a_lag_can_be_a_part_of_a_day() {
    let cases = [
        ("1.5 d", 720, "1.5 d"),
        ("4 h", 240, "4 h"),
        ("4h", 240, "4 h"),
        ("0.5", 240, "4 h"),
        ("2", 960, "2 d"),
        ("−1 d", -480, "−1 d"),
        ("-2 h", -120, "−2 h"),
        ("+1d 2h", 600, "1.25 d"),
        ("1d 1h", 540, "1 d 1 h"),
        ("100 min", 100, "1 h 40 min"),
        ("", 0, "0 d"),
    ];
    for (typed, minutes, shown) in cases {
        assert_eq!(parse_lag(typed), Some(minutes), "{typed}");
        assert_eq!(lag_text(minutes), shown);
    }
    for nonsense in ["soon", "1 x", "--1", "1d 4"] {
        assert_eq!(parse_lag(nonsense), None, "{nonsense}");
    }
}

// ---- Weekend work ----

prop_compose! {
    /// Tasks of one to six days in January, some worked on at weekends, some milestones.
    fn any_task()(first in 0..25i64, days in 1..=6i64, kind in 0..5) -> Schedule {
        let calendar = WorkCalendar::default();
        let first = add_days(day(1, 4), first);
        match kind {
            0 => Schedule::Milestone { due: first.at(17, 0, 0, 0) },
            1 | 2 => calendar.plan(first, add_days(first, days - 1), true),
            _ => calendar.plan(first, add_days(first, days - 1), false),
        }
    }
}

fn mixed_plan() -> impl Strategy<Value = (Vec<Task>, Vec<Link>)> {
    let kinds = [FS, LinkKind::StartToStart, LinkKind::FinishToFinish, LinkKind::StartToFinish];
    prop::collection::vec(any_task(), 2..9).prop_flat_map(move |schedules| {
        let count = schedules.len() as i64;
        let ends = (0..count, 0..count, prop::sample::select(kinds.to_vec()), -1..3i64);
        let links = prop::collection::vec(ends, 1..12);
        (Just(schedules), links).prop_map(|(schedules, links)| {
            let tasks = schedules.into_iter().enumerate();
            let tasks = tasks.map(|(id, schedule)| task(id as i64, "Any", schedule)).collect();
            // From the lower to the higher number, so that there is no circle.
            let links = links.into_iter().enumerate().filter(|(_, (a, b, ..))| a != b);
            let links =
                links.map(|(id, (a, b, kind, lag))| link(id as i64, a.min(b), a.max(b), kind, lag));
            (tasks, links.collect())
        })
    })
}

/// Links that contradict the dates.
fn conflicts(plan: &Plan) -> HashSet<LinkId> {
    let rows = crate::fixture::list(plan);
    rows.lines().iter().filter(|line| line.conflict).map(|line| line.link).collect()
}

fn after(tasks: &[Task], links: &[Link], preview: &Preview) -> Plan {
    let mut tasks = tasks.to_vec();
    for change in preview.own() {
        tasks.iter_mut().filter(|t| t.id == change.task).for_each(|t| t.schedule = change.to);
    }
    plan(tasks, links.to_vec())
}

fn first_day(schedule: &Schedule) -> Date {
    schedule.span().unwrap().0
}

proptest! {
    /// Every chain keeps its order and gets no conflict that was not there.
    #[test]
    fn a_chain_with_weekend_work_never_tangles(
        (tasks, links) in mixed_plan(),
        days in -12..12i64,
        calendar_days in -20..20i32,
    ) {
        let before = plan(tasks.clone(), links.clone());
        let old = conflicts(&before);
        let by_key = nudge(&before, TaskId(0), Command::Chain(days)).unwrap();
        let mut screen = Screen::new(plan(tasks.clone(), links.clone()));
        screen.scale = screen.scale.scroll_by(-200.0);
        screen.draw(None);
        let (by_pointer, _) = drag(&mut screen, 0, f64::from(calendar_days), true);
        for preview in std::iter::once(&by_key).chain(by_pointer.preview()) {
            let new = conflicts(&after(&tasks, &links, preview));
            prop_assert!(new.is_subset(&old), "{:?} are new", new.difference(&old));
            let starts: Vec<_> =
                preview.own().map(|c| (first_day(&c.from), first_day(&c.to))).collect();
            for (a, b) in starts.iter().flat_map(|a| starts.iter().map(move |b| (a, b))) {
                prop_assert!(a.0 >= b.0 || a.1 <= b.1, "{a:?} and {b:?} changed places");
            }
            // The rooms that are shown are those that changed.
            for room in preview.rooms() {
                prop_assert!(room.before >= 0 && room.before != room.after);
            }
        }
    }

    /// Without weekend work nothing has to give: everything moves by the same working days.
    #[test]
    fn usual_tasks_move_by_the_same_days_whatever_the_distance(
        firsts in prop::collection::vec(0..60i64, 1..6),
        days in -900..900i64,
        holidays in prop::collection::btree_set(-400..400i64, 0..30),
    ) {
        let holidays = holidays.into_iter().map(|at| add_days(day(1, 4), at)).collect();
        let calendar = WorkCalendar { holidays, ..WorkCalendar::default() };
        let tasks: Vec<Task> = firsts.iter().enumerate().map(|(id, first)| {
            let first = add_days(day(1, 4), *first);
            task(id as i64, "Any", calendar.plan(first, add_days(first, 3), false))
        }).collect();
        let links = (1..tasks.len() as i64).map(|id| link(id, 0, id, FS, 0)).collect();
        let catalog = Arc::new(model::Catalog { calendar: calendar.clone(), ..catalog() });
        let all: Vec<TaskId> = tasks.iter().map(|t| t.id).collect();
        let expected: HashMap<TaskId, Schedule> =
            tasks.iter().map(|t| (t.id, calendar.move_by(t.schedule, days))).collect();
        let plan = Plan::new(TaskSet { generation: 1, tasks, links }, catalog);
        let moved = nudge_all(&plan, TaskId(0), &all, Command::Move(days)).unwrap();
        prop_assert_eq!(moved.rooms(), &[]);
        for change in moved.own() {
            prop_assert_eq!(change.to, expected[&change.task]);
            prop_assert_eq!(change.extra, 0);
        }
    }
}

#[test]
fn what_has_to_give_in_a_mixed_chain_is_shown() {
    let weekend = |first, last| WorkCalendar::default().plan(first, last, true);
    let tasks = vec![
        task(1, "Prepare", planned((1, 11), (1, 15))),
        task(2, "Dive", weekend(day(1, 16), day(1, 17))),
        task(3, "Report", planned((1, 18), (1, 18))),
        task(4, "Print", planned((1, 20), (1, 20))),
    ];
    let links = vec![link(1, 1, 2, FS, 0), link(2, 2, 3, FS, 0), link(3, 3, 4, FS, 0)];
    let plan = plan(tasks, links);
    let moved = nudge(&plan, TaskId(1), Command::Chain(1)).unwrap();
    let days: Vec<Date> = moved.own().map(|c| first_day(&c.to)).collect();
    // The dive now takes two days of the week. The report waits for it, and the free Tuesday
    // before the print is used up.
    assert_eq!(days, [day(1, 12), day(1, 19), day(1, 21), day(1, 22)]);
    assert_eq!(moved.change_of(TaskId(3)).unwrap().extra, 2);
    let lines = tooltip(&plan, &moved, TODAY);
    assert!(lines.iter().any(|l| l.contains("tasks move further to stay in order")), "{lines:?}");
    // A week later it is a weekend again, and all is as it was.
    let week = nudge(&plan, TaskId(1), Command::Chain(5)).unwrap();
    assert!(week.rooms().is_empty() && week.own().all(|c| c.extra == 0));
}
