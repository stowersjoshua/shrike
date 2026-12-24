//! Edits in quick succession, slow connections, and questions that nobody needs.

#![expect(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

mod common;

use std::cell::Cell;
use std::path::PathBuf;
use std::time::Duration;

use api::request::Dates;
use api::{Id, Request};
use common::{Run, count};
use jiff::ToSpan;
use jiff::civil::{Date, date};
use model::{Edit, LinkKind, Resolution, Schedule};
use sim::Fault;
use sync::Input;

fn span(from: i8, to: i8) -> Schedule {
    Schedule::Planned {
        start: date(2026, 3, from).at(9, 0, 0, 0),
        due: date(2026, 3, to).at(17, 0, 0, 0),
        duration: 480 * i64::from(to - from + 1),
        work_on_weekends: false,
    }
}

/// Two working days in March.
fn planned(from: i8) -> Schedule {
    span(from, from + 1)
}

fn days(from: i8) -> Dates {
    Dates::span(date(2026, 3, from), date(2026, 3, from + 1))
}

fn start_of(run: &Run, id: &Id) -> Date {
    run.sim.world().task(id).unwrap().dates.unwrap().start.unwrap().date()
}

/// The small world after a while, so that nothing was read just now.
fn at_rest() -> (Run, sim::SmallWorld) {
    let (mut run, ids) = Run::small();
    run.pass(120);
    run.sent.clear();
    (run, ids)
}

fn go_online(run: &mut Run) {
    run.offline = false;
    run.step(Input::Network(true));
}

fn is_read(request: &Request) -> bool {
    matches!(request, Request::GetTasks { .. })
}

fn changes(request: &Request, id: &Id) -> bool {
    matches!(request, Request::UpdateTask { id: changed, .. } if changed == id)
}

/// Tasks in a row, one day each, all loaded.
fn chain(run: &mut Run, ids: &sim::SmallWorld, length: i64) -> Vec<Id> {
    let first = date(2026, 3, 2);
    let mut chain: Vec<Id> = Vec::new();
    for step in 0..length {
        let id = run.sim.outside().create_task(&ids.dinghy, &format!("Step {step}")).unwrap();
        let day = first.saturating_add(step.days());
        run.sim.outside().set_dates(&id, Dates::span(day, day)).unwrap();
        if let Some(before) = chain.last() {
            run.sim.outside().link(before, &id).unwrap();
        }
        chain.push(id);
    }
    run.step(Input::SyncNow);
    run.pass(1800);
    run.sent.clear();
    chain
}

fn asks_about(run: &Run, id: &Id) -> bool {
    run.attention().iter().any(|item| item.task == Some(run.id(id)))
}

/// Everything as on a normal connection. The user moves both linked tasks. Then they drag only the
/// start of the first one, which moves nothing else, and `gap` seconds later the whole first task.
/// The second one follows, as Wrike does it. Nobody else is there, so there is nothing to ask.
#[test]
fn two_quick_changes_of_the_first_task_need_no_question() {
    let mut asked = Vec::new();
    for answer in [250, 350, 450, 600] {
        for gap in 0..6 {
            let (mut run, ids) = at_rest();
            run.sim.quirks().answer_time = Duration::from_millis(answer);
            run.try_submit_all(vec![
                Edit::SetSchedule(run.id(&ids.sand), planned(10)),
                Edit::SetSchedule(run.id(&ids.paint), planned(12)),
            ])
            .unwrap();
            run.pass(10);
            assert_eq!(run.pending(), 0);
            run.submit(Edit::SetSchedule(run.id(&ids.sand), span(9, 11)));
            run.pass(gap);
            run.submit(Edit::SetSchedule(run.id(&ids.sand), span(16, 18)));
            run.pass(300);
            assert_eq!(start_of(&run, &ids.sand), date(2026, 3, 16));
            if !run.attention().is_empty() {
                asked.push((answer, gap));
            }
        }
    }
    assert_eq!(asked, [], "asked without need: (answer in ms, gap in s)");
}

/// The same with two moves of the whole task. The milestone behind the second one does not move
/// along, so the first move stays open for three seconds, and the second one falls into that time.
#[test]
fn two_quick_moves_of_the_first_task_need_no_question() {
    let mut asked = Vec::new();
    for answer in [350, 1000, 2500, 4000] {
        for gap in 0..8 {
            let (mut run, ids) = at_rest();
            run.try_submit_all(vec![
                Edit::SetSchedule(run.id(&ids.sand), planned(9)),
                Edit::SetSchedule(run.id(&ids.paint), planned(12)),
            ])
            .unwrap();
            run.pass(10);
            run.sim.quirks().answer_time = Duration::from_millis(answer);
            run.submit(Edit::SetSchedule(run.id(&ids.sand), planned(16)));
            run.pass(gap);
            run.submit(Edit::SetSchedule(run.id(&ids.sand), planned(18)));
            run.pass(300);
            if !run.attention().is_empty() {
                asked.push((answer, gap));
            }
        }
    }
    assert_eq!(asked, [], "asked without need: (answer in ms, gap in s)");
}

/// The user moves both tasks, twice, `gap` seconds apart, and the application may end in between.
#[test]
fn moving_a_chain_twice_needs_no_question() {
    let mut wrong = Vec::new();
    for gap in 0..8 {
        for crash in [None, Some(0), Some(1), Some(2), Some(4)] {
            let (mut run, ids) = at_rest();
            for from in [9, 16] {
                run.try_submit_all(vec![
                    Edit::SetSchedule(run.id(&ids.sand), planned(from)),
                    Edit::SetSchedule(run.id(&ids.paint), planned(from + 2)),
                ])
                .unwrap();
                run.pass(gap);
            }
            if let Some(after) = crash {
                run.pass(after);
                run.crash();
            }
            run.pass(600);
            let there = (start_of(&run, &ids.sand), start_of(&run, &ids.paint));
            let is_right = there == (date(2026, 3, 16), date(2026, 3, 18));
            if !is_right || !run.attention().is_empty() {
                wrong.push((gap, crash, there, run.attention().len()));
            }
        }
    }
    assert_eq!(wrong, []);
}

/// There is a question about the second task. The user moves the whole chain, and Wrike moves the
/// second task `delay` seconds late, away from where the user has just put it.
/// Returns where it is in the end, and how many questions there are.
fn chain_with_a_question(delay: u64, has_question: bool) -> (Date, usize) {
    let (mut run, ids) = at_rest();
    if has_question {
        run.offline = true;
        run.submit(Edit::SetSchedule(run.id(&ids.paint), planned(12)));
        run.sim.outside().set_dates(&ids.paint, days(16)).unwrap();
        go_online(&mut run);
        run.pass(60);
        assert_eq!(run.attention().len(), 1);
    }
    run.sim.quirks().cascade_delay = Duration::from_secs(delay);
    run.try_submit_all(vec![
        Edit::SetSchedule(run.id(&ids.sand), planned(9)),
        Edit::SetSchedule(run.id(&ids.paint), planned(24)),
    ])
    .unwrap();
    run.pass(900);
    assert_eq!(run.pending(), 0);
    (start_of(&run, &ids.paint), run.attention().len())
}

#[test]
fn dates_stay_where_the_user_put_them_also_while_there_is_an_older_question() {
    let mut wrong = Vec::new();
    for delay in [0, 1, 2, 4, 5, 8, 12] {
        for has_question in [false, true] {
            let (start, asked) = chain_with_a_question(delay, has_question);
            if start != date(2026, 3, 24) && asked <= usize::from(has_question) {
                wrong.push((delay, has_question, start));
            }
        }
    }
    assert_eq!(wrong, [], "the dates are others and nobody was told");
}

/// The user gives a task dates and puts it behind another one, and closes the laptop. The next
/// morning a colleague moves the task. That has nothing to do with the link.
#[test]
fn what_a_colleague_does_the_next_day_needs_no_question() {
    let mut asked = Vec::new();
    for with_link in [false, true] {
        let (mut run, ids) = at_rest();
        let mut create = |name: &str, from: i8| {
            let id = run.sim.outside().create_task(&ids.dinghy, name).unwrap();
            run.sim.outside().set_dates(&id, days(from)).unwrap();
            id
        };
        let (first, second) = (create("First", 9), create("Second", 4));
        run.pass(300);
        let (predecessor, successor) = (run.id(&first), run.id(&second));
        let mut edits = vec![Edit::SetSchedule(successor, planned(16))];
        if with_link {
            let kind = LinkKind::FinishToStart;
            edits.push(Edit::AddLink { predecessor, successor, kind, lag: 0 });
        }
        run.try_submit_all(edits).unwrap();
        run.pass(10);
        assert_eq!(run.pending(), 0);
        run.offline = true;
        run.step(Input::Network(false));
        run.pass(16 * 3600);
        run.sim.outside().set_dates(&second, days(24)).unwrap();
        run.pass(3600);
        go_online(&mut run);
        run.pass(600);
        assert_eq!(start_of(&run, &second), date(2026, 3, 24), "the colleague's dates stay");
        if asks_about(&run, &second) {
            asked.push(with_link);
        }
    }
    assert!(asked.is_empty(), "asked without need (with a link): {asked:?}");
}

/// One move of the first task of a long chain, with answers that all take the same time.
#[test]
fn a_move_leaves_for_every_length_of_chain_and_every_speed() {
    let mut stuck = Vec::new();
    for length in [2, 120, 450, 750] {
        let (mut run, ids) = at_rest();
        let chain = chain(&mut run, &ids, length);
        let calendar = run.view().catalog().unwrap().calendar.clone();
        for answer in [350, 1000, 2600, 3500, 4900, 5100, 9000, 20_000] {
            run.sim.quirks().answer_time = Duration::from_millis(answer);
            run.sent.clear();
            let task = run.task(&chain[0]).unwrap();
            run.submit(Edit::SetSchedule(task.id, calendar.move_by(task.schedule, 1)));
            run.pass(900);
            let has_left = run.sent.iter().any(|sent| changes(&sent.request, &chain[0]));
            if !has_left {
                stuck.push((length, answer, count(&run, is_read)));
                run.sim.quirks().answer_time = Duration::from_millis(100);
            }
            run.pass(900);
        }
    }
    assert_eq!(stuck, [], "(tasks, answer in ms, looks in 15 minutes) and no move");
}

/// Answers of different speed, one after the other.
#[test]
fn edits_leave_when_answers_take_turns_being_slow() {
    let patterns: [&[u64]; 6] =
        [&[6, 0], &[6, 6, 0], &[0, 6, 6], &[4, 6], &[6, 4, 6, 0], &[20, 20, 4]];
    let mut stuck = Vec::new();
    for pattern in patterns {
        let (mut run, ids) = at_rest();
        let turn = Cell::new(0);
        let own = pattern.to_vec();
        run.disturb = Some(Box::new(move |request| {
            let at = turn.get();
            if !is_read(request) {
                return None;
            }
            turn.set(at + 1);
            let wait = own[at % own.len()];
            (wait > 0).then_some(Fault::Slow(Duration::from_secs(wait)))
        }));
        run.submit(Edit::SetSchedule(run.id(&ids.sand), planned(16)));
        run.submit(Edit::SetTitle(run.id(&ids.paint), "Mine".into()));
        run.pass(900);
        if run.pending() > 0 {
            stuck.push((pattern, count(&run, is_read)));
        }
    }
    assert_eq!(stuck, []);
}

/// Three large files are on their way for ten minutes, and nothing else can be written meanwhile.
#[test]
fn edits_that_wait_for_large_files_do_not_cause_a_storm() {
    let (mut run, ids) = at_rest();
    let is_file = |request: &Request| format!("{request:?}").contains("Attachment");
    run.disturb = Some(Box::new(move |request| {
        let is_write = !is_read(request) && is_file(request);
        is_write.then_some(Fault::Slow(Duration::from_secs(600)))
    }));
    for (at, id) in [&ids.sand, &ids.paint, &ids.buy_paint].into_iter().enumerate() {
        let path = PathBuf::from(format!("/large-{at}.bin"));
        run.submit(Edit::AddAttachment { task: run.id(id), path });
    }
    run.pass(20);
    run.sent.clear();
    let before = run.sent.len();
    for id in [&ids.sand, &ids.paint, &ids.buy_paint] {
        run.submit(Edit::SetTitle(run.id(id), "Mine".into()));
    }
    run.pass(300);
    let requests = run.sent.len() - before;
    println!("{requests} requests in five minutes, {} waiting", run.pending());
    assert!(requests <= 100, "{requests} requests in five minutes");
}

/// The look at the task and the one at the task after it follow each other, and a look counts for one
/// minute at most. So if every look takes longer than half of that, the move waits.
#[test]
fn a_move_leaves_even_if_every_look_takes_almost_half_a_minute() {
    let mut stuck = Vec::new();
    for seconds in [20, 25, 29] {
        let (mut run, ids) = at_rest();
        run.disturb = Some(Box::new(move |request| {
            is_read(request).then_some(Fault::Slow(Duration::from_secs(seconds)))
        }));
        run.submit(Edit::SetSchedule(run.id(&ids.sand), planned(9)));
        run.pass(3600);
        if !run.sent.iter().any(|sent| changes(&sent.request, &ids.sand)) {
            stuck.push((seconds, count(&run, is_read), run.attention().len()));
        }
    }
    assert_eq!(stuck, [], "(seconds, looks in an hour, questions) and no move");
}

/// Three looks in a row took 20 seconds, so the last one counts for 45 more. Then Wrike asks to slow
/// down for 30 seconds, and meanwhile a colleague changes the title.
#[test]
fn a_title_that_was_held_back_after_slow_looks_does_not_replace_a_newer_one() {
    let (mut run, ids) = at_rest();
    let is_first = Cell::new(true);
    let sand = ids.sand.clone();
    run.disturb = Some(Box::new(move |request| {
        if changes(request, &sand) && is_first.replace(false) {
            return Some(Fault::TooManyRequests { retry_after: Some(Duration::from_secs(30)) });
        }
        is_read(request).then_some(Fault::Slow(Duration::from_secs(20)))
    }));
    run.submit(Edit::SetTitle(run.id(&ids.sand), "Mine".into()));
    run.pass_until(300, |run| run.sent.iter().any(|sent| changes(&sent.request, &ids.sand)));
    run.pass(5);
    run.sim.outside().set_title(&ids.sand, "Theirs").unwrap();
    run.pass(600);
    let title = run.sim.world().task(&ids.sand).unwrap().title.unwrap();
    assert_eq!(title, "Theirs", "replaced without a question, {} asked", run.attention().len());
}

/// A normal connection, no faults. The user moves two linked tasks in different ways while a
/// colleague gives the second one other dates at any time. More than two seconds away from every
/// request of ours, the dates of the colleague must stay or the user must be asked.
#[test]
fn dates_of_a_colleague_survive_quick_moves_on_a_normal_connection() {
    let (mut lost, mut runs, mut asked) = (Vec::new(), 0, 0);
    for shape in 0..5 {
        for gap in [0, 1, 2, 3, 5, 9] {
            for theirs_at in 0..24 {
                let (mut run, ids) = at_rest();
                let (sand, paint) = (run.id(&ids.sand), run.id(&ids.paint));
                let both = |from: i8| {
                    vec![
                        Edit::SetSchedule(sand, planned(from)),
                        Edit::SetSchedule(paint, planned(from + 2)),
                    ]
                };
                let one = |from: i8| vec![Edit::SetSchedule(sand, planned(from))];
                let second = |from: i8| vec![Edit::SetSchedule(paint, planned(from))];
                let steps = match shape {
                    0 => vec![both(9), both(16)],
                    1 => vec![both(9), one(16)],
                    2 => vec![both(9), one(16), one(17)],
                    3 => vec![one(9), second(16), one(16)],
                    _ => vec![both(9), second(16), both(17)],
                };
                let start = run.sim.now();
                let mut last = None;
                for second in 0..40_i64 {
                    if second % gap.max(1) == 0
                        && let Some(edits) =
                            steps.get(usize::try_from(second / gap.max(1)).unwrap())
                    {
                        run.try_submit_all(edits.clone()).unwrap();
                    }
                    if second == theirs_at {
                        run.sim.outside().set_dates(&ids.paint, days(30)).unwrap();
                        last = Some(run.sim.now());
                    }
                    run.pass(1);
                }
                run.pass(600);
                runs += 1;
                let theirs = last.unwrap();
                let mine = [&ids.sand, &ids.paint];
                let writes: Vec<_> = run
                    .sent
                    .iter()
                    .filter(|sent| sent.at >= start)
                    .filter(|sent| mine.iter().any(|id| changes(&sent.request, id)))
                    .collect();
                let is_near = writes
                    .iter()
                    .any(|sent| sent.at.duration_since(theirs).as_millis().abs() <= 3000);
                let replaced = writes
                    .iter()
                    .any(|sent| sent.at > theirs && changes(&sent.request, &ids.paint));
                asked += usize::from(!is_near && asks_about(&run, &ids.paint));
                if replaced && !is_near && !asks_about(&run, &ids.paint) {
                    lost.push((shape, gap, theirs_at));
                }
            }
        }
    }
    assert!(asked > 0, "the colleague never got in the way in {runs} runs");
    println!("{runs} runs, asked in {asked}");
    assert_eq!(lost, [], "(shape, gap, second) replaced without a question");
}

/// Everything takes equally long, also what is asked about links and comments.
#[test]
fn changes_of_links_and_comments_leave_on_a_slow_connection() {
    let mut stuck = Vec::new();
    for seconds in [1, 4, 6, 12, 25] {
        let (mut run, ids) = at_rest();
        let sand = run.id(&ids.sand);
        run.submit(Edit::AddComment { task: sand, markup: "First".into(), reply_to: None });
        run.pass(60);
        let detail = run.view().detail(sand).unwrap().unwrap();
        let (link, comment) = (detail.links[0].0.id, detail.comments[0].id);
        run.sent.clear();
        run.disturb = Some(Box::new(move |_| Some(Fault::Slow(Duration::from_secs(seconds)))));
        run.submit(Edit::ChangeLink { link, kind: LinkKind::FinishToStart, lag: 480 });
        run.submit(Edit::ChangeComment { comment, markup: "Second".into() });
        run.pass(900);
        if run.pending() > 0 || run.sent.len() > 200 {
            stuck.push((seconds, run.pending(), run.sent.len()));
        }
    }
    assert_eq!(stuck, [], "(seconds, edits that wait, requests in 15 minutes)");
}

/// The user moves two linked tasks, and both answers arrive. Wrike moves the second task along four
/// seconds later, when the network has just gone, and a colleague renames it before the user is
/// back. The only time that Wrike has is then the one of the new title, which says nothing about the
/// dates. So the user has to be asked, however long they were away.
#[test]
fn a_new_title_does_not_hide_that_wrike_moved_the_task_late() {
    for away in [30, 2280] {
        let (mut run, ids) = at_rest();
        let chain = chain(&mut run, &ids, 2);
        run.sim.quirks().cascade_delay = Duration::from_secs(4);
        let (first, second) = (run.id(&chain[0]), run.id(&chain[1]));
        let moves = [(first, planned(9)), (second, planned(12))];
        run.try_submit_all(moves.map(|(task, to)| Edit::SetSchedule(task, to)).to_vec()).unwrap();
        run.pass_until(30, |run| run.pending() == 0);
        run.offline = true;
        run.step(Input::Network(false));
        run.pass(away / 2);
        run.sim.outside().set_title(&chain[1], "Another title").unwrap();
        run.pass(away / 2);
        go_online(&mut run);
        run.pass(900);
        assert_ne!(start_of(&run, &chain[1]), date(2026, 3, 12), "Wrike has moved it");
        assert!(asks_about(&run, &chain[1]), "away for {away} seconds, and nobody was told");
    }
}

/// The same, but a colleague changes something and puts it back, so only the time of the task is
/// different. If the task went exactly as far as the one before it, that was probably Wrike, and the
/// user is asked. If it is somewhere else, a colleague put it there long after the move.
#[test]
fn a_change_that_cannot_be_seen_does_not_hide_that_wrike_moved_the_task_late() {
    for by_colleague in [false, true] {
        let (mut run, ids) = at_rest();
        let chain = chain(&mut run, &ids, 2);
        let title = run.sim.world().task(&chain[1]).unwrap().title.unwrap();
        run.sim.quirks().cascade_delay = Duration::from_secs(4);
        let (first, second) = (run.id(&chain[0]), run.id(&chain[1]));
        let moves = [(first, span(9, 9)), (second, span(12, 12))];
        run.try_submit_all(moves.map(|(task, to)| Edit::SetSchedule(task, to)).to_vec()).unwrap();
        run.pass_until(30, |run| run.pending() == 0);
        run.offline = true;
        run.step(Input::Network(false));
        run.pass(1200);
        assert_ne!(start_of(&run, &chain[1]), date(2026, 3, 12), "Wrike has moved it");
        if by_colleague {
            let day = date(2026, 3, 17);
            run.sim.outside().set_dates(&chain[1], Dates::span(day, day)).unwrap();
        } else {
            run.sim.outside().set_title(&chain[1], "Another title").unwrap();
            run.sim.outside().set_title(&chain[1], &title).unwrap();
        }
        run.pass(1200);
        go_online(&mut run);
        run.pass(900);
        assert_eq!(asks_about(&run, &chain[1]), !by_colleague, "a colleague moved: {by_colleague}");
    }
}

/// The user moves only the first of two linked tasks, and gives the second one dates a few seconds
/// later. Wrike takes its time and moves the second one only then, away from where the user has just
/// put it.
#[test]
fn dates_that_the_user_gives_soon_after_a_move_are_looked_after_as_well() {
    let mut unnoticed = Vec::new();
    for gap in [1, 4, 6, 9, 12] {
        let (mut run, ids) = at_rest();
        let chain = chain(&mut run, &ids, 2);
        run.sim.quirks().cascade_delay = Duration::from_secs(15);
        let (first, second) = (run.id(&chain[0]), run.id(&chain[1]));
        run.submit(Edit::SetSchedule(first, planned(9)));
        run.pass(gap);
        run.submit(Edit::SetSchedule(second, planned(24)));
        run.pass(900);
        if start_of(&run, &chain[1]) != date(2026, 3, 24) && !asks_about(&run, &chain[1]) {
            unnoticed.push(gap);
        }
    }
    assert!(unnoticed.is_empty(), "moved away, and nobody was told: {unnoticed:?} seconds later");
}

/// The user moves both linked tasks and deletes the second one at once, and takes that back after a
/// while. Wrike has moved it along just before it was gone, `delay` milliseconds after the first one.
#[test]
fn a_deleted_task_that_wrike_moved_late_does_not_come_back_somewhere_else_unnoticed() {
    let mut unnoticed = Vec::new();
    let mut moved = 0;
    for delay in (3000..5000).step_by(100) {
        let (mut run, ids) = at_rest();
        let chain = chain(&mut run, &ids, 2);
        run.sim.quirks().cascade_delay = Duration::from_millis(delay);
        let (first, second) = (run.id(&chain[0]), run.id(&chain[1]));
        let moves = [(first, planned(9)), (second, planned(12))];
        run.try_submit_all(moves.map(|(task, to)| Edit::SetSchedule(task, to)).to_vec()).unwrap();
        run.pass_until(30, |run| run.pending() == 0);
        let deletion = run.submit(Edit::DeleteTask(second));
        run.pass(600);
        moved += usize::from(start_of(&run, &chain[1]) != date(2026, 3, 12));
        assert!(run.undo(deletion.undo));
        run.pass(900);
        if start_of(&run, &chain[1]) != date(2026, 3, 12) && !asks_about(&run, &chain[1]) {
            unnoticed.push(delay);
        }
    }
    assert!(moved > 0, "Wrike never moved it, so this has tested nothing");
    assert!(unnoticed.is_empty(), "moved, and nobody was told, with a delay of {unnoticed:?} ms");
}

/// The user moves a whole chain and deletes its last task. Wrike takes its time, and what it does late
/// to the tasks in between moves the last one farther than any of the user's moves would. So the user
/// is asked about the deletion, deletes the task anyway, and takes that back after a while. Coming back
/// changes the task as well, so its time no longer tells when it was moved.
#[test]
fn a_task_that_was_deleted_anyway_does_not_come_back_somewhere_else_unnoticed() {
    let (mut run, ids) = at_rest();
    let chain = chain(&mut run, &ids, 4);
    run.sim.quirks().cascade_delay = Duration::from_secs(15);
    // With tasks that go on over a weekend, the steps of the chain do not add up in working days.
    let also_weekends = |from, to| match span(from, to) {
        Schedule::Planned { start, due, .. } => {
            Schedule::Planned { start, due, duration: 480, work_on_weekends: true }
        }
        other => other,
    };
    let wanted = [(9, 10), (11, 13), (13, 13), (15, 16)].map(|(from, to)| also_weekends(from, to));
    let tasks: Vec<_> = chain.iter().map(|id| run.id(id)).collect();
    let moves = tasks.iter().zip(wanted).map(|(task, to)| Edit::SetSchedule(*task, to));
    run.try_submit_all(moves.collect()).unwrap();
    run.pass_until(60, |run| run.pending() == 0);
    run.pass(10);
    let deletion = run.submit(Edit::DeleteTask(tasks[3]));
    run.pass(600);
    assert_ne!(start_of(&run, &chain[3]), date(2026, 3, 15), "Wrike moves it");
    let asked = run.attention();
    let asked = asked.iter().find(|item| matches!(item.edit, Edit::DeleteTask(_))).unwrap().id;
    run.resolve(asked, Resolution::UseMine);
    run.pass(600);
    assert!(run.undo(deletion.undo));
    run.pass(900);
    assert!(asks_about(&run, &chain[3]), "at {}, and nobody is told", start_of(&run, &chain[3]));
}

/// The user moves both linked tasks, and `gap` seconds later the first one by one more day. Wrike
/// takes `delay` seconds to move the second one along, also with the first of these moves. It may stay
/// where the user put it or follow the last move, or else there has to be a question.
#[test]
fn what_an_earlier_move_does_late_is_not_taken_for_an_effect_of_the_next_one() {
    let mut unnoticed = Vec::new();
    for (delay, gap) in
        [1, 2, 5, 7, 10, 15].into_iter().flat_map(|d| (1..20).step_by(2).map(move |g| (d, g)))
    {
        let (mut run, ids) = at_rest();
        let chain = chain(&mut run, &ids, 2);
        run.sim.quirks().cascade_delay = Duration::from_secs(delay);
        let (first, second) = (run.id(&chain[0]), run.id(&chain[1]));
        let moves = [(first, span(9, 9)), (second, span(17, 17))];
        run.try_submit_all(moves.map(|(task, to)| Edit::SetSchedule(task, to)).to_vec()).unwrap();
        run.pass(gap);
        run.submit(Edit::SetSchedule(first, span(10, 10)));
        run.pass(900);
        let start = start_of(&run, &chain[1]).day();
        if ![17, 18].contains(&start) && !asks_about(&run, &chain[1]) {
            unnoticed.push((delay, gap, start));
        }
    }
    assert!(unnoticed.is_empty(), "moved, and nobody was told (delay, gap, day): {unnoticed:?}");
}

/// The user moves both linked tasks to later days while a colleague takes the second one to an earlier
/// day, in the same second in which the move of the first one arrives. The move of the second one
/// leaves much later. Wrike did not do this, because it would have moved the task the same way.
#[test]
fn dates_of_a_colleague_from_the_second_of_a_move_are_not_replaced() {
    let mut replaced = Vec::new();
    let mut stayed = 0;
    for after in (0..1500).step_by(100) {
        let (mut run, ids) = at_rest();
        let chain = chain(&mut run, &ids, 2);
        let (first, second) = (run.id(&chain[0]), run.id(&chain[1]));
        let id = chain[1].clone();
        let is_first = std::cell::Cell::new(true);
        run.disturb = Some(Box::new(move |request| {
            let is_late = changes(request, &id) && is_first.replace(false);
            is_late.then_some(Fault::TooManyRequests { retry_after: Some(Duration::from_secs(50)) })
        }));
        let moves = [(first, span(9, 9)), (second, span(17, 17))];
        run.try_submit_all(moves.map(|(task, to)| Edit::SetSchedule(task, to)).to_vec()).unwrap();
        let is_sent = |run: &Run| run.sent.iter().any(|sent| changes(&sent.request, &chain[0]));
        while !is_sent(&run) {
            run.pass_for(jiff::SignedDuration::from_millis(50));
        }
        run.pass_for(jiff::SignedDuration::from_millis(after));
        let day = date(2026, 2, 16);
        run.sim.outside().set_dates(&chain[1], Dates::span(day, day)).unwrap();
        run.pass(900);
        if start_of(&run, &chain[1]) == day {
            stayed += 1;
        } else if !asks_about(&run, &chain[1]) {
            replaced.push(after);
        }
    }
    assert!(stayed > 0, "nothing was tested");
    assert!(replaced.is_empty(), "replaced, and nobody was asked, after {replaced:?} ms");
}

/// The user moves both linked tasks and is asked about the second one, which Wrike has meanwhile moved
/// along with the first. Then a colleague gives it just the dates that the user wants, so the answer
/// "mine" has nothing left to send. After that, the colleague puts it back to where Wrike had moved it.
/// That is no effect of the user's move, also if the user took the edit back.
fn dates_given_back_by_a_colleague(is_undone: bool) {
    let (mut run, ids) = at_rest();
    let chain = chain(&mut run, &ids, 2);
    run.offline = true;
    run.submit(Edit::SetSchedule(run.id(&chain[0]), span(9, 9)));
    let own = run.submit(Edit::SetSchedule(run.id(&chain[1]), span(17, 17)));
    let day = date(2026, 2, 16);
    run.sim.outside().set_dates(&chain[1], Dates::span(day, day)).unwrap();
    go_online(&mut run);
    run.pass(60);
    let moved = start_of(&run, &chain[1]);
    assert_ne!(moved, day, "Wrike moves it along");
    let question = run.attention().first().unwrap().id;

    let wanted = date(2026, 3, 17);
    run.sim.outside().set_dates(&chain[1], Dates::span(wanted, wanted)).unwrap();
    run.step(Input::SyncNow);
    run.pass_until(600, |run| run.task(&chain[1]).unwrap().schedule == span(17, 17));
    run.offline = true;
    run.resolve(question, Resolution::UseMine);
    if is_undone {
        run.undo(own.undo);
    }
    run.pass(300);
    run.sim.outside().set_dates(&chain[1], Dates::span(moved, moved)).unwrap();
    go_online(&mut run);
    run.pass(900);
    assert!(
        start_of(&run, &chain[1]) == moved || asks_about(&run, &chain[1]),
        "replaced by {}, and nobody was asked",
        start_of(&run, &chain[1])
    );
}

#[test]
fn dates_that_a_colleague_gives_back_are_not_replaced() {
    dates_given_back_by_a_colleague(false);
}

#[test]
fn dates_that_a_colleague_gives_back_after_an_undo_are_not_replaced() {
    dates_given_back_by_a_colleague(true);
}
