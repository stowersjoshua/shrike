//! Wrike moves the tasks that follow a task with it. So an edit of a link and an edit of dates must
//! arrive in the order in which the user made them.

#![expect(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

mod common;

use std::time::Duration;

use api::{Id, Request};
use common::Run;
use jiff::civil::date;
use model::{Edit, Schedule};
use sim::Fault;
use sync::Input;

fn planned(from: i8, to: i8) -> Schedule {
    Schedule::Planned {
        start: date(2026, 3, from).at(9, 0, 0, 0),
        due: date(2026, 3, to).at(17, 0, 0, 0),
        duration: 480,
        work_on_weekends: false,
    }
}

fn start_of(run: &Run, id: &Id) -> jiff::civil::Date {
    run.sim.world().task(id).unwrap().dates.unwrap().start.unwrap().date()
}

/// The user takes a link away so that the later task stays where it is, then moves the first one.
#[test]
fn a_removed_link_no_longer_moves_the_other_task() {
    let (mut run, ids) = Run::small();
    let link = run.view().detail(run.id(&ids.sand)).unwrap().unwrap().links[0].0.id;
    run.offline = true;
    run.submit(Edit::RemoveLink(link));
    run.submit(Edit::SetSchedule(run.id(&ids.sand), planned(10, 12)));
    run.pass(5);
    run.offline = false;
    run.step(Input::Network(true));
    run.pass(120);
    assert_eq!(run.attention(), []);
    assert_eq!(start_of(&run, &ids.paint), date(2026, 3, 4), "nobody moved this task");
}

/// The same online, one second apart.
#[test]
fn a_removed_link_no_longer_moves_the_other_task_online() {
    let (mut run, ids) = Run::small();
    run.pass(120);
    let link = run.view().detail(run.id(&ids.sand)).unwrap().unwrap().links[0].0.id;
    run.submit(Edit::RemoveLink(link));
    run.submit(Edit::SetSchedule(run.id(&ids.sand), planned(10, 12)));
    run.pass(120);
    assert_eq!(start_of(&run, &ids.paint), date(2026, 3, 4), "nobody moved this task");
}

/// Online, with a slow answer about the link.
#[test]
fn a_removed_link_no_longer_moves_the_other_task_if_it_is_read_slowly() {
    let (mut run, ids) = Run::small();
    run.pass(120);
    let link = run.view().detail(run.id(&ids.sand)).unwrap().unwrap().links[0].0.id;
    run.disturb = Some(Box::new(|r| {
        matches!(r, Request::GetDependencies { .. }).then_some(Fault::Slow(Duration::from_secs(4)))
    }));
    run.submit(Edit::RemoveLink(link));
    run.pass(2);
    run.submit(Edit::SetSchedule(run.id(&ids.sand), planned(10, 12)));
    run.pass(120);
    assert_eq!(start_of(&run, &ids.paint), date(2026, 3, 4), "nobody moved this task");
}

/// The user moves a task and then says that another one, which already fits, follows it.
#[test]
fn a_new_link_does_not_overtake_the_move_before_it() {
    let (mut run, ids) = Run::small();
    let dates = api::request::Dates::span(date(2026, 3, 16), date(2026, 3, 17));
    run.sim.outside().set_dates(&ids.beans, dates).unwrap();
    run.pass(120);
    run.offline = true;
    run.submit(Edit::SetSchedule(run.id(&ids.sand), planned(10, 12)));
    run.submit(Edit::AddLink {
        predecessor: run.id(&ids.sand),
        successor: run.id(&ids.beans),
        kind: model::LinkKind::FinishToStart,
        lag: 0,
    });
    run.pass(5);
    run.offline = false;
    run.step(Input::Network(true));
    run.pass(120);
    assert_eq!(run.attention(), []);
    assert_eq!(start_of(&run, &ids.beans), date(2026, 3, 16), "nobody moved this task");
}
