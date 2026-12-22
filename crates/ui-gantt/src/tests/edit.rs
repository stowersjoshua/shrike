//! Changes with the pointer and with keys, from the first event to the stored plan.

use adw::prelude::*;
use demo::known::{people, tasks};
use gtk::gdk::{Key, ModifierType};
use jiff::civil::date;
use model::{Edit, LinkId, LinkKind, Schedule, TaskId};

use super::stage::{Stage, on_stage};
use crate::canvas::Layer;

const NONE: ModifierType = ModifierType::empty();
const CONTROL: ModifierType = ModifierType::CONTROL_MASK;
/// Mon Jan 11 to Thu Jan 21, with tasks that wait for it.
const TASK: TaskId = tasks::PROTOTYPE_FRAME;

pub fn schedules(stage: &Stage) -> Vec<(TaskId, Schedule)> {
    let chart = stage.gantt.chart.borrow();
    chart.plan.tasks().iter().map(|task| (task.id, task.schedule)).collect()
}

#[test]
fn cap_gantt_edit__move_sends_only_the_dragged_task_and_does_not_jump_back() {
    on_stage(|| {
        let stage = Stage::new();
        let before = schedules(&stage);
        let (x, y) = stage.bar(TASK);
        let from = stage.drawn_at(TASK);
        stage.press((x, y));
        stage.hover((x + 10.0, y));
        stage.hover((x + stage.day(), y));
        assert_eq!(stage.drawn_at(TASK), from + 1.0, "it follows the pointer");
        assert_eq!(schedules(&stage), before, "nothing is stored during the drag");
        stage.release((x + stage.day(), y));
        assert_eq!(stage.drawn_at(TASK), from + 1.0, "it waits there for the store");
        stage.until("the plan has it", |s| s.schedule(TASK).start() == Some(date(2027, 1, 12)));
        stage.rest();
        assert_eq!(stage.drawn_at(TASK), from + 1.0);
        assert!(stage.gantt.chart.borrow().held().is_none());
        let changed: Vec<TaskId> = schedules(&stage)
            .into_iter()
            .zip(before)
            .filter(|(now, before)| now != before)
            .map(|(now, _)| now.0)
            .collect();
        assert_eq!(changed, [TASK]);
    });
}

#[test]
fn cap_gantt_edit__server_dates_replace_what_was_drawn() {
    on_stage(|| {
        let stage = Stage::new();
        let (x, y) = stage.bar(TASK);
        stage.press((x, y));
        stage.hover((x + 3.0 * stage.day(), y));
        let waiting = {
            let chart = stage.gantt.chart.borrow();
            chart.preview().expect("a drag").may_move().to_vec()
        };
        let next = *waiting.first().expect("tasks that wait for it");
        stage.release((x + 3.0 * stage.day(), y));
        stage.rest();
        // Wrike's answer, which does not have to be what an estimate says.
        let answer = Schedule::Planned {
            start: date(2027, 2, 2).at(9, 0, 0, 0),
            due: date(2027, 2, 4).at(17, 0, 0, 0),
            duration: 3 * 480,
            work_on_weekends: false,
        };
        stage.backend.colleague(people::MARA, &Edit::SetSchedule(next, answer)).unwrap();
        stage.until("the answer is here", |s| s.schedule(next).start() == answer.start());
        let day = timeline::day_number(date(2027, 2, 2));
        stage.gantt.context.selection.select_only(next);
        stage.rest();
        assert_eq!(stage.drawn_at(next), f64::from(day));
    });
}

#[test]
fn cap_gantt_edit__cancel_changes_nothing() {
    on_stage(|| {
        let stage = Stage::new();
        let before = schedules(&stage);
        let (x, y) = stage.bar(TASK);
        stage.press((x, y));
        stage.hover((x + 90.0, y));
        assert!(stage.key(Key::Escape, NONE));
        assert!(stage.gantt.chart.borrow().preview().is_none());
        stage.release((x + 90.0, y));
        stage.rest();
        assert_eq!(schedules(&stage), before);
        assert_eq!(stage.gantt.context.edits.can_undo(), None);
    });
}

#[test]
fn a_refused_move_returns_to_the_stored_dates() {
    on_stage(|| {
        let stage = Stage::new();
        let from = stage.drawn_at(TASK);
        stage.backend.refuse_next("The task is locked");
        let (x, y) = stage.bar(TASK);
        stage.press((x, y));
        stage.hover((x + 40.0, y));
        stage.release((x + 40.0, y));
        stage.until("the preview is gone", |s| s.gantt.chart.borrow().held().is_none());
        stage.rest();
        let stored = stage.gantt.context.data.task(TASK).unwrap().schedule;
        assert_eq!(stage.schedule(TASK), stored);
        assert_eq!(stage.drawn_at(TASK), f64::from(timeline::day_number(stored.start().unwrap())));
        // It is refused after it was accepted, so the user still has the edit to decide about.
        assert!(stage.drawn_at(TASK) >= from);
    });
}

#[test]
fn cap_gantt_edit__keyboard_steps_are_one_edit() {
    on_stage(|| {
        let stage = Stage::new();
        let before = stage.schedule(TASK);
        stage.gantt.context.selection.select_only(TASK);
        for _ in 0..5 {
            assert!(stage.key(Key::Right, CONTROL));
        }
        assert_eq!(stage.schedule(TASK), before, "it waits for more keys");
        // Five working days after Monday is the next Monday.
        stage.until("it is stored", |s| s.schedule(TASK).start() == Some(date(2027, 1, 18)));
        stage.gantt.context.edits.undo();
        stage.until("one step goes back", |s| s.schedule(TASK) == before);
        assert_eq!(stage.gantt.context.edits.can_undo(), None);
    });
}

#[test]
fn cap_gantt_edit__keyboard_escape_forgets_the_steps() {
    on_stage(|| {
        let stage = Stage::new();
        let before = stage.schedule(TASK);
        stage.gantt.context.selection.select_only(TASK);
        assert!(stage.key(Key::Right, CONTROL));
        assert!(stage.key(Key::Right, CONTROL | ModifierType::SHIFT_MASK));
        // The first change was stored when another kind began.
        assert!(stage.key(Key::Escape, NONE));
        stage.rest();
        stage.wait(700);
        assert_eq!(stage.schedule(TASK).start(), Some(date(2027, 1, 12)));
        stage.gantt.context.edits.undo();
        stage.until("the move is undone", |s| s.schedule(TASK) == before);
    });
}

#[test]
fn a_chain_moves_only_when_that_is_confirmed() {
    on_stage(|| {
        let stage = Stage::new();
        let before = schedules(&stage);
        let gantt = &stage.gantt;
        gantt.context.selection.select_only(TASK);
        gantt.canvas.grab_focus();
        assert!(stage.key(Key::M, ModifierType::SHIFT_MASK));
        stage.rest();
        stage.wait(600);
        assert!(gantt.chart.borrow().held().is_some(), "the popover shows what would happen");
        assert_eq!(schedules(&stage), before);
        // Something else is chosen, so the question is over.
        gantt.context.selection.select_only(tasks::AIRFRAME);
        stage.rest();
        assert!(gantt.chart.borrow().held().is_none());
        assert_eq!(schedules(&stage), before);
        assert_eq!(gantt.context.edits.can_undo(), None);
    });
}

#[test]
fn a_drag_survives_a_change_by_somebody_else() {
    on_stage(|| {
        let stage = Stage::new();
        let (x, y) = stage.bar(TASK);
        let from = stage.drawn_at(TASK);
        stage.press((x, y));
        stage.hover((x + 2.0 * stage.day(), y));
        let title = "Renamed meanwhile".to_owned();
        let edit = Edit::SetTitle(tasks::AIRFRAME, title.clone());
        stage.backend.colleague(people::MARA, &edit).unwrap();
        stage.until("the name is here", |s| {
            s.gantt.chart.borrow().plan.task(tasks::AIRFRAME).is_some_and(|t| t.title == title)
        });
        assert_eq!(stage.drawn_at(TASK), from + 2.0, "the bar is still in the hand");
        stage.release((x + 2.0 * stage.day(), y));
        stage.until("the move is stored", |s| s.schedule(TASK).start() == Some(date(2027, 1, 13)));
    });
}

#[test]
fn a_drag_redraws_only_what_moves() {
    on_stage(|| {
        let stage = Stage::new();
        let (x, y) = stage.bar(TASK);
        stage.hover((x, y));
        stage.press((x, y));
        // The hovered row is no longer marked once the drag begins.
        stage.hover((x + 6.0, y));
        let layers = stage.redrawn(|| {
            for step in 1..=20 {
                stage.hover((x + f64::from(step) * 7.0, y));
            }
        });
        assert_eq!(layers, [Layer::Front]);
        assert!(stage.key(Key::Escape, NONE));
        stage.release((x, y));
    });
}

#[test]
fn cap_gantt_edit__cancel_works_while_a_modifier_is_held() {
    on_stage(|| {
        let stage = Stage::new();
        let before = schedules(&stage);
        let shift = ModifierType::SHIFT_MASK;
        let (x, y) = stage.bar(TASK);
        stage.press((x, y));
        stage.gantt.moved(x + 90.0, y, shift);
        assert!(stage.key(Key::Escape, shift), "Shift takes the chain along");
        stage.gantt.released(x + 90.0, y, shift);
        stage.rest();
        assert_eq!(schedules(&stage), before);

        // Letting go of Ctrl stores the steps, so Escape has to work before that.
        stage.gantt.context.selection.select_only(TASK);
        assert!(stage.key(Key::Right, CONTROL));
        assert!(stage.key(Key::Escape, CONTROL));
        stage.wait(700);
        assert_eq!(schedules(&stage), before);
        assert_eq!(stage.gantt.context.edits.can_undo(), None);
        // With nothing to cancel it is not a key of the chart.
        assert!(!stage.key(Key::Escape, shift));
    });
}

#[test]
fn a_step_back_answers_at_once_after_the_shortest_length() {
    on_stage(|| {
        let stage = Stage::new();
        let both = CONTROL | ModifierType::SHIFT_MASK;
        stage.gantt.context.selection.select_only(TASK);
        // Many more than it is long.
        for _ in 0..20 {
            stage.key(Key::Left, both);
        }
        stage.key(Key::Right, both);
        stage.until("it is stored", |s| s.schedule(TASK).due() == Some(date(2027, 1, 12)));
    });
}

/// The form for a link, as long as it is open.
pub fn link_form(stage: &Stage, link: LinkId) -> gtk::Popover {
    stage.gantt.edit_link(link, None);
    stage.rest();
    let last = stage.gantt.canvas.last_child();
    last.and_downcast().expect("the form is open")
}

pub fn named<W: IsA<gtk::Widget>>(root: &impl IsA<gtk::Widget>, name: &str) -> W {
    let mut open = vec![root.clone().upcast::<gtk::Widget>()];
    while let Some(widget) = open.pop() {
        if widget.widget_name() == name {
            return widget.downcast().expect("the kind of widget");
        }
        open.extend(std::iter::successors(widget.first_child(), |w| w.next_sibling()));
    }
    panic!("no {name}");
}

/// A link of the plan, with this lag.
pub fn link_with_lag(stage: &Stage, lag: i64) -> LinkId {
    let link = stage.gantt.chart.borrow().plan.links()[0];
    let edit = Edit::ChangeLink { link: link.id, kind: link.kind, lag };
    stage.backend.colleague(people::MARA, &edit).unwrap();
    stage.until("the lag is here", |s| lag_of(s, link.id) == lag);
    link.id
}

pub fn lag_of(stage: &Stage, link: LinkId) -> i64 {
    stage.gantt.chart.borrow().plan.link(link).expect("the link is in the plan").lag
}

fn kind_of(stage: &Stage, link: LinkId) -> LinkKind {
    stage.gantt.chart.borrow().plan.link(link).expect("the link is in the plan").kind
}

#[test]
fn looking_at_a_link_does_not_round_its_lag() {
    on_stage(|| {
        let stage = Stage::new();
        // An hour and a bit, which is no round part of a day.
        let link = link_with_lag(&stage, 100);
        link_form(&stage, link).popdown();
        stage.rest();
        assert_eq!(stage.gantt.context.edits.can_undo(), None);
        assert_eq!(lag_of(&stage, link), 100);

        let form = link_form(&stage, link);
        named::<gtk::CheckButton>(&form, "finish-to-finish").set_active(true);
        form.popdown();
        stage.until("the kind is stored", |s| kind_of(s, link) == LinkKind::FinishToFinish);
        assert_eq!(lag_of(&stage, link), 100, "only the kind was changed");
    });
}

#[test]
fn a_link_form_keeps_what_somebody_else_changed_meanwhile() {
    on_stage(|| {
        let stage = Stage::new();
        let link = link_with_lag(&stage, 480);
        let form = link_form(&stage, link);
        let kind = kind_of(&stage, link);
        let edit = Edit::ChangeLink { link, kind, lag: 3 * 480 };
        stage.backend.colleague(people::MARA, &edit).unwrap();
        stage.until("the new lag is here", |s| lag_of(s, link) == 3 * 480);
        named::<gtk::CheckButton>(&form, "finish-to-finish").set_active(true);
        form.popdown();
        stage.until("the kind is stored", |s| kind_of(s, link) == LinkKind::FinishToFinish);
        assert_eq!(lag_of(&stage, link), 3 * 480);

        // Nothing is sent for a link that is gone.
        let form = link_form(&stage, link);
        let before = stage.gantt.context.edits.can_undo();
        stage.backend.colleague(people::MARA, &Edit::RemoveLink(link)).unwrap();
        stage.until("it is gone", |s| s.gantt.chart.borrow().plan.link(link).is_none());
        named::<gtk::SpinButton>(&form, "link-lag").set_value(7.0);
        form.popdown();
        stage.rest();
        assert_eq!(stage.gantt.context.edits.can_undo(), before);
    });
}
