//! The clock of the computer is wrong, or somebody sets it.

#![allow(non_snake_case, clippy::allow_attributes, reason = "the names of capability tests")]

mod common;

use std::time::Duration;

use common::{Run, new_task};
use jiff::SignedDuration;
use model::Edit;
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
