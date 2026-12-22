//! The calendar in a real window, with the invented data.

#![expect(clippy::expect_used, clippy::panic, reason = "a test may stop at the first surprise")]
#![expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]

mod stage;

use demo::DemoBackend;
use demo::known::{folders, people, tasks};
use gtk::gdk::{Key, ModifierType};
use gtk::prelude::*;
use jiff::civil::date;
use model::{Backend, Edit, Schedule, Scope, StatusGroup, Task, WorkCalendar};
use serde_json::{Value, json};
use stage::{Stage, play, wait};

const HARBOR: Scope = Scope::Folder(folders::HARBOR_DRONE);
/// Has tasks with dates and others without.
const SENSORS: Scope = Scope::Folder(folders::SENSORS_BACKLOG);
const NONE: ModifierType = ModifierType::empty();

fn find(stage: &Stage, title: &str) -> Task {
    let all = stage.context.data.tasks();
    all.tasks.iter().find(|task| task.title == title).expect("a task").clone()
}

// ---- Saved views ----

/// As it is read again after a restart.
fn stored(arrangement: Option<Value>) -> Value {
    let text = arrangement.expect("it is known").to_string();
    serde_json::from_str(&text).expect("it is JSON")
}

fn list_is_open(stage: &Stage) -> bool {
    stage.list().is_mapped()
}

#[test]
fn cap_saved_views__persist_the_look_of_the_calendar() {
    play("cap_saved_views__persist_the_look_of_the_calendar", || async {
        let stage = Stage::open(DemoBackend::new(), SENSORS).await;
        let usual = stored(stage.view.arrangement());
        assert!(list_is_open(&stage));
        stage.run("calendar-week").await;
        stage.run("calendar-undated").await;
        let weeks = stored(stage.view.arrangement());
        assert_ne!(weeks, usual);

        // Which week is shown is not part of it.
        stage.run("calendar-forward").await;
        assert_eq!(stored(stage.view.arrangement()), weeks);

        stage.view.arrange(&usual);
        wait(100).await;
        assert!(list_is_open(&stage));
        assert_eq!(stage.view.position().x, 0.0, "months");
        assert_eq!(stored(stage.view.arrangement()), usual);
        for broken in [json!(null), json!({ "mode": "decade" }), json!([1])] {
            stage.view.arrange(&broken);
            assert_eq!(stored(stage.view.arrangement()), usual, "{broken}");
        }

        // It is also the look of the next start, like a choice of the user.
        stage.view.arrange(&weeks);
        wait(100).await;
        assert!(!list_is_open(&stage));
        stage.window.close();
        let again = Stage::open(stage.demo.clone(), SENSORS).await;
        assert_eq!(again.view.position().x, 1.0, "weeks");
    });
}

#[test]
fn cap_saved_views__persist_a_calendar_that_was_not_open_yet() {
    play("cap_saved_views__persist_a_calendar_that_was_not_open_yet", || async {
        let demo = DemoBackend::new();
        // What is remembered on this computer is something else.
        demo.save_local("calendar/mode".into(), "\"week\"".into()).await.expect("it is stored");
        let stage = Stage::prepare(demo, SENSORS);
        assert_eq!(stage.view.arrangement(), None, "nobody knows yet how it will look");
        let saved = json!({ "mode": "month", "undated": false });
        stage.view.arrange(&saved);
        stage.show().await;
        assert_eq!(stage.view.position().x, 0.0, "months");
        assert!(!list_is_open(&stage));
        assert_eq!(stored(stage.view.arrangement()), saved);
    });
}

// ---- The menu ----

#[test]
fn a_right_click_opens_the_menu_for_the_bar_or_the_selection() {
    play("a_right_click_opens_the_menu_for_the_bar_or_the_selection", || async {
        let stage = Stage::open(DemoBackend::new(), HARBOR).await;
        let (drift, test) = (find(&stage, "Shoreline drift model"), "Water-ingress test");
        let test = find(&stage, test);
        let (selection, grid) = (&stage.context.selection, stage.grid());
        let at = stage.middle("bar", &drift.title);

        selection.select_only(test.id);
        stage.right_click(&grid, at).await;
        assert_eq!(selection.ids(), [drift.id]);
        stage.menu().expect("a menu").popdown();
        wait(200).await;
        assert!(grid.has_focus(), "the keyboard is back on the grid");

        selection.set(vec![drift.id, test.id], Some(test.id));
        stage.right_click(&grid, at).await;
        assert_eq!(selection.ids().len(), 2, "it is about both");
        stage.menu().expect("a menu").popdown();
        wait(200).await;

        // An empty day has nothing to choose for.
        stage.right_click(&grid, stage.middle("day", "2026-12-29")).await;
        assert!(stage.menu().is_none());
    });
}

#[test]
fn the_menu_opens_by_key_at_a_bar_and_in_the_list() {
    play("the_menu_opens_by_key_at_a_bar_and_in_the_list", || async {
        let stage = Stage::open(DemoBackend::new(), SENSORS).await;
        let (grid, list) = (stage.grid(), stage.list());
        stage.key(&grid, Key::Menu, NONE).await;
        assert!(stage.menu().is_none(), "no task is chosen");

        stage.context.selection.select_only(tasks::SHORELINE_DRIFT);
        for (key, state) in [(Key::Menu, NONE), (Key::F10, ModifierType::SHIFT_MASK)] {
            stage.key(&grid, key, state).await;
            stage.menu().expect("a menu").popdown();
            wait(200).await;
        }
        // Also if the bar was scrolled away.
        stage.run("calendar-forward").await;
        stage.run("calendar-forward").await;
        stage.context.selection.select_only(tasks::SHORELINE_DRIFT);
        stage.key(&grid, Key::Menu, NONE).await;
        stage.menu().expect("a menu").popdown();
        wait(200).await;

        let undated = find(&stage, "Current meter on loan");
        stage.context.selection.select_only(undated.id);
        stage.view.focus();
        stage.key(&list, Key::F10, ModifierType::SHIFT_MASK).await;
        stage.menu().expect("a menu").popdown();
        wait(200).await;
        assert!(list.focus_child().is_some(), "the keyboard is back in the list");
    });
}

#[test]
fn entries_of_the_menu_change_all_selected_tasks() {
    play("entries_of_the_menu_change_all_selected_tasks", || async {
        let stage = Stage::open(DemoBackend::new(), HARBOR).await;
        // Every entry of the shared menu that is up to the view.
        let ids =
            ["open-task", "complete", "move-dates", "copy-tasks", "copy-links", "delete-tasks"];
        let enabled = |stage: &Stage| {
            let commands = stage.view.commands();
            ids.map(|id| commands.iter().any(|command| command.id == id && command.is_enabled()))
        };
        assert_eq!(enabled(&stage), [false; 6]);
        let two = ["Shoreline drift model", "Water-ingress test"].map(|title| find(&stage, title));
        let selected = two.each_ref().map(|task| task.id);
        stage.context.selection.set(selected.into(), Some(selected[0]));
        assert_eq!(enabled(&stage), [true; 6]);

        stage.run("complete").await;
        let catalog = stage.demo.catalog();
        for id in selected {
            let task = stage.context.data.task(id).expect("a task");
            assert_eq!(catalog.status_group(task.status), StatusGroup::Completed);
        }
        assert_eq!(enabled(&stage), [true, false, true, true, true, true], "both are done");
        stage.context.edits.undo();
        wait(100).await;
        stage.run("delete-tasks").await;
        assert!(selected.iter().all(|id| stage.context.data.task(*id).is_none()));
        stage.context.edits.undo();
        wait(100).await;

        stage.context.selection.set(vec![selected[1], selected[0]], Some(selected[1]));
        stage.run("copy-tasks").await;
        let clipboard = stage.grid().clipboard();
        let text = clipboard.read_text_future().await.expect("a text").expect("not empty");
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines[0], "Title\tStatus\tAssignees\tStart date\tDue date");
        assert!(lines[1].starts_with("Shoreline drift model\tIn Review\t"), "{text}");
        assert!(lines[1].ends_with("\tJan 14\tJan 28"), "{text}");
        assert!(lines[2].starts_with("Water-ingress test\t"), "{text}");
        stage.run("copy-links").await;
        let text = clipboard.read_text_future().await.expect("a text").expect("not empty");
        let link = two[0].permalink.as_ref().expect("an address");
        assert_eq!(text.lines().next(), Some(format!("Shoreline drift model {link}").as_str()));
    });
}

// ---- What Wrike accepts ----

#[test]
fn nothing_gets_dates_that_wrike_refuses_and_the_reason_is_shown() {
    play("nothing_gets_dates_that_wrike_refuses_and_the_reason_is_shown", || async {
        let stage = Stage::open(DemoBackend::new(), HARBOR).await;
        let plan = |first, last| WorkCalendar::default().plan(first, last, false);
        let (late, long) =
            (find(&stage, "Shoreline drift model"), find(&stage, "Accessibility pass"));
        let at_the_end = plan(date(2099, 12, 28), date(2099, 12, 30));
        // 750 weeks of five days would be 1,800,000 minutes.
        let longest = plan(date(2085, 8, 13), date(2099, 12, 24));
        let set = |id, to| stage.demo.colleague(people::MARA, &Edit::SetSchedule(id, to));
        set(late.id, at_the_end).expect("Wrike takes that");
        set(long.id, longest).expect("Wrike takes that");
        wait(200).await;
        let now = |task: &Task| stage.context.data.task(task.id).expect("a task").schedule;
        assert_eq!(now(&long).duration(), Some(3_749 * 480));
        let (grid, control) = (stage.grid(), ModifierType::CONTROL_MASK);
        let last_day = "December 31, 2099 is the last date that Wrike accepts";

        // By key: to the last day and no further.
        stage.context.selection.select_only(late.id);
        stage.run("go-to-task").await;
        stage.key(&grid, Key::Right, control).await;
        let there = plan(date(2099, 12, 29), date(2099, 12, 31));
        assert_eq!((now(&late), stage.reason()), (there, None));
        for key in [Key::Right, Key::Down] {
            stage.key(&grid, key, control).await;
            assert_eq!((now(&late), stage.reason().as_deref()), (there, Some(last_day)));
        }
        stage.key(&grid, Key::Left, control).await;
        assert_eq!((now(&late), stage.reason()), (at_the_end, None), "it can go back");

        // By the pointer, with the reason beside it before it is dropped.
        let from = stage.middle("bar", &late.title);
        let to = stage.middle("day", "2100-01-05");
        stage.hold(from, to).await;
        let held = stage.part("drag", "Moving").expect("a drag");
        assert_eq!(held.state, last_day);
        stage.drop_at(from, to).await;
        assert_eq!((now(&late), stage.reason().as_deref()), (at_the_end, Some(last_day)));

        // A new task on a day that is too late.
        stage.key(&grid, Key::Left, NONE).await;
        assert_eq!(stage.reason(), None);
        stage.double_click(to).await;
        assert_eq!(stage.reason().as_deref(), Some(last_day));

        // A task as long as possible cannot get longer, but earlier.
        stage.context.selection.select_only(long.id);
        stage.key(&grid, Key::Right, control | ModifierType::SHIFT_MASK).await;
        let reason = stage.reason().expect("a reason");
        assert_eq!(reason, "3,749 working days are the longest duration that Wrike accepts");
        assert_eq!(now(&long), longest);
        stage.key(&grid, Key::Left, control | ModifierType::SHIFT_MASK).await;
        assert_eq!(now(&long).duration(), Some(3_748 * 480));
        assert_ne!(now(&late), Schedule::UNSCHEDULED);
    });
}
