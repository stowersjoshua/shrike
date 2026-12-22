//! What a drag, a key or a click changes, and what happens if somebody else is quicker.

use std::time::Duration;

use adw::prelude::*;
use demo::known::{fields, folders, people, statuses, tasks};
use demo::{Clock, DataSet, DemoBackend, Options};
use gtk::gdk;
use model::{Backend, Edit, FieldValue, Property, Scope, TaskId, ViewSettings};
use ui_kit::Position;

use crate::stage::{Stage, play, until, wait};

const HARBOR: Scope = Scope::Folder(folders::HARBOR_DRONE);
const ESTUARY: Scope = Scope::Folder(folders::ESTUARY_MAPPER);
const WEEKEND: &str = "Weekend survey at spring tide";

async fn open(scope: Scope) -> Stage {
    Stage::open(DemoBackend::new(), scope, (1200, 800)).await
}

async fn open_with_lanes(folder: model::FolderId, size: (i32, i32)) -> Stage {
    let demo = DemoBackend::new();
    let lanes = r#"{"lanes":"Assignees"}"#.to_owned();
    demo.save_local(format!("board/{}", folder.0), lanes).await.expect("a place for it");
    let stage = Stage::open(demo, Scope::Folder(folder), size).await;
    // Their columns have both names: "Ines Sato, Backlog, 1 task".
    let is_lane = |label: &str| label.matches(", ").count() == 2;
    until("the lanes are there", || stage.columns().iter().any(|(label, _)| is_lane(label))).await;
    stage.settle().await;
    stage
}

#[test]
fn a_card_in_the_lane_of_a_person_takes_it_from_that_person() {
    play("pointer::a_card_in_the_lane_of_a_person_takes_it_from_that_person", || async {
        let stage = open_with_lanes(folders::ESTUARY_MAPPER, (1200, 1000)).await;
        let from = stage.card("Drone pilots, Backlog", WEEKEND);
        stage.drag_card(from, stage.card("Boat crew, Backlog", "Load the van")).await;
        let now = stage.task(tasks::WEEKEND_WORK).assignees;
        assert_eq!(now, [people::INES, people::CREW_GROUP]);
    });
}

#[test]
fn the_keyboard_passes_a_task_that_is_in_two_lanes() {
    play("pointer::the_keyboard_passes_a_task_that_is_in_two_lanes", || async {
        let stage = open_with_lanes(folders::ESTUARY_MAPPER, (1200, 1000)).await;
        stage.view.focus();
        let mut seen = Vec::new();
        for _ in 0..12 {
            let cursor = stage.parts("card", "cursor");
            assert_eq!(cursor.len(), 1, "{cursor:?}");
            seen.extend(cursor);
            stage.key(gdk::Key::Down).await;
        }
        assert_eq!(seen.iter().filter(|title| *title == WEEKEND).count(), 2, "{seen:?}");
    });
}

#[test]
fn the_next_column_does_not_change_the_lane() {
    play("pointer::the_next_column_does_not_change_the_lane", || async {
        let stage = open_with_lanes(folders::HARBOR_DRONE, (1200, 800)).await;
        let trial = stage.task(tasks::HARBOR_TRIAL);
        let other = stage.context.data.tasks();
        let other = other.tasks.iter().find(|t| t.title == "Accessibility pass").expect("a task");
        stage.context.selection.set(vec![trial.id, other.id], Some(other.id));
        stage.run("move-card-right").await;
        for before in [&trial, other] {
            let now = stage.task(before.id);
            assert_eq!((now.status, &now.assignees), (statuses::READY, &before.assignees));
        }
    });
}

#[test]
fn up_and_down_leave_cards_of_other_columns_alone() {
    play("pointer::up_and_down_leave_cards_of_other_columns_alone", || async {
        let stage = open(HARBOR).await;
        let all = stage.context.data.tasks();
        let id = |title: &str| all.tasks.iter().find(|t| t.title == title).expect("a task").id;
        let (ready, backlog) = (id("Water-ingress test"), id("Draft hazard log"));
        stage.context.selection.set(vec![ready, backlog], Some(backlog));
        stage.run("move-card-up").await;
        assert_eq!(stage.task(ready).status, statuses::READY);
        assert_eq!(stage.context.edits.can_undo().as_deref(), Some("Moved within Backlog"));
        // With the pointer they do go there, and the message says where.
        stage.drag_card(stage.card("Backlog", "Draft hazard log"), (130.0, 60.0)).await;
        assert_eq!(stage.task(ready).status, statuses::BACKLOG);
        assert_eq!(stage.context.edits.can_undo().as_deref(), Some("Moved 2 tasks to Backlog"));
    });
}

#[test]
fn two_quick_steps_go_two_columns() {
    play("pointer::two_quick_steps_go_two_columns", || async {
        let stage = open(HARBOR).await;
        stage.context.options.update(|settings: &mut ViewSettings| {
            settings.group = Some(Property::Assignees);
        });
        stage.settle().await;
        stage.context.selection.select_only(tasks::HARBOR_TRIAL);
        let commands = stage.view.commands();
        let right = commands.iter().find(|command| command.id == "move-card-right");
        right.expect("a command").run();
        right.expect("a command").run();
        stage.settle().await;
        // From Ines past Mara.
        assert_eq!(stage.task(tasks::HARBOR_TRIAL).assignees, [people::RAVI]);
    });
}

#[test]
fn the_card_that_was_pressed_is_dragged_even_if_others_go() {
    play("pointer::the_card_that_was_pressed_is_dragged_even_if_others_go", || async {
        let stage = open(HARBOR).await;
        let from = stage.card("Backlog", "Accessibility pass");
        stage.press(from);
        // The card above leaves the column, so another one is where the pointer is.
        let edit = Edit::SetStatus(tasks::HARBOR_TRIAL, statuses::READY);
        stage.demo.colleague(people::MARA, &edit).expect("a possible change");
        stage.settle().await;
        stage.drag((300.0, 0.0));
        assert_eq!(stage.parts("dragged", ""), ["Accessibility pass"]);
        stage.view.set_visible(false);
        assert!(stage.parts("dragged", "").is_empty());
    });
}

#[test]
fn a_task_that_is_deleted_during_a_drag_does_not_stop_the_others() {
    play("pointer::a_task_that_is_deleted_during_a_drag_does_not_stop_the_others", || async {
        let stage = open(HARBOR).await;
        let all = stage.context.data.tasks();
        let id = |title: &str| all.tasks.iter().find(|t| t.title == title).expect("a task").id;
        let (first, second) = (id("Accessibility pass"), id("Draft hazard log"));
        let above = id("Seal supplier selected");
        stage.context.selection.set(vec![first, second], Some(first));
        let from = stage.card("Backlog", "Accessibility pass");
        let to = stage.card("Ready", "Seal supplier selected");
        stage.press(from);
        stage.drag((to.0 - from.0, to.1 - from.1 + 20.0));
        assert_eq!(stage.parts("dragged", "2 cards"), ["Accessibility pass"]);
        // One of the cards in the air, and the one it would go below.
        for gone in [first, above] {
            stage.demo.colleague(people::MARA, &Edit::DeleteTask(gone)).expect("possible");
        }
        stage.settle().await;
        assert_eq!(stage.parts("dragged", "1 card"), ["Draft hazard log"]);
        stage.release().await;
        assert_eq!(stage.task(second).status, statuses::READY);
        assert!(stage.parts("dragged", "").is_empty());

        let from = stage.card("Backlog", "Harbor trial dry run");
        stage.press(from);
        stage.drag((300.0, 0.0));
        let gone = Edit::DeleteTask(tasks::HARBOR_TRIAL);
        stage.demo.colleague(people::MARA, &gone).expect("possible");
        stage.settle().await;
        assert!(stage.parts("dragged", "").is_empty());
        stage.release().await;
    });
}

#[test]
fn a_drag_ends_when_something_else_gets_the_keyboard() {
    play("pointer::a_drag_ends_when_something_else_gets_the_keyboard", || async {
        let stage = open(HARBOR).await;
        let from = stage.card("Backlog", "Harbor trial dry run");
        stage.press(from);
        stage.drag((300.0, 0.0));
        assert_eq!(stage.parts("dragged", "").len(), 1);
        gtk::prelude::GtkWindowExt::set_focus(&stage.window, None::<&gtk::Widget>);
        stage.settle().await;
        assert!(stage.parts("dragged", "").is_empty());
        stage.release().await;
        assert_eq!(stage.task(tasks::HARBOR_TRIAL).status, statuses::BACKLOG);
    });
}

#[test]
fn a_heading_is_not_the_card_below_it() {
    play("pointer::a_heading_is_not_the_card_below_it", || async {
        let stage = open(ESTUARY).await;
        stage.scroll(300.0).await;
        stage.press((130.0, 30.0));
        assert_eq!(stage.context.selection.ids(), Vec::<TaskId>::new());
    });
}

#[test]
fn a_card_can_be_clicked_across_its_whole_width() {
    play("pointer::a_card_can_be_clicked_across_its_whole_width", || async {
        // Two columns share the window.
        let stage = open(Scope::Folder(folders::ERRANDS)).await;
        let (x, y) = stage.card("To Do", "Expenses for December");
        stage.press((x + 200.0, y));
        assert_eq!(stage.context.selection.len(), 1);
        stage.drag((60.0, 0.0));
        assert_eq!(stage.parts("dragged", ""), ["Expenses for December"]);
        stage.view.set_visible(false);
    });
}

#[test]
fn tab_stops_only_where_the_focus_can_be_seen() {
    play("pointer::tab_stops_only_where_the_focus_can_be_seen", || async {
        let stage = open(ESTUARY).await;
        let mut stops = std::collections::HashSet::new();
        for _ in 0..8 {
            stage.window.child_focus(gtk::DirectionType::TabForward);
            let focus = gtk::prelude::GtkWindowExt::focus(&stage.window).expect("a focus");
            assert!(focus.is::<gtk::Button>() || focus == stage.view.widget(), "{focus:?}");
            assert!(stops.insert(focus), "it goes no further");
        }
    });
}

#[test]
fn the_order_changes_only_if_it_has_to() {
    play("pointer::the_order_changes_only_if_it_has_to", || async {
        let stage = open(HARBOR).await;
        let mut all = stage.context.data.tasks().tasks.clone();
        all.sort_by(|a, b| b.rank.cmp(&a.rank));
        let titles: Vec<&str> = all.iter().map(|task| task.title.as_str()).collect();
        let at = |title: &str| titles.iter().position(|t| *t == title).expect("a task");
        assert!(at("Replay harness for logs") < at("Harbor trial dry run"));
        assert!(at("Harbor trial dry run") < at("Alarm acknowledgement flow"));
        // Between the two it is between already, for everybody.
        let rank = stage.task(tasks::HARBOR_TRIAL).rank;
        let to = stage.card("Ready", "Alarm acknowledgement flow");
        stage.drag_card(stage.card("Backlog", "Harbor trial dry run"), (to.0, to.1 - 10.0)).await;
        let now = stage.task(tasks::HARBOR_TRIAL);
        assert_eq!((now.status, now.rank), (statuses::READY, rank));
    });
}

#[test]
fn going_back_does_not_jump_to_the_first_card() {
    play("pointer::going_back_does_not_jump_to_the_first_card", || async {
        let stage = open(ESTUARY).await;
        stage.view.focus();
        stage.scroll(300.0).await;
        let far = (stage.view.position(), stage.in_view(0));
        stage.scroll(100.0).await;
        let near = (stage.view.position(), stage.in_view(0));
        for (position, cards) in [far, near] {
            stage.context.selection.clear();
            stage.show(HARBOR);
            stage.settle().await;
            stage.context.selection.clear();
            stage.show(ESTUARY);
            assert_ne!(position, Position::default());
            stage.view.restore(position);
            stage.settle().await;
            assert_eq!(stage.in_view(0), cards);
        }
    });
}

#[test]
fn headings_stay_above_their_columns_in_a_wide_window() {
    play("pointer::headings_stay_above_their_columns_in_a_wide_window", || async {
        let stage = open_with_lanes(folders::HARBOR_DRONE, (1200, 800)).await;
        // Two columns leave room to the right of them.
        stage.context.options.update(|settings: &mut ViewSettings| {
            settings.group = Some(Property::Importance);
        });
        stage.settle().await;
        let column = stage.left_edge("Ines Sato, Normal");
        assert!((stage.left_edge("Normal, ") - column).abs() < 1.0);
        let from = stage.card("Ines Sato, High", "Depth filter tuning");
        stage.drag_card(from, (column + 10.0, from.1)).await;
        assert_eq!(stage.context.edits.can_undo().as_deref(), Some("Moved to Normal"));
    });
}

/// As when the task pane opens: the board gets narrower, and a breakpoint takes a picture of it
/// before the layout is finished. The stage fails if GTK complains that it had to leave out cells.
#[test]
fn cards_stay_on_screen_when_the_board_gets_another_size() {
    play("pointer::cards_stay_on_screen_when_the_board_gets_another_size", || async {
        let stage = Stage::open(DemoBackend::new(), HARBOR, (1200, 700)).await;
        stage.window.set_child(gtk::Widget::NONE);
        let content = adw::BreakpointBin::builder()
            .width_request(100)
            .height_request(100)
            .child(&stage.meter)
            .build();
        content.add_breakpoint(ui_kit::max_width(&content, 1000.0));
        let split = adw::OverlaySplitView::builder()
            .sidebar_position(gtk::PackType::End)
            .min_sidebar_width(340.0)
            .show_sidebar(false)
            .sidebar(&gtk::Box::new(gtk::Orientation::Vertical, 0))
            .content(&content)
            .build();
        split.settings().set_gtk_enable_animations(false);
        stage.window.set_child(Some(&split));
        stage.settle().await;
        let before = stage.in_view(0);
        assert!(!before.is_empty());
        for shown in [true, false] {
            split.set_show_sidebar(shown);
            stage.settle().await;
            assert_eq!(content.current_breakpoint().is_some(), shown);
        }
        assert_eq!(stage.in_view(0), before);
    });
}

/// The board by the platforms, of which one task has several, and the title of that task. The
/// answers take a while, as they do on a busy computer.
async fn open_by_platform(latency: u64) -> (Stage, String) {
    let clock = Clock::fixed();
    let options = Options { latency: Duration::from_millis(latency), ..Options::default() };
    let demo = DemoBackend::with(DataSet::new(&clock), clock, options);
    let stage = Stage::open(demo, ESTUARY, (1800, 1200)).await;
    stage.context.options.update(|settings: &mut ViewSettings| {
        settings.group = Some(Property::Field(fields::PLATFORMS));
    });
    let task = stage.task(tasks::EVERY_FIELD);
    assert_eq!(platforms(&stage), ["Estuary Mapper", "Harbor Drone", "Bench rig"]);
    until("the columns are there", || {
        stage.columns().iter().any(|(label, cards)| {
            label.starts_with("Bench rig") && cards.iter().any(|card| card.label == task.title)
        })
    })
    .await;
    stage.settle().await;
    (stage, task.title)
}

fn platforms(stage: &Stage) -> Vec<String> {
    match stage.task(tasks::EVERY_FIELD).fields.get(&fields::PLATFORMS) {
        Some(FieldValue::Choices(choices)) => choices.clone(),
        other => panic!("not a list: {other:?}"),
    }
}

/// Without waiting for an answer.
fn drop_on(stage: &Stage, (title, from): (&str, &str), to: &str) {
    let (x, y) = stage.card(from, title);
    stage.press((x, y));
    stage.drag((stage.left_edge(to) + 60.0 - x, 0.0));
    stage.let_go();
}

#[test]
fn two_quick_drops_of_a_task_with_several_choices_both_count() {
    play("pointer::two_quick_drops_of_a_task_with_several_choices_both_count", || async {
        let (stage, title) = open_by_platform(150).await;
        drop_on(&stage, (&title, "Estuary Mapper"), "Tidepool Rover");
        drop_on(&stage, (&title, "Bench rig"), "Shore station");
        assert_eq!(platforms(&stage).len(), 3, "there is no answer yet");
        until("both are stored", || platforms(&stage).contains(&"Shore station".to_owned())).await;
        stage.settle().await;
        assert_eq!(platforms(&stage), ["Harbor Drone", "Tidepool Rover", "Shore station"]);
    });
}

#[test]
fn a_card_that_is_dropped_again_before_the_answer_has_only_the_last_choice() {
    let name = "pointer::a_card_that_is_dropped_again_before_the_answer_has_only_the_last_choice";
    play(name, || async {
        let (stage, title) = open_by_platform(150).await;
        drop_on(&stage, (&title, "Estuary Mapper"), "Tidepool Rover");
        drop_on(&stage, (&title, "Estuary Mapper"), "Shore station");
        until("both are stored", || platforms(&stage).contains(&"Shore station".to_owned())).await;
        stage.settle().await;
        assert_eq!(platforms(&stage), ["Harbor Drone", "Bench rig", "Shore station"]);
        // Much later, the list is again what is in the data and nothing else.
        wait(400).await;
        let list = FieldValue::Choices(vec!["Estuary Mapper".into(), "Bench rig".into()]);
        let edit = Edit::SetField(tasks::EVERY_FIELD, fields::PLATFORMS, Some(list));
        stage.demo.colleague(people::MARA, &edit).expect("a possible change");
        until("it is there", || platforms(&stage).len() == 2).await;
        stage.settle().await;
        drop_on(&stage, (&title, "Bench rig"), "Harbor Drone");
        until("it is stored", || platforms(&stage).contains(&"Harbor Drone".to_owned())).await;
        assert_eq!(platforms(&stage), ["Estuary Mapper", "Harbor Drone"]);
    });
}

#[test]
fn a_choice_that_a_colleague_adds_during_a_drag_stays() {
    play("pointer::a_choice_that_a_colleague_adds_during_a_drag_stays", || async {
        let (stage, title) = open_by_platform(0).await;
        let (x, y) = stage.card("Bench rig", &title);
        stage.press((x, y));
        stage.drag((stage.left_edge("Tidepool Rover") + 60.0 - x, 0.0));
        let list = ["Estuary Mapper", "Harbor Drone", "Bench rig", "Shore station"];
        let list = FieldValue::Choices(list.map(str::to_owned).to_vec());
        let edit = Edit::SetField(tasks::EVERY_FIELD, fields::PLATFORMS, Some(list));
        stage.demo.colleague(people::MARA, &edit).expect("a possible change");
        stage.settle().await;
        stage.release().await;
        assert_eq!(
            platforms(&stage),
            ["Estuary Mapper", "Harbor Drone", "Shore station", "Tidepool Rover"]
        );
    });
}

/// `cargo test --release -p ui-board --test board -- --ignored --nocapture`
#[test]
#[ignore = "measures time, which says something only in a release build"]
fn speed_of_dragging_5000_cards() {
    play("pointer::speed_of_dragging_5000_cards", || async {
        let clock = Clock::fixed();
        let data = DataSet::with_generated(&clock, 5000);
        let demo = DemoBackend::with(data, clock, Options::default());
        let stage = Stage::open(demo, Scope::Folder(folders::GENERATED), (1440, 900)).await;
        wait(1000).await;
        stage.run("select-all").await;
        let count = stage.context.selection.len();
        let from = (130.0, 100.0);
        let started = std::time::Instant::now();
        stage.press(from);
        stage.drag((20.0, 0.0));
        println!("measured: picking up {count} cards: {:.1} ms", spent(started));
        let started = std::time::Instant::now();
        for step in 0..100 {
            stage.drag((20.0 + f64::from(step), 0.0));
        }
        println!("measured: a movement: {:.2} ms", spent(started) / 100.0);
        stage.view.set_visible(false);
    });
}

fn spent(since: std::time::Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1e3
}
