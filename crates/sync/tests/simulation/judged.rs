//! The judge itself: what it has to notice.

use jiff::SignedDuration;
use model::Edit;
use sim::Sim;
use sync::{Input, Options};

use crate::common::Run;
use crate::record::Record;
use crate::scenario::Scenario;

/// The small world with one link between tasks, from `sand` to `paint`.
fn one_link() -> (Scenario, sim::SmallWorld) {
    let mut scenario = Scenario::linked(0);
    let (sim, ids) = Sim::small();
    scenario.run = Run::new(sim, Options::new(1));
    (scenario.lag, scenario.list_lag) = (0, 0);
    scenario.record = Some(Record::default());
    scenario.run.pass(120);
    for link in scenario.run.sim.world().dependencies() {
        if link.id != ids.sand_then_paint {
            scenario.run.sim.outside().unlink(&link.id).unwrap();
        }
    }
    scenario.run.pass(4000);
    (scenario, ids)
}

/// Both tasks are there for an hour that nobody sees, and in it a colleague links them and removes that
/// again. There is a question about the link. Then the user deletes the second task for a minute, and
/// the first one, and the link is made without an answer. The judge only counts from the last time
/// that one of the tasks came back.
#[test]
fn the_judge_sees_a_link_that_a_colleague_removed_before_the_last_undo() {
    let (mut scenario, ids) = one_link();
    let is_first = |link: &api::wire::Dependency| {
        link.predecessor_id.as_ref() == Some(&ids.sand)
            && link.successor_id.as_ref() == Some(&ids.paint)
    };
    let (sand, paint) = (scenario.run.id(&ids.sand), scenario.run.id(&ids.paint));
    let delete = |scenario: &mut Scenario, task| {
        let receipt = scenario.as_user(|own| own.run.submit(Edit::DeleteTask(task)));
        scenario.run.pass(60);
        scenario.undo_this(receipt.undo).unwrap();
    };
    delete(&mut scenario, sand);
    let is_live = |run: &Run| {
        run.edits().iter().any(|e| matches!(e.edit, Edit::RestoreTask(_)) && e.state.is_live())
    };
    while is_live(&scenario.run) {
        scenario.run.pass_for(SignedDuration::from_millis(50));
    }
    scenario.run.offline = true;
    scenario.run.pass(3600);
    let link = scenario.run.sim.outside().link(&ids.sand, &ids.paint).unwrap();
    scenario.run.sim.outside().unlink(&link).unwrap();
    scenario.run.offline = false;
    scenario.run.step(Input::Network(true));
    scenario.run.pass(600);
    assert_eq!(scenario.run.attention().len(), 1, "the question that nobody answers");
    for task in [paint, sand] {
        delete(&mut scenario, task);
        scenario.run.pass(180);
    }
    let is_made = scenario.run.sim.world().dependencies().iter().any(is_first);
    if !is_made {
        return; // The application asks, as it should.
    }
    // Or else the judge takes it for one that the user has drawn.
    scenario.as_user(|_| ());
    let judged = std::panic::AssertUnwindSafe(|| scenario.check_links());
    let judged = std::panic::catch_unwind(judged);
    assert!(judged.is_err(), "the link was made without an answer, and the judge is content");
}
