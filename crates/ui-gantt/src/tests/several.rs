//! Several selected bars, from the first event to the stored plan.

use adw::prelude::*;
use demo::known::{people, tasks};
use gtk::gdk::{Key, ModifierType};
use jiff::civil::date;
use model::{Edit, Schedule, TaskId};
use timeline::Role;

use super::edit::{lag_of, link_form, link_with_lag, named, schedules};
use super::stage::{Stage, on_stage};

const NONE: ModifierType = ModifierType::empty();
const CONTROL: ModifierType = ModifierType::CONTROL_MASK;
/// Mon Jan 11, Thu Jan 7 and a milestone on Fri Jan 29.
const CHOSEN: [TaskId; 3] = [tasks::PROTOTYPE_FRAME, tasks::SONAR_DRIVER, tasks::SEAL_SUPPLIER];

/// The demo with three selected tasks, of which one was dragged by two days and is still held.
fn dragging() -> (Stage, (f64, f64)) {
    let stage = Stage::new();
    stage.gantt.context.selection.set(CHOSEN.to_vec(), Some(CHOSEN[0]));
    stage.rest();
    let (x, y) = stage.bar(CHOSEN[0]);
    stage.press((x, y));
    let to = (x + 2.0 * stage.day(), y);
    stage.hover(to);
    (stage, to)
}

fn note(stage: &Stage) -> String {
    let parts = stage.gantt.parts();
    let note = parts.into_iter().find(|part| part.kind == "note");
    note.map(|note| format!("{}, {}", note.label, note.state)).unwrap_or_default()
}

fn starts(stage: &Stage) -> [Option<jiff::civil::Date>; 3] {
    CHOSEN.map(|task| {
        let schedule = stage.schedule(task);
        schedule.start().or(schedule.due())
    })
}

#[test]
fn cap_gantt_edit__several_bars_are_one_change_and_one_step_back() {
    on_stage(|| {
        let (stage, to) = dragging();
        let before = schedules(&stage);
        assert!(note(&stage).starts_with("3 tasks, 2 working days later"), "{}", note(&stage));
        let drawn = CHOSEN.map(|task| stage.drawn_at(task));
        stage.release(to);
        assert_eq!(CHOSEN.map(|task| stage.drawn_at(task)), drawn, "nothing jumps back");
        let moved = [date(2027, 1, 13), date(2027, 1, 11), date(2027, 2, 2)].map(Some);
        stage.until("the plan has all three", |s| starts(s) == moved);
        stage.rest();
        assert!(stage.gantt.chart.borrow().held().is_none());
        assert_eq!(stage.gantt.context.selection.ids(), CHOSEN, "they stay selected");
        let unchanged = schedules(&stage).into_iter().zip(&before).filter(|(a, b)| a == *b);
        assert_eq!(unchanged.count(), before.len() - 3, "estimates are not sent");
        stage.gantt.context.edits.undo();
        stage.until("one step goes back", |s| schedules(s) == before);
        assert_eq!(stage.gantt.context.edits.can_undo(), None);
    });
}

#[test]
fn cap_gantt_edit__several_bars_move_by_key_and_escape_forgets_it() {
    on_stage(|| {
        let stage = Stage::new();
        let before = schedules(&stage);
        // The cursor is on a task that was taken out of the selection, as Ctrl with a click does.
        stage.gantt.context.selection.set(CHOSEN.to_vec(), Some(tasks::DEPTH_FILTER));
        for _ in 0..3 {
            assert!(stage.key(Key::Right, CONTROL));
        }
        assert!(stage.key(Key::Left, CONTROL));
        assert!(note(&stage).starts_with("3 tasks, 2 working days later"), "{}", note(&stage));
        assert!(stage.key(Key::Escape, CONTROL));
        stage.wait(600);
        assert_eq!(schedules(&stage), before);

        assert!(stage.key(Key::Right, CONTROL));
        let moved = [date(2027, 1, 12), date(2027, 1, 8), date(2027, 2, 1)].map(Some);
        stage.until("the plan has all three", |s| starts(s) == moved);
        stage.gantt.context.edits.undo();
        stage.until("one step goes back", |s| schedules(s) == before);
    });
}

#[test]
fn cap_gantt_edit__several_bars_follow_a_colleague_during_the_drag() {
    on_stage(|| {
        let (stage, to) = dragging();
        // One of them is moved by somebody else, and another one is deleted.
        let answer = Schedule::Planned {
            start: date(2027, 2, 1).at(9, 0, 0, 0),
            due: date(2027, 2, 2).at(17, 0, 0, 0),
            duration: 2 * 480,
            work_on_weekends: false,
        };
        let edit = Edit::SetSchedule(CHOSEN[1], answer);
        stage.backend.colleague(people::MARA, &edit).unwrap();
        stage.backend.colleague(people::MARA, &Edit::DeleteTask(CHOSEN[2])).unwrap();
        stage.until("both changes are here", |s| {
            let chart = s.gantt.chart.borrow();
            chart.plan.task(CHOSEN[2]).is_none()
                && chart.plan.task(CHOSEN[1]).is_some_and(|t| t.schedule == answer)
        });
        assert!(note(&stage).starts_with("2 tasks, 2 working days later"), "{}", note(&stage));
        stage.release(to);
        stage.until("the move is stored", |s| {
            s.schedule(CHOSEN[1]).start() == Some(date(2027, 2, 3))
                && s.schedule(CHOSEN[0]).start() == Some(date(2027, 1, 13))
        });
    });
}

#[test]
fn cap_gantt_edit__several_bars_stay_together_when_wrike_refuses_one() {
    on_stage(|| {
        let (stage, to) = dragging();
        stage.backend.refuse_when(|edit| match edit {
            Edit::SetSchedule(task, _) if *task == CHOSEN[1] => Some("The task is locked".into()),
            _ => None,
        });
        stage.release(to);
        stage.until("it is refused", |s| {
            let task = s.gantt.context.data.task(CHOSEN[1]);
            task.is_some_and(|task| {
                !matches!(task.sync, model::SyncState::Synced | model::SyncState::Pending)
            })
        });
        stage.rest();
        // The others keep their new dates, and the refused one waits for a decision.
        assert_eq!(stage.schedule(CHOSEN[0]).start(), Some(date(2027, 1, 13)));
        assert_eq!(stage.schedule(CHOSEN[2]).due(), Some(date(2027, 2, 2)));
        let others = [CHOSEN[0], CHOSEN[2]].map(|task| stage.gantt.context.data.task(task));
        let synced = |task: &model::Task| task.sync == model::SyncState::Synced;
        assert!(others.iter().flatten().all(synced));
        // One step still takes back all of them.
        assert!(stage.gantt.context.edits.can_undo().is_some());
    });
}

#[test]
fn cap_gantt_edit__several_selected_stay_when_another_bar_is_dragged() {
    on_stage(|| {
        let stage = Stage::new();
        stage.gantt.context.selection.set(CHOSEN.to_vec(), Some(CHOSEN[0]));
        stage.rest();
        let (x, y) = stage.bar(tasks::SHORELINE_DRIFT);
        stage.press((x, y));
        stage.hover((x + stage.day(), y));
        {
            let chart = stage.gantt.chart.borrow();
            let own: Vec<_> = chart.preview().unwrap().own().map(|c| (c.task, c.role)).collect();
            assert_eq!(own, [(tasks::SHORELINE_DRIFT, Role::Dragged)]);
        }
        assert_eq!(stage.gantt.context.selection.ids(), CHOSEN);
        assert!(stage.key(Key::Escape, NONE));
        stage.release((x, y));
    });
}

#[test]
fn keys_stop_where_wrikes_dates_end_and_the_reason_stays() {
    on_stage(|| {
        let stage = Stage::new();
        let last = Schedule::Planned {
            start: date(2099, 12, 29).at(9, 0, 0, 0),
            due: date(2099, 12, 30).at(17, 0, 0, 0),
            duration: 2 * 480,
            work_on_weekends: false,
        };
        let task = CHOSEN[0];
        stage.backend.colleague(people::MARA, &Edit::SetSchedule(task, last)).unwrap();
        stage.until("the dates are here", |s| s.schedule(task) == last);
        stage.gantt.context.selection.select_only(task);
        for _ in 0..5 {
            stage.key(Key::Right, CONTROL);
        }
        let reason = "December 31, 2099 is the last date that Wrike accepts";
        assert!(note(&stage).contains(reason), "{}", note(&stage));
        stage.until("it is stored", |s| s.schedule(task).due() == Some(date(2099, 12, 31)));
        assert!(note(&stage).contains(reason), "the reason is still there");
        // The keys beyond the end did not count.
        stage.key(Key::Left, CONTROL);
        stage.until("it goes back at once", |s| s.schedule(task) == last);
    });
}

#[test]
fn a_part_of_a_day_can_be_typed_as_a_lag() {
    on_stage(|| {
        let stage = Stage::new();
        let link = link_with_lag(&stage, 720);
        let form = link_form(&stage, link);
        let lag = named::<gtk::SpinButton>(&form, "link-lag");
        assert_eq!(lag.text(), "1.5 d");
        lag.set_text("4h");
        lag.update();
        assert_eq!(lag.text(), "4 h");
        form.popdown();
        stage.until("the lag is stored", |s| lag_of(s, link) == 240);

        // What is not understood changes nothing, and stays to be corrected.
        let form = link_form(&stage, link);
        let lag = named::<gtk::SpinButton>(&form, "link-lag");
        let enter = || lag.delegate().and_downcast::<gtk::Text>().expect("a text").emit_activate();
        lag.set_text("soon");
        enter();
        assert_eq!((lag.text().as_str(), lag.has_css_class("error")), ("soon", true));
        assert!(form.is_visible(), "Enter must not close a form with a mistake");
        lag.spin(gtk::SpinType::StepForward, 1.0);
        assert_eq!((lag.text().as_str(), lag.has_css_class("error")), ("1.5 d", false));
        lag.set_text("soon");
        form.popdown();
        stage.rest();
        assert_eq!(lag_of(&stage, link), 240);
        assert!(note(&stage).contains("is not a time"), "{}", note(&stage));

        let form = link_form(&stage, link);
        let lag = named::<gtk::SpinButton>(&form, "link-lag");
        lag.set_text("-1d");
        lag.delegate().and_downcast::<gtk::Text>().expect("a text").emit_activate();
        assert!(!form.is_visible(), "Enter closes the form");
        stage.until("the lag is stored", |s| lag_of(s, link) == -480);
    });
}
