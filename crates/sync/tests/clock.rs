//! The clock of the computer is wrong, or somebody sets it.

#![allow(non_snake_case, clippy::allow_attributes, reason = "the names of capability tests")]

mod common;

use std::time::Duration;

use common::{Run, new_task};
use jiff::SignedDuration;
use jiff::civil::date;
use model::{Edit, Schedule};
use sim::{Entity, Fault, Sim};
use sync::Options;

#[test]
fn spaces_are_compared_although_the_clock_was_ahead() {
    let (sim, ids) = Sim::small();
    let mut run = Run::new(sim, Options::new(1));
    run.set_clock(SignedDuration::from_hours(48));
    run.crash();
    run.pass(2 * 3600);
    run.set_clock(SignedDuration::ZERO);
    run.sim.outside().unlink(&ids.sand_then_paint).unwrap();
    run.pass(24 * 3600);
    assert_eq!(run.differences(), Vec::<String>::new());
}

#[test]
fn an_erased_task_goes_although_the_clock_was_ahead() {
    let (mut run, ids) = Run::small();
    run.set_clock(SignedDuration::from_hours(48));
    run.view_folder(&ids.garden);
    run.sim.outside().erase_task(&ids.beans).unwrap();
    run.pass(120);
    run.set_clock(SignedDuration::ZERO);
    run.pass(24 * 3600);
    assert!(run.task(&ids.beans).is_none(), "still here a day later");
}

#[test]
fn an_edit_leaves_although_the_clock_was_ahead_before_the_restart() {
    let (mut run, ids) = Run::small();
    run.set_clock(SignedDuration::from_hours(48));
    for _ in 0..6 {
        run.sim.faults().next_write(Fault::RequestLost);
    }
    run.submit(Edit::SetTitle(run.id(&ids.sand), "Mine".into()));
    run.pass_until(1200, |run| run.edits()[0].next_at.is_some());
    run.clock_ahead = SignedDuration::ZERO;
    run.crash();
    run.pass(24 * 3600);
    assert_eq!(run.sim.world().task(&ids.sand).unwrap().title.unwrap(), "Mine");
}

/// It waited to be tried again when a later edit took its place, and the clock was set meanwhile.
#[test]
fn an_edit_that_an_undo_brings_back_leaves_although_the_clock_was_set_back() {
    let (mut run, ids) = Run::small();
    let sand = run.id(&ids.sand);
    for _ in 0..6 {
        run.sim.faults().next_write(Fault::RequestLost);
    }
    run.submit(Edit::SetTitle(sand, "First".into()));
    run.pass_until(1200, |run| run.edits()[0].next_at.is_some());
    let second = run.submit(Edit::SetTitle(sand, "Second".into()));
    run.set_clock(SignedDuration::from_hours(-33));
    assert!(run.undo(second.undo));
    run.pass(3600);
    assert_eq!(run.sim.world().task(&ids.sand).unwrap().title.unwrap(), "First");
    assert_eq!(run.pending(), 0);
}

#[test]
fn cap_offline_edits__no_duplicates_although_the_clock_jumped() {
    let (mut run, ids) = Run::small();
    run.sim.faults().next_write(Fault::AppliedLate(Duration::from_secs(50)));
    run.submit(new_task(&run, "Buy varnish", &ids.dinghy));
    run.pass_until(60, |run| run.edits()[0].state == store::IntentState::Uncertain);
    run.set_clock(SignedDuration::from_mins(5));
    run.pass(600);
    assert_eq!(run.sim.log().created(Entity::Task).len(), 1);
}

/// The user moves two linked tasks and deletes the second one. Its dates are looked after as long as
/// it can come back, but the history of the edits goes after a month.
#[test]
fn a_task_that_comes_back_after_a_month_does_not_stop_the_engine() {
    let (mut run, ids) = Run::small();
    run.pass(120);
    let (sand, paint) = (run.id(&ids.sand), run.id(&ids.paint));
    let day = |day| Schedule::Planned {
        start: date(2026, 3, day).at(9, 0, 0, 0),
        due: date(2026, 3, day).at(17, 0, 0, 0),
        duration: 480,
        work_on_weekends: false,
    };
    run.submit(Edit::SetSchedule(sand, day(10)));
    run.submit(Edit::SetSchedule(paint, day(12)));
    run.pass_until(30, |run| run.pending() == 0);
    run.submit(Edit::DeleteTask(paint));
    run.pass(60);
    let later = run.sim.now().checked_add(SignedDuration::from_hours(31 * 24)).unwrap();
    run.sim.advance_to(later);
    run.crash();
    run.pass(600);
    run.sim.outside().restore_task(&ids.paint).unwrap();
    run.pass(2 * 3600);
    run.submit(Edit::SetTitle(sand, "Sand the boat".into()));
    run.pass(60);
    assert_eq!(run.pending(), 0, "edits still leave");
    run.check();
}
