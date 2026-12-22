//! The board in a real window, with the invented data.

#![expect(clippy::expect_used, reason = "a test may stop at the first surprise")]
#![expect(clippy::print_stdout, reason = "measurements are for whoever runs them")]

mod menu;
mod pointer;
mod stage;

use std::time::Instant;

use demo::known::{folders, people, statuses, tasks};
use demo::{Clock, DataSet, DemoBackend, Options, Sending};
use gtk::prelude::*;
use model::{Backend, Edit, Property, Scope, Sort, SyncState};
use stage::{Stage, play, wait};
use ui_kit::Position;

const SIZE: (i32, i32) = (1200, 800);
const HARBOR: Scope = Scope::Folder(folders::HARBOR_DRONE);

fn waiting_demo() -> DemoBackend {
    let clock = Clock::fixed();
    let options = Options { sending: Sending::OnRequest, ..Options::default() };
    DemoBackend::with(DataSet::new(&clock), clock, options)
}

#[expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]
mod criteria {
    use super::*;

    /// The scene `board-drop` does the same with a real pointer.
    #[test]
    fn cap_board__drag_moves_the_card_at_once_and_stores_the_edit() {
        play("criteria::cap_board__drag_moves_the_card_at_once_and_stores_the_edit", || async {
            let stage = Stage::open(waiting_demo(), HARBOR, SIZE).await;
            let id = tasks::SHORELINE_DRIFT;
            let title = stage.task(id).title;
            assert_eq!(stage.column_of(&title).as_deref(), Some("In Review, 1 task"));
            stage.context.selection.select_only(id);
            stage.run("move-card-right").await;
            // Nothing was sent yet.
            assert_eq!(stage.column_of(&title).as_deref(), Some("Blocked, 2 tasks"));
            let stored = stage.demo.detail(id).await.expect("a known task").task;
            assert_eq!((stored.status, stored.sync), (statuses::BLOCKED, SyncState::Pending));
            assert_eq!(stage.context.edits.can_undo().as_deref(), Some("Moved to Blocked"));
            stage.context.edits.undo();
            stage.settle().await;
            assert_eq!(stage.column_of(&title).as_deref(), Some("In Review, 1 task"));
        });
    }

    #[test]
    fn cap_board__rejected_card_returns_and_the_reason_is_shown() {
        play("criteria::cap_board__rejected_card_returns_and_the_reason_is_shown", || async {
            let demo = waiting_demo();
            demo.send_now();
            let stage = Stage::open(demo, HARBOR, SIZE).await;
            let id = tasks::SHORELINE_DRIFT;
            let title = stage.task(id).title;
            stage.context.selection.select_only(id);
            stage.run("move-card-right").await;
            assert_eq!(stage.column_of(&title).as_deref(), Some("Blocked, 2 tasks"));
            assert_eq!(stage.notice(), None);
            stage.demo.refuse_next("Only the owner may do this.");
            stage.demo.send_now();
            stage.settle().await;
            assert_eq!(stage.column_of(&title).as_deref(), Some("In Review, 1 task"));
            let notice = stage.notice().expect("a notice");
            assert!(notice.contains(&title) && notice.contains("Only the owner"), "{notice}");
        });
    }
}

#[test]
fn a_colleague_does_not_move_what_is_in_view() {
    play("a_colleague_does_not_move_what_is_in_view", || async {
        let scope = Scope::Folder(folders::ESTUARY_MAPPER);
        let stage = Stage::open(DemoBackend::new(), scope, SIZE).await;
        let scroll = stage.first_column_scroll();
        stage.scroll(400.0).await;
        let before = stage.in_view(0);
        assert!(before.len() > 5);
        // The card at the top of the column leaves it, far above of what is in view.
        let first = stage.context.data.tasks();
        let first = first.tasks.iter().find(|task| task.title == "Primer coat").expect("a card").id;
        let edit = Edit::SetStatus(first, statuses::READY);
        stage.demo.colleague(people::MARA, &edit).expect("a possible change");
        stage.settle().await;
        assert!(stage.task(first).status == statuses::READY);
        assert_eq!(stage.in_view(0), before);
        assert!(scroll.value() < 400.0);
    });
}

/// Keys must not change a card that nobody sees any more.
#[test]
fn a_completed_card_that_is_hidden_leaves_the_keyboard_to_the_next() {
    play("a_completed_card_that_is_hidden_leaves_the_keyboard_to_the_next", || async {
        let stage = Stage::open(DemoBackend::new(), HARBOR, SIZE).await;
        let selection = &stage.context.selection;
        let is_enabled = |id: &str| {
            let commands = stage.view.commands();
            commands.iter().find(|command| command.id == id).expect("a command").is_enabled()
        };
        stage.view.focus();
        stage.context.selection.select_only(tasks::HARBOR_TRIAL);
        stage.run("complete").await;
        // As in the table: the next one takes its place, but is not selected.
        assert_eq!(selection.ids(), []);
        let next = selection.cursor().expect("the next card");
        assert_eq!(stage.parts("card", "cursor"), [stage.task(next).title]);
        assert_eq!(stage.task(next).status, statuses::BACKLOG);
        stage.context.edits.undo();
        stage.settle().await;
        // Undo brings it back as it was.
        let trial = tasks::HARBOR_TRIAL;
        assert_eq!((selection.ids(), selection.cursor()), (vec![trial], Some(trial)));

        // Without another card in the column there is nothing for the keys.
        selection.select_only(tasks::SHORELINE_DRIFT);
        stage.settle().await;
        stage.run("complete").await;
        assert_eq!((selection.ids(), selection.cursor()), (vec![], None));
        assert!(!is_enabled("open-task") && !is_enabled("complete"));

        // One of several is gone, and the others stay selected.
        let ids = [tasks::HARBOR_TRIAL, next];
        selection.set(ids.into(), Some(next));
        stage.settle().await;
        let done = Edit::SetStatus(tasks::HARBOR_TRIAL, statuses::DONE);
        stage.demo.colleague(people::MARA, &done).expect("a possible change");
        stage.settle().await;
        assert_eq!((selection.ids(), selection.cursor()), (vec![next], Some(next)));
    });
}

/// The next press of the same key would otherwise move a card that nobody has looked at.
#[test]
fn a_card_that_was_moved_out_of_sight_leaves_no_cursor() {
    play("a_card_that_was_moved_out_of_sight_leaves_no_cursor", || async {
        let stage = Stage::open(DemoBackend::new(), HARBOR, SIZE).await;
        let selection = &stage.context.selection;
        stage.view.focus();
        let is_done = |stage: &Stage| stage.task(tasks::HARBOR_TRIAL).status == statuses::DONE;
        selection.select_only(tasks::HARBOR_TRIAL);
        for _ in 0..8 {
            if !is_done(&stage) {
                stage.run("move-card-right").await;
            }
        }
        assert!(is_done(&stage));
        assert_eq!((selection.ids(), selection.cursor()), (vec![], None));
        assert_eq!(stage.column_with_focus().as_deref(), Some("Done, 0 tasks"));
        let before: Vec<_> = stage.context.data.tasks().tasks.iter().map(|t| t.status).collect();
        stage.run("move-card-right").await;
        let after: Vec<_> = stage.context.data.tasks().tasks.iter().map(|t| t.status).collect();
        assert_eq!(before, after);
    });
}

/// A search may open a task that the board does not show.
#[test]
fn a_task_that_was_never_on_the_board_stays_selected() {
    play("a_task_that_was_never_on_the_board_stays_selected", || async {
        let stage = Stage::open(DemoBackend::new(), HARBOR, SIZE).await;
        let catalog = stage.context.data.catalog();
        let all = stage.context.data.tasks();
        let is_done = |task: &&model::Task| {
            catalog.status_group(task.status) == model::StatusGroup::Completed
        };
        let done = all.tasks.iter().find(is_done).expect("a completed task").id;
        stage.context.selection.select_only(done);
        let edit = Edit::SetStatus(tasks::HARBOR_TRIAL, statuses::READY);
        stage.demo.colleague(people::MARA, &edit).expect("a possible change");
        stage.settle().await;
        assert_eq!(stage.context.selection.cursor(), Some(done));
    });
}

/// A task opens beside the board, which has less room then.
#[test]
fn the_card_with_the_cursor_stays_in_view_when_the_board_gets_narrower() {
    let name = "the_card_with_the_cursor_stays_in_view_when_the_board_gets_narrower";
    play(name, || async {
        let stage = Stage::open(DemoBackend::new(), HARBOR, SIZE).await;
        stage.context.selection.select_only(tasks::SHORELINE_DRIFT);
        stage.settle().await;
        // From the middle of the card to the right end of the board.
        let room = || {
            let (middle, _) = stage.card("In Review", "Shoreline drift model");
            f64::from(stage.view.widget().width()) - middle
        };
        assert!((100.0..400.0).contains(&room()), "{}", room());
        stage.view.widget().set_margin_end(400);
        stage.settle().await;
        // A card is more than 200 pixels wide.
        assert!(room() >= 100.0, "{}", room());
    });
}

#[test]
fn sorted_cards_say_why_they_have_no_order() {
    play("sorted_cards_say_why_they_have_no_order", || async {
        let stage = Stage::open(DemoBackend::new(), HARBOR, SIZE).await;
        let sort = Sort::By { property: Property::Due, descending: false };
        stage.context.options.update(|settings| settings.sort = sort);
        let id = tasks::SHORELINE_DRIFT;
        stage.context.selection.select_only(id);
        let rank = stage.task(id).rank;
        stage.run("move-card-left").await;
        // The status changes, the order does not.
        assert_eq!(stage.task(id).status, statuses::IN_PROGRESS);
        stage.run("move-card-up").await;
        assert_eq!(stage.task(id).rank, rank);
        let reason = stage.refusal().expect("a reason");
        assert!(reason.starts_with("Sorted by due"), "{reason}");
    });
}

#[test]
fn going_back_returns_to_where_every_column_was() {
    play("going_back_returns_to_where_every_column_was", || async {
        let scope = Scope::Folder(folders::ESTUARY_MAPPER);
        let stage = Stage::open(DemoBackend::new(), scope, SIZE).await;
        stage.scroll(300.0).await;
        let before = stage.in_view(0);
        let position = stage.view.position();
        assert_ne!(position, Position::default());
        stage.show(HARBOR);
        stage.settle().await;
        assert_ne!(stage.in_view(0), before);
        stage.show(scope);
        stage.view.restore(position);
        stage.settle().await;
        assert_eq!(stage.in_view(0), before);
    });
}

/// `cargo test --release -p ui-board --test board -- --ignored --nocapture`
#[test]
#[ignore = "measures time, which says something only in a release build"]
fn speed_with_5000_tasks() {
    play("speed_with_5000_tasks", || async {
        let clock = Clock::fixed();
        let data = DataSet::with_generated(&clock, 5000);
        let demo = DemoBackend::with(data, clock, Options::default());
        let stage = Stage::prepare(demo, (1440, 900));
        // Fonts and styles are loaded by the first board that is shown.
        stage.show(HARBOR);
        wait(500).await;
        let memory = resident();
        let scope = Scope::Folder(folders::GENERATED);
        stage.view.set_visible(false);
        stage.context.data.set_scope(scope);
        stage.view.set_scope(scope);
        wait(1000).await;
        let tasks = stage.context.data.tasks().tasks.len();
        assert!(tasks >= 5000);
        stage.meter.take();
        // The data is there, so this is all that the board does before the first frame.
        let started = Instant::now();
        stage.view.set_visible(true);
        let spent = started.elapsed().as_secs_f64() * 1e3;
        println!("measured: arranging {tasks} tasks: {spent:.1} ms");
        wait(1500).await;
        let opening = stage.meter.take();
        let slowest = opening.last().expect("a frame");
        println!("measured: slowest frame while opening: {slowest:.1} ms");
        println!("measured: memory: {} MB", resident().saturating_sub(memory) / 1_000_000);
        // A colleague changes something: everything is arranged again.
        let some = stage.context.data.tasks().tasks[100].id;
        let edit = Edit::SetTitle(some, "Another title".into());
        stage.demo.colleague(people::MARA, &edit).expect("a possible change");
        wait(300).await;
        let update = stage.meter.take();
        println!("measured: slowest frame after a change: {:.1} ms", update.last().unwrap_or(&0.0));

        let scroll = stage.first_column_scroll();
        for step in 1..=200 {
            scroll.set_value(f64::from(step) * 90.0);
            wait(17).await;
        }
        let frames = stage.meter.take();
        let at = |part: f64| frames[(frames.len() as f64 * part) as usize];
        println!(
            "measured: {} frames while scrolling: median {:.2} ms, 95 % {:.2} ms, slowest {:.2} ms",
            frames.len(),
            at(0.5),
            at(0.95),
            at(0.999)
        );
    });
}

/// Bytes of memory in use by this process.
fn resident() -> u64 {
    let text = std::fs::read_to_string("/proc/self/statm").expect("Linux");
    let pages: u64 =
        text.split(' ').nth(1).and_then(|pages| pages.parse().ok()).expect("a number of pages");
    pages * 4096
}
