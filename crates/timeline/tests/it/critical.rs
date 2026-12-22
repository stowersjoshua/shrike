use std::sync::Arc;

use jiff::civil::{Date, date};
use model::{Catalog, Link, LinkId, LinkKind, Schedule, StatusId, Task, TaskId, TaskSet};
use proptest::prelude::*;
use timeline::{Float, Plan, critical_path};

use crate::fixture::{
    ACTIVE, CANCELED, DEFERRED, DONE, TaskExt, catalog, day, link, milestone, plan, planned, task,
};

const FS: LinkKind = LinkKind::FinishToStart;

fn days(total: i64, free: i64) -> Option<Float> {
    Some(Float { total: total * 480, free: free * 480 })
}

#[test]
fn cap_critical_path__path_marks_exactly_the_chain_without_slack() {
    let tasks = vec![
        task(1, "Design", planned((1, 4), (1, 8))),
        task(2, "Build", planned((1, 11), (1, 20))),
        task(3, "Paint", planned((1, 11), (1, 13))),
        task(4, "Test", planned((1, 21), (1, 27))),
        task(5, "Manual", planned((1, 18), (1, 19))),
        task(6, "Launch", milestone(1, 27)),
        task(7, "Notes", Schedule::UNSCHEDULED),
    ];
    let links = vec![
        link(1, 1, 2, FS, 0),
        link(2, 1, 3, FS, 0),
        link(3, 2, 4, FS, 0),
        link(4, 3, 4, FS, 0),
        link(5, 4, 6, LinkKind::FinishToFinish, 0),
        link(6, 3, 5, FS, 1),
    ];
    let path = critical_path(&plan(tasks, links));
    let mut critical: Vec<i64> = path.tasks().map(|t| t.0).collect();
    critical.sort_unstable();
    assert_eq!(critical, [1, 2, 4, 6]);
    assert_eq!(path.finish(), Some(day(1, 27)));
    // Paint ends on Wednesday 13. Testing starts six working days later, on Thursday 21, but the
    // manual needs it a day after Friday 15, with a day of lag.
    assert_eq!(path.float(TaskId(3)), days(5, 1));
    assert_eq!(path.float(TaskId(5)), days(6, 6));
    assert_eq!(path.float(TaskId(7)), None);
    let links: Vec<i64> = (1..=6).filter(|l| path.is_critical_link(LinkId(*l))).collect();
    assert_eq!(links, [1, 3, 5]);
}

#[test]
fn dates_that_break_a_link_give_negative_float() {
    let tasks = vec![
        task(1, "Survey", planned((1, 4), (1, 8))),
        task(2, "Report", planned((1, 7), (1, 12))),
    ];
    let path = critical_path(&plan(tasks, vec![link(1, 1, 2, FS, 0)]));
    assert_eq!(path.float(TaskId(1)), days(-2, -2));
    assert_eq!(path.float(TaskId(2)), days(0, 0));
    assert!(path.is_critical(TaskId(1)) && path.is_critical_link(LinkId(1)));
}

#[test]
fn finished_and_paused_work_takes_no_part() {
    for status in [DONE, CANCELED, DEFERRED] {
        let tasks = vec![
            task(1, "Survey", planned((1, 4), (1, 8))),
            task(2, "Report", planned((1, 11), (1, 29))).status(status),
            task(3, "Review", planned((1, 11), (1, 13))),
        ];
        let path = critical_path(&plan(tasks, vec![link(1, 1, 2, FS, 0)]));
        assert_eq!(path.float(TaskId(2)), None);
        assert_eq!(path.float(TaskId(1)), days(3, 3));
        assert_eq!(path.finish(), Some(day(1, 13)));
    }
    let nothing = critical_path(&plan(Vec::new(), Vec::new()));
    assert_eq!((nothing.finish(), nothing.tasks().count()), (None, 0));
}

#[test]
fn links_in_a_circle_are_left_out_and_reported() {
    let tasks = vec![
        task(1, "Before", planned((1, 4), (1, 5))),
        task(2, "Chicken", planned((1, 6), (1, 7))),
        task(3, "Egg", planned((1, 8), (1, 11))),
        task(4, "After", planned((1, 12), (1, 14))),
    ];
    let links = vec![
        link(1, 1, 2, FS, 0),
        link(2, 2, 3, FS, 0),
        link(3, 3, 2, FS, 0),
        link(4, 3, 4, FS, 0),
    ];
    let path = critical_path(&plan(tasks, links));
    assert_eq!(path.circular_links(), [LinkId(2), LinkId(3)]);
    assert_eq!(path.float(TaskId(3)), days(0, 0));
    assert_eq!(path.float(TaskId(2)), days(5, 5));
    assert_eq!(path.float(TaskId(1)), days(5, 0));
}

/// Half a working day.
const UNIT: i64 = 240;

/// A task in units on a line of working time.
#[derive(Clone, Copy, Debug)]
struct Work {
    start: i64,
    length: i64,
    status: StatusId,
}

/// The working day with this number, counted from Monday, January 4, 2027, a holiday left out.
fn working_day(number: i64) -> Date {
    let mut at = date(2027, 1, 4);
    let mut left = number;
    loop {
        let off = at.weekday().to_monday_zero_offset() > 4 || at == HOLIDAY;
        if !off {
            if left == 0 {
                return at;
            }
            left -= 1;
        }
        at = at.tomorrow().unwrap_or(at);
    }
}

const HOLIDAY: Date = date(2027, 1, 13);

fn schedule(work: Work) -> Schedule {
    let end = work.start + work.length;
    let due = working_day((end - 1).div_euclid(2));
    if work.length == 0 {
        return Schedule::Milestone { due: due.at(17, 0, 0, 0) };
    }
    let start = working_day(work.start / 2).at(if work.start % 2 == 0 { 9 } else { 13 }, 0, 0, 0);
    let due = due.at(if end % 2 == 0 { 17 } else { 13 }, 0, 0, 0);
    Schedule::Planned { start, due, duration: work.length * UNIT, work_on_weekends: false }
}

/// Units the successor has to spare, by the definition of each kind of link.
fn room(link: &Link, from: Work, to: Work) -> i64 {
    let (a, b) = match link.kind {
        LinkKind::FinishToStart => (from.start + from.length, to.start),
        LinkKind::StartToStart => (from.start, to.start),
        LinkKind::FinishToFinish => (from.start + from.length, to.start + to.length),
        LinkKind::StartToFinish => (from.start, to.start + to.length),
    };
    b - a - link.lag / UNIT
}

/// Delays one task unit by unit, pushes all others only as far as they must go, and looks at what
/// happened: how long the plan keeps its end, and how long no other task moves.
fn brute_force(works: &[Work], links: &[Link], task: usize) -> (i64, i64) {
    let active = |at: usize| works[at].status == ACTIVE;
    let end = |w: &[Work]| {
        let active = (0..w.len()).filter(|&at| active(at));
        active.map(|at| w[at].start + w[at].length).max().unwrap_or(0)
    };
    let (mut total, mut free) = (None, None);
    for delay in 1.. {
        let mut now = works.to_vec();
        now[task].start += delay;
        loop {
            let mut calm = true;
            for link in links {
                let (from, to) = (link.predecessor.0 as usize, link.successor.0 as usize);
                let missing = -room(link, now[from], now[to]);
                if active(from) && active(to) && missing > 0 {
                    now[to].start += missing;
                    calm = false;
                }
            }
            if calm {
                break;
            }
        }
        let late = end(&now) > end(works);
        let pushed = (0..works.len()).any(|at| at != task && now[at].start != works[at].start);
        if late || pushed {
            free = free.or(Some(delay - 1));
        }
        if late {
            total = Some(delay - 1);
        }
        if let (Some(total), Some(free)) = (total, free) {
            return (total, free);
        }
    }
    unreachable!()
}

fn any_work() -> impl Strategy<Value = Work> {
    let status = prop_oneof![5 => Just(ACTIVE), 1 => Just(DONE)];
    (0..30i64, 0..8i64, status).prop_map(|(start, length, status)| {
        // A milestone is at the end of a day.
        let start = if length == 0 { start / 2 * 2 + 2 } else { start };
        Work { start, length, status }
    })
}

fn any_kind() -> impl Strategy<Value = LinkKind> {
    prop_oneof![
        Just(LinkKind::FinishToStart),
        Just(LinkKind::StartToStart),
        Just(LinkKind::FinishToFinish),
        Just(LinkKind::StartToFinish),
    ]
}

fn with_holiday(tasks: Vec<Task>, links: Vec<Link>) -> Plan {
    let mut catalog: Catalog = catalog();
    catalog.calendar.holidays = vec![HOLIDAY];
    Plan::new(TaskSet { generation: 1, tasks, links }, Arc::new(catalog))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1_000))]

    #[test]
    fn floats_match_a_brute_force_solver(
        works in prop::collection::vec(any_work(), 1..8),
        links in prop::collection::vec((0..8usize, 0..8usize, any_kind(), -6..6i64), 0..14),
    ) {
        // From lower to higher numbers, so there are no circles, and only links that hold.
        let links: Vec<Link> = links
            .into_iter()
            .enumerate()
            .filter(|(_, (a, b, ..))| a < b && *b < works.len())
            .map(|(id, (a, b, kind, lag))| Link {
                lag: lag * UNIT,
                ..link(id as i64, a as i64, b as i64, kind, 0)
            })
            .filter(|l| room(l, works[l.predecessor.0 as usize], works[l.successor.0 as usize]) >= 0)
            .collect();
        let task = |(id, work): (usize, &Work)| {
            task(id as i64, "Task", schedule(*work)).status(work.status)
        };
        let tasks: Vec<Task> = works.iter().enumerate().map(task).collect();
        let path = critical_path(&with_holiday(tasks, links.clone()));
        for (id, work) in works.iter().enumerate() {
            let float = path.float(TaskId(id as i64)).map(|f| (f.total, f.free));
            let expected = (work.status == ACTIVE).then(|| {
                let (total, free) = brute_force(&works, &links, id);
                (total * UNIT, free * UNIT)
            });
            prop_assert_eq!(float, expected, "task {}", id);
        }
    }

    #[test]
    fn any_tangle_gives_the_same_answer_in_any_order(
        works in prop::collection::vec(any_work(), 1..8),
        links in prop::collection::vec((0..8i64, 0..9i64, any_kind(), -6..6i64), 0..20),
    ) {
        let task = |(id, work): (usize, &Work)| {
            task(id as i64, "Task", schedule(*work)).status(work.status)
        };
        let mut tasks: Vec<Task> = works.iter().enumerate().map(task).collect();
        let link = |(id, (a, b, kind, lag))| link(id as i64, a, b, kind, lag);
        let mut links: Vec<Link> = links.into_iter().enumerate().map(link).collect();
        let forwards = critical_path(&with_holiday(tasks.clone(), links.clone()));
        tasks.reverse();
        links.reverse();
        prop_assert_eq!(forwards, critical_path(&with_holiday(tasks, links)));
    }
}
