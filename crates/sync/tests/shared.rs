//! Tasks and links belong to everybody: slow answers, held back edits and colleagues in between.

#![expect(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

mod common;

use std::cell::Cell;
use std::time::Duration;

use api::request::{CustomFieldChange, Dates, DependencyChange, TaskChange};
use api::{Id, Request};
use common::{Run, count};
use jiff::ToSpan;
use jiff::civil::{Date, date};
use model::{Edit, FieldValue, Importance, LinkKind, Resolution, Schedule};
use sim::Fault;
use sync::Input;

/// Two working days in March.
fn planned(from: i8) -> Schedule {
    Schedule::Planned {
        start: date(2026, 3, from).at(9, 0, 0, 0),
        due: date(2026, 3, from + 1).at(17, 0, 0, 0),
        duration: 960,
        work_on_weekends: false,
    }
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

fn hold_back(run: &mut Run, is_it: impl Fn(&Request) -> bool + 'static) {
    let is_first = Cell::new(true);
    run.disturb = Some(Box::new(move |request| {
        let is_refused = is_it(request) && is_first.replace(false);
        is_refused.then_some(Fault::TooManyRequests { retry_after: Some(Duration::from_secs(50)) })
    }));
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

fn move_chain(run: &mut Run, chain: &[Id], by: i64) -> Vec<Date> {
    let calendar = run.view().catalog().unwrap().calendar.clone();
    let wanted: Vec<_> = chain
        .iter()
        .map(|id| run.task(id).unwrap())
        .map(|task| (task.id, calendar.move_by(task.schedule, by)))
        .collect();
    let edits = wanted.iter().map(|(id, to)| Edit::SetSchedule(*id, *to)).collect();
    run.try_submit_all(edits).unwrap();
    wanted
        .iter()
        .map(|(_, to)| match to {
            Schedule::Planned { start, .. } => start.date(),
            _ => panic!("{to:?}"),
        })
        .collect()
}

/// The look at the task itself and the look at the one after it follow each other. If each takes
/// more than five seconds, one of them is always too old.
#[test]
fn a_move_leaves_even_if_every_look_takes_six_seconds() {
    let (mut run, ids) = at_rest();
    run.disturb =
        Some(Box::new(|request| is_read(request).then_some(Fault::Slow(Duration::from_secs(6)))));
    run.submit(Edit::SetSchedule(run.id(&ids.sand), planned(9)));
    run.pass(900);
    let looks = count(&run, is_read);
    assert_eq!(start_of(&run, &ids.sand), date(2026, 3, 9), "{looks} looks and no move");
}

/// The same with a title, which needs only one look.
#[test]
fn a_title_leaves_even_if_every_look_takes_six_seconds() {
    let (mut run, ids) = at_rest();
    run.disturb =
        Some(Box::new(|request| is_read(request).then_some(Fault::Slow(Duration::from_secs(6)))));
    run.submit(Edit::SetTitle(run.id(&ids.sand), "Mine".into()));
    run.pass(900);
    assert_eq!(run.sim.world().task(&ids.sand).unwrap().title.unwrap(), "Mine");
}

/// The answer to the look needs twenty seconds, and what it shows is from the beginning of them. A
/// colleague changes the title in between. Whether a list shows that in time is a matter of luck,
/// so this tries different times.
#[test]
fn a_title_does_not_replace_one_that_is_newer_than_a_slow_look() {
    let mut replaced = Vec::new();
    for wait in (0..60).step_by(10) {
        let (mut run, ids) = at_rest();
        run.pass(wait);
        run.disturb = Some(Box::new(|request| {
            is_read(request).then_some(Fault::Slow(Duration::from_secs(20)))
        }));
        run.submit(Edit::SetTitle(run.id(&ids.sand), "Mine".into()));
        run.pass(2);
        run.sim.outside().set_title(&ids.sand, "Theirs").unwrap();
        run.pass(600);
        if run.sim.world().task(&ids.sand).unwrap().title.unwrap() != "Theirs" {
            replaced.push(wait);
        }
    }
    assert!(replaced.is_empty(), "replaced without a question: {replaced:?}");
}

/// A link belongs to everybody as well.
#[test]
fn a_change_of_a_link_that_was_held_back_does_not_replace_a_newer_one() {
    let (mut run, ids) = at_rest();
    let sand = run.id(&ids.sand);
    let link = run.view().detail(sand).unwrap().unwrap().links[0].0.id;
    hold_back(&mut run, |request| matches!(request, Request::UpdateDependency { .. }));
    run.submit(Edit::ChangeLink { link, kind: LinkKind::FinishToStart, lag: 480 });
    run.pass(20);
    let change = DependencyChange {
        relation_type: api::wire::RelationType::FinishToStart,
        lag_time: Some(960),
    };
    let theirs = Request::UpdateDependency { id: ids.sand_then_paint.clone(), change };
    run.sim.outside().request(&theirs).unwrap();
    run.pass(300);
    let links = run.sim.world().dependencies();
    let now = links.iter().find(|link| link.id == ids.sand_then_paint).unwrap();
    assert_eq!(now.lag_time, Some(960), "{:?}", run.attention());
}

#[test]
fn a_removal_of_a_link_that_was_held_back_asks_about_a_newer_one() {
    let (mut run, ids) = at_rest();
    let sand = run.id(&ids.sand);
    let link = run.view().detail(sand).unwrap().unwrap().links[0].0.id;
    hold_back(&mut run, |request| matches!(request, Request::DeleteDependency { .. }));
    run.submit(Edit::RemoveLink(link));
    run.pass(20);
    let change = DependencyChange {
        relation_type: api::wire::RelationType::FinishToStart,
        lag_time: Some(960),
    };
    let theirs = Request::UpdateDependency { id: ids.sand_then_paint.clone(), change };
    run.sim.outside().request(&theirs).unwrap();
    run.pass(300);
    let links = run.sim.world().dependencies();
    assert!(links.iter().any(|link| link.id == ids.sand_then_paint), "removed without a word");
}

/// There is a question about the dates of the second task. Then the user moves the whole chain by a
/// day in the chart, which gives every task in it new dates, counted from those of the colleague.
/// Nobody has said anything about the question, and the dates in it are nowhere else.
#[test]
fn moving_a_chain_does_not_end_a_question_about_one_of_its_tasks() {
    let (mut run, ids) = at_rest();
    run.offline = true;
    run.submit(Edit::SetSchedule(run.id(&ids.paint), planned(12)));
    run.sim.outside().set_dates(&ids.paint, days(24)).unwrap();
    go_online(&mut run);
    run.pass(60);
    assert_eq!(run.attention().len(), 1);
    let calendar = run.view().catalog().unwrap().calendar.clone();
    let edits = [&ids.sand, &ids.paint].map(|id| {
        let task = run.task(id).unwrap();
        Edit::SetSchedule(task.id, calendar.move_by(task.schedule, 1))
    });
    run.try_submit_all(edits.to_vec()).unwrap();
    run.pass(600);
    assert_eq!(start_of(&run, &ids.paint), date(2026, 3, 25));
    assert_eq!(run.attention().len(), 1, "the user has not answered");
}

/// There is a question about one edit while the user makes another one, which arrives.
fn question_and_another_edit(
    first: impl Fn(&Run) -> Edit,
    theirs: TaskChange,
    second: impl Fn(&Run) -> Edit,
) -> Run {
    let (mut run, ids) = at_rest();
    run.offline = true;
    let edit = first(&run);
    run.submit(edit);
    let theirs = Request::UpdateTask { id: ids.sand.clone(), change: theirs };
    run.sim.outside().request(&theirs).unwrap();
    go_online(&mut run);
    run.pass(60);
    assert_eq!(run.attention().len(), 1);
    let edit = second(&run);
    run.submit(edit);
    run.pass(120);
    assert_eq!(run.pending(), 0);
    run
}

fn titled(run: &Run, title: &str) -> model::TaskId {
    let tasks = run.sim.world().tasks().into_iter();
    let mut found = tasks.filter(|task| task.title.as_deref() == Some(title));
    run.id(&found.next().unwrap().id)
}

/// Works today, but no other test notices if any edit of the task ends the question.
#[test]
fn another_field_does_not_end_a_question() {
    let (_, ids) = at_rest();
    let sand = ids.sand;
    let theirs = TaskChange { title: Some("Theirs".into()), ..TaskChange::default() };
    let run = question_and_another_edit(
        |run| Edit::SetTitle(run.id(&sand), "Mine".into()),
        theirs,
        |run| Edit::SetImportance(titled(run, "Theirs"), Importance::High),
    );
    assert_eq!(run.attention().len(), 1, "nobody has answered it");
}

/// Works today, but no other test notices if not.
#[test]
fn a_question_about_a_long_text_stays_when_a_newer_text_arrives() {
    let (_, ids) = at_rest();
    let sand = ids.sand;
    let theirs = TaskChange { description: Some("Theirs".into()), ..TaskChange::default() };
    let run = question_and_another_edit(
        |run| Edit::SetDescription(run.id(&sand), "Mine".into()),
        theirs,
        |run| Edit::SetDescription(run.id(&sand), "Something else".into()),
    );
    assert_eq!(run.attention().len(), 1, "the text is nowhere else");

    let remark = |run: &Run, text: &str| {
        let view = run.view();
        let catalog = view.catalog().unwrap();
        let mut fields = catalog.fields.keys().copied();
        let field =
            fields.find(|id| view.remote_field(*id).unwrap().as_ref() == Some(&ids.remarks));
        Edit::SetField(run.id(&sand), field.unwrap(), Some(FieldValue::Text(text.into())))
    };
    let custom_fields = vec![CustomFieldChange::text(ids.remarks.clone(), "Theirs")];
    let theirs = TaskChange { custom_fields, ..TaskChange::default() };
    let run = question_and_another_edit(
        |run| remark(run, "Mine"),
        theirs,
        |run| remark(run, "Something else"),
    );
    assert_eq!(run.attention().len(), 1, "the text is nowhere else");
}

/// Two questions about the title. The answer to the first one says nothing about the second one.
/// Works today, but no other test notices if not.
#[test]
fn the_answer_to_an_older_question_does_not_end_a_newer_one() {
    let (mut run, ids) = at_rest();
    let sand = run.id(&ids.sand);
    for (mine, theirs) in [("Mine", "Theirs"), ("Mine again", "Theirs again")] {
        run.offline = true;
        run.submit(Edit::SetTitle(sand, mine.into()));
        run.sim.outside().set_title(&ids.sand, theirs).unwrap();
        go_online(&mut run);
        run.pass(120);
    }
    let first = run.attention().iter().map(|item| item.id).min().unwrap();
    assert_eq!(run.attention().len(), 2);
    run.resolve(first, Resolution::UseMine);
    run.pass(120);
    assert_eq!(run.sim.world().task(&ids.sand).unwrap().title.unwrap(), "Mine");
    assert_eq!(run.attention().len(), 1, "nobody has answered the newer one");
}

/// The first title is in a question. The user types another one, it arrives, and the user takes it
/// back.
#[test]
fn undoing_the_answer_to_a_question() {
    let (mut run, ids) = at_rest();
    let sand = run.id(&ids.sand);
    run.offline = true;
    let first = run.submit(Edit::SetTitle(sand, "Mine".into()));
    run.sim.outside().set_title(&ids.sand, "Theirs").unwrap();
    go_online(&mut run);
    run.pass(60);
    let second = run.submit(Edit::SetTitle(sand, "Second".into()));
    run.pass(60);
    assert_eq!(run.attention(), []);
    assert!(run.undo(second.undo));
    run.pass(120);
    let title = |run: &Run| run.sim.world().task(&ids.sand).unwrap().title.unwrap();
    assert_eq!(title(&run), "Theirs");
    run.undo(first.undo);
    run.pass(120);
    assert_eq!(title(&run), "Theirs");
}

/// A chain comes to rest where the user put it, or the user is asked, also if the application ends
/// in between. Wrike moves the chain `delay` seconds late.
#[test]
fn a_chain_ends_where_the_user_put_it_or_the_user_is_asked() {
    let cases = [(0, 0), (0, 1), (0, 2), (1, 0), (1, 1), (1, 2), (2, 3), (4, 4), (4, 9), (12, 0)];
    for (delay, crash) in cases {
        let (mut run, ids) = at_rest();
        let chain = chain(&mut run, &ids, 8);
        run.sim.quirks().cascade_delay = Duration::from_secs(delay);
        let wanted = move_chain(&mut run, &chain, 3);
        if crash > 0 {
            run.pass(crash);
            run.crash();
        }
        run.pass(3600);
        assert_eq!(run.pending(), 0);
        let asked: Vec<_> = run.attention().iter().filter_map(|item| item.task).collect();
        for (id, wanted) in chain.iter().zip(wanted) {
            let is_right = start_of(&run, id) == wanted;
            assert!(is_right || asked.contains(&run.id(id)), "{id:?}, {delay} s, crash at {crash}");
            assert!(
                delay > 2 || is_right,
                "asked without need: {id:?}, {delay} s, crash at {crash}"
            );
        }
    }
}

/// 300 tasks hang on the first one, and each look takes three seconds.
#[test]
fn a_task_with_300_tasks_after_it_moves_after_few_looks() {
    let (mut run, ids) = at_rest();
    let chain = chain(&mut run, &ids, 300);
    run.sim.quirks().answer_time = Duration::from_secs(3);
    let calendar = run.view().catalog().unwrap().calendar.clone();
    let task = run.task(&chain[0]).unwrap();
    let to = calendar.move_by(task.schedule, 3);
    run.submit(Edit::SetSchedule(task.id, to));
    run.pass(600);
    assert_eq!(run.pending(), 0);
    assert!(run.sent.iter().any(|sent| changes(&sent.request, &chain[0])));
    assert!(count(&run, is_read) <= 6, "{} looks", count(&run, is_read));
}

/// The user gives a task dates and puts it behind another one in the same action. The link leaves
/// `wait` seconds after the dates, because Wrike asked to slow down. Wrike moves the task because of
/// the link, and its answers show that `delay` seconds later. It does not say when a link arrived.
#[test]
fn dates_that_a_new_link_moves_are_not_lost_silently_when_reads_lag_behind() {
    let mut lost = Vec::new();
    for wait in [0, 20, 50] {
        for delay in [1, 4, 8] {
            let (mut run, ids) = at_rest();
            let mut create = |name: &str, from: i8| {
                let id = run.sim.outside().create_task(&ids.dinghy, name).unwrap();
                run.sim.outside().set_dates(&id, days(from)).unwrap();
                id
            };
            let (first, second) = (create("First", 9), create("Second", 4));
            run.sim.quirks().link_moves_successor = true;
            run.pass(300);
            run.sim.quirks().read_delay = Duration::from_secs(delay);
            run.sim.quirks().list_delay = Duration::from_secs(delay);
            let (predecessor, successor) = (run.id(&first), run.id(&second));
            let kind = LinkKind::FinishToStart;
            let is_first = Cell::new(wait > 0);
            run.disturb = Some(Box::new(move |request| {
                let is_link = matches!(request, Request::CreateDependency { .. });
                let wait = Duration::from_secs(wait);
                (is_link && is_first.replace(false))
                    .then_some(Fault::TooManyRequests { retry_after: Some(wait) })
            }));
            run.try_submit_all(vec![
                Edit::SetSchedule(successor, planned(5)),
                Edit::AddLink { predecessor, successor, kind, lag: 0 },
            ])
            .unwrap();
            run.pass(900);
            let (start, asked) = (start_of(&run, &second), run.attention().len());
            if start != date(2026, 3, 5) && asked == 0 {
                lost.push((wait, delay));
            }
        }
    }
    assert_eq!(lost, [], "the dates are others and nobody was told");
}

/// The user gives a task another title and takes that back two seconds later. Reads still show the
/// old title then, with the time of a change by a colleague in the same second as the first write.
#[test]
fn a_change_that_is_taken_back_at_once_is_not_lost_when_reads_lag_behind() {
    let (mut run, ids) = at_rest();
    let there = |run: &Run| run.sim.world().task(&ids.sand).unwrap().title.unwrap();
    let (sand, before) = (run.id(&ids.sand), there(&run));
    run.sim.quirks().read_delay = Duration::from_secs(2);
    let colleague =
        TaskChange { importance: Some(api::wire::Importance::High), ..TaskChange::default() };
    run.sim
        .outside()
        .request(&Request::UpdateTask { id: ids.sand.clone(), change: colleague })
        .unwrap();
    let receipt = run.submit(Edit::SetTitle(sand, "Of the user".into()));
    run.pass(2);
    assert_eq!(there(&run), "Of the user");
    run.undo(receipt.undo);
    run.pass(60);
    assert_eq!(there(&run), before);
    assert_eq!(run.attention(), []);
}

/// Forty tasks in a row, each moved by itself while there was no network.
#[test]
fn many_moves_of_one_chain_need_few_requests() {
    let (mut run, ids) = at_rest();
    let chain = chain(&mut run, &ids, 40);
    run.offline = true;
    let calendar = run.view().catalog().unwrap().calendar.clone();
    let mut wanted = Vec::new();
    for (at, id) in chain.iter().enumerate() {
        let task = run.task(id).unwrap();
        let to = calendar.move_by(task.schedule, 3 + at as i64 % 4);
        run.submit(Edit::SetSchedule(task.id, to));
        let Schedule::Planned { start, .. } = to else { panic!("{to:?}") };
        wanted.push(start.date());
    }
    run.sent.clear();
    go_online(&mut run);
    run.pass_until(1800, |run| run.pending() == 0);
    assert!(run.sent.len() <= 120, "{} requests", run.sent.len());
    run.pass(600);
    let there: Vec<Date> = chain.iter().map(|id| start_of(&run, id)).collect();
    assert_eq!(there, wanted);
    assert_eq!(run.attention(), []);
}

/// A colleague takes a subtask out of its parent, which stays. That is a change like any other.
/// Works today, but no other test notices if not.
#[test]
fn deleting_a_task_that_a_colleague_took_out_of_its_parent_asks() {
    let (mut run, ids) = at_rest();
    let update = |change| Request::UpdateTask { id: ids.buy_paint.clone(), change };
    let change = TaskChange { add_parents: vec![ids.ideas.clone()], ..TaskChange::default() };
    run.sim.outside().request(&update(change)).unwrap();
    run.pass(300);
    run.offline = true;
    run.submit(Edit::DeleteTask(run.id(&ids.buy_paint)));
    let out = vec![ids.paint.clone()];
    let change = TaskChange { remove_super_tasks: out, ..TaskChange::default() };
    run.sim.outside().request(&update(change)).unwrap();
    go_online(&mut run);
    run.pass(300);
    let task = run.sim.world().task(&ids.buy_paint).unwrap();
    assert!(!task.scope.unwrap().is_deleted(), "a colleague wants to keep it");
    assert_eq!(run.attention().len(), 1, "the user is asked");
}

/// The user moves both linked tasks. Right after the first one arrived, a colleague moves it
/// somewhere else, and Wrike takes the second one along. The look that follows our move is so slow
/// that a list shows all that before it.
#[test]
fn what_a_colleague_moved_after_a_move_is_not_taken_for_its_effect() {
    let (mut run, ids) = at_rest();
    let edits = vec![
        Edit::SetSchedule(run.id(&ids.sand), planned(9)),
        Edit::SetSchedule(run.id(&ids.paint), planned(13)),
    ];
    let has_left = Cell::new(false);
    let is_first = Cell::new(true);
    let sand = ids.sand.clone();
    run.disturb = Some(Box::new(move |request| {
        has_left.set(has_left.get() || changes(request, &sand));
        let is_look = has_left.get() && is_read(request) && is_first.replace(false);
        is_look.then_some(Fault::Slow(Duration::from_secs(12)))
    }));
    run.try_submit_all(edits).unwrap();
    run.pass_until(60, |run| run.sent.iter().any(|sent| changes(&sent.request, &ids.sand)));
    run.pass(5);
    run.sim.outside().set_dates(&ids.sand, days(23)).unwrap();
    let theirs = start_of(&run, &ids.paint);
    run.step(Input::SyncNow);
    run.pass(600);
    assert_eq!(start_of(&run, &ids.paint), theirs, "replaced without a question");
    let asked: Vec<_> = run.attention().iter().filter_map(|item| item.task).collect();
    assert!(asked.contains(&run.id(&ids.paint)), "the user is asked");
}

/// The answer to the user's own edit is so slow that a list shows first what a colleague did after
/// it.
#[test]
fn what_a_colleague_did_before_a_slow_answer_came_is_not_taken_for_ours() {
    let (mut run, ids) = at_rest();
    let paint = ids.paint.clone();
    run.disturb = Some(Box::new(move |request| {
        changes(request, &paint).then_some(Fault::Slow(Duration::from_secs(31)))
    }));
    let edits = vec![
        Edit::SetSchedule(run.id(&ids.sand), planned(9)),
        Edit::SetSchedule(run.id(&ids.paint), planned(13)),
    ];
    run.try_submit_all(edits).unwrap();
    run.pass_until(60, |run| run.sent.iter().any(|sent| changes(&sent.request, &ids.paint)));
    run.pass(5);
    run.sim.outside().set_dates(&ids.sand, days(23)).unwrap();
    let theirs = start_of(&run, &ids.paint);
    run.step(Input::SyncNow);
    run.pass(600);
    assert_eq!(start_of(&run, &ids.paint), theirs, "replaced without a question");
    let asked: Vec<_> = run.attention().iter().filter_map(|item| item.task).collect();
    assert!(asked.contains(&run.id(&ids.paint)), "the user is asked");
}
