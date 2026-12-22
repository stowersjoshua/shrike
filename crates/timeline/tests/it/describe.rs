use model::{LinkKind, Schedule, TaskId};
use timeline::{
    Command, announce, bar_label, dates, describe_link, describe_task, duration, nudge, tooltip,
};

use crate::fixture::{TODAY, harbor_drone, link, milestone, plan, planned};

fn sample() -> timeline::Plan {
    let set = harbor_drone();
    plan(set.tasks, set.links)
}

#[test]
fn bars_are_described_in_words() {
    let plan = sample();
    let text = |id| describe_task(&plan, TaskId(id), TODAY);
    assert_eq!(text(4), "Sonar driver port, January 7 to 20, 10 days, In Progress, 2 dependents");
    assert_eq!(
        text(3),
        "Seal supplier selected, milestone, January 29, In Progress, waits for 1 task"
    );
    assert_eq!(text(7), "Write field notes, no dates, In Progress");
    assert_eq!(text(99), "");
}

#[test]
fn labels_name_the_people_or_the_milestone() {
    let plan = sample();
    let label = |id| bar_label(&plan, TaskId(id));
    assert_eq!([label(1), label(2)], ["Mara", "Theo +1"]);
    assert_eq!([label(3), label(6)], ["Seal supplier selected", ""]);
}

#[test]
fn dates_and_durations_are_short() {
    assert_eq!(dates(&planned((1, 14), (2, 3)), TODAY), "Jan 14 → Feb 3");
    assert_eq!(dates(&planned((1, 28), (1, 28)), TODAY), "Jan 28");
    assert_eq!(dates(&milestone(3, 1), TODAY), "Mar 1");
    assert_eq!(dates(&milestone(3, 1), jiff::civil::date(2026, 12, 1)), "Mar 1, 2027");
    assert_eq!(dates(&Schedule::UNSCHEDULED, TODAY), "No dates");
    let text = [480, 240, 5_280, 120, 0].map(duration);
    assert_eq!(text, ["1 day", "0.5 days", "11 days", "0.25 days", "0 days"]);
}

#[test]
fn links_are_described_with_their_lag() {
    let plan = sample();
    let text = |to, kind, lag| describe_link(&plan, &link(9, 1, to, kind, lag));
    assert_eq!(
        text(2, LinkKind::FinishToStart, 0),
        "“Finalize hull tolerances” to “Machine prototype frame”, finish to start"
    );
    assert_eq!(
        text(99, LinkKind::StartToStart, -2),
        "“Finalize hull tolerances” to “a task outside this view”, start to start, 2 days earlier"
    );
}

#[test]
fn a_start_that_wrike_will_hold_is_pointed_out() {
    let plan = sample();
    let warns = |days| {
        let moved = nudge(&plan, TaskId(2), Command::Move(days)).unwrap();
        let lines = tooltip(&plan, &moved, TODAY);
        assert_eq!(lines.iter().any(|l| l.contains("hold this start")), moved.holds_start);
        moved.holds_start
    };
    // It follows the task before it without a gap.
    assert!(warns(1));
    assert!(!warns(-1));
    // Nothing leads to this one, so there is nothing it could follow.
    assert!(!nudge(&plan, TaskId(4), Command::Move(1)).unwrap().holds_start);
}

#[test]
fn drags_show_dates_and_say_that_dependents_are_uncertain() {
    let plan = sample();
    let moved = nudge(&plan, TaskId(4), Command::Move(1)).unwrap();
    assert_eq!(
        tooltip(&plan, &moved, TODAY),
        ["Jan 8 → Jan 21 · 10 days", "1 calendar day later", "3 dependents may move"]
    );
    assert_eq!(
        announce(&plan, &moved, TODAY),
        "Sonar driver port, January 8 to 21, 3 dependents may move"
    );
    let chain = nudge(&plan, TaskId(1), Command::Chain(1)).unwrap();
    assert_eq!(
        announce(&plan, &chain, TODAY),
        "Finalize hull tolerances, January 5 to 11, 2 linked tasks moved"
    );
    let due = nudge(&plan, TaskId(1), Command::Due(-1)).unwrap();
    assert_eq!(
        tooltip(&plan, &due, TODAY),
        ["Jan 4 → Jan 7 · 4 days", "1 calendar day earlier", "1 dependent may move"]
    );
}
