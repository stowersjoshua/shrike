//! The menu of a card, and what its entries do.

use demo::DemoBackend;
use demo::known::{folders, people, statuses, tasks};
use gtk::gdk::{self, Key, ModifierType};
use gtk::prelude::*;
use model::{Backend, Edit, Schedule, Scope, StatusGroup, Task};

use crate::stage::{Stage, play, until};

async fn open() -> Stage {
    let harbor = Scope::Folder(folders::HARBOR_DRONE);
    Stage::open(DemoBackend::new(), harbor, (1200, 800)).await
}

fn find(stage: &Stage, title: &str) -> Task {
    let all = stage.context.data.tasks();
    all.tasks.iter().find(|task| task.title == title).expect("a task").clone()
}

/// The menu that is open on the board.
fn menu(stage: &Stage) -> Option<gtk::PopoverMenu> {
    let mut child = stage.view.widget().first_child();
    while let Some(widget) = child {
        if let Ok(menu) = widget.clone().downcast::<gtk::PopoverMenu>() {
            return Some(menu).filter(WidgetExt::is_visible);
        }
        child = widget.next_sibling();
    }
    None
}

async fn close(stage: &Stage) {
    menu(stage).expect("a menu").popdown();
    until("the menu is closed", || menu(stage).is_none()).await;
    stage.settle().await;
}

#[test]
fn a_right_click_opens_the_menu_for_the_card_or_the_selection() {
    play("menu::a_right_click_opens_the_menu_for_the_card_or_the_selection", || async {
        let stage = open().await;
        let (log, test) = (find(&stage, "Draft hazard log"), find(&stage, "Water-ingress test"));
        let selection = &stage.context.selection;
        selection.set(vec![log.id, test.id], Some(test.id));
        stage.settle().await;
        let at = stage.card("Backlog", &log.title);
        stage.press_with(gdk::BUTTON_SECONDARY, at);
        assert_eq!((selection.ids().len(), selection.cursor()), (2, Some(log.id)));
        close(&stage).await;
        until("the keyboard is back on the board", || stage.view.widget().is_focus()).await;

        selection.select_only(test.id);
        stage.press_with(gdk::BUTTON_SECONDARY, at);
        assert_eq!(selection.ids(), [log.id]);
        close(&stage).await;

        // Between the cards there is nothing to choose for.
        stage.press_with(gdk::BUTTON_SECONDARY, (at.0, 795.0));
        assert!(menu(&stage).is_none());
    });
}

#[test]
fn the_menu_opens_by_keyboard() {
    play("menu::the_menu_opens_by_keyboard", || async {
        let stage = open().await;
        stage.view.focus();
        for (key, state) in
            [(Key::Menu, ModifierType::empty()), (Key::F10, ModifierType::SHIFT_MASK)]
        {
            stage.key_with(key, state).await;
            close(&stage).await;
        }
        stage.key_with(Key::F10, ModifierType::empty()).await;
        assert!(menu(&stage).is_none(), "F10 alone is the menu of the window");
    });
}

#[test]
fn entries_are_enabled_if_one_of_the_cards_would_change() {
    play("menu::entries_are_enabled_if_one_of_the_cards_would_change", || async {
        let stage = open().await;
        let is_enabled = |id: &str| {
            let commands = stage.view.commands();
            commands.iter().find(|command| command.id == id).expect("a command").is_enabled()
        };
        let (done, open) = (find(&stage, "Airframe").id, find(&stage, "Navigation").id);
        let completed = Edit::SetStatus(done, statuses::DONE);
        for edit in [completed, Edit::SetSchedule(done, Schedule::UNSCHEDULED)] {
            stage.demo.colleague(people::THEO, &edit).expect("allowed");
        }
        stage.settle().await;
        for id in ["complete", "move-dates"] {
            stage.context.selection.select_only(done);
            assert!(!is_enabled(id), "{id} would do nothing");
            stage.context.selection.set(vec![done, open], Some(done));
            assert!(is_enabled(id), "{id} for one of the two");
        }
        stage.context.selection.clear();
        for id in ["complete", "move-dates", "copy-tasks", "copy-links", "delete-tasks"] {
            assert!(!is_enabled(id), "{id} without a card");
        }
    });
}

#[test]
fn entries_of_the_menu_change_all_selected_cards() {
    play("menu::entries_of_the_menu_change_all_selected_cards", || async {
        let stage = open().await;
        let two = [find(&stage, "Draft hazard log"), find(&stage, "Water-ingress test")];
        let ids = two.each_ref().map(|task| task.id);
        stage.context.selection.set(ids.into(), Some(ids[0]));

        stage.run("complete").await;
        let catalog = stage.demo.catalog();
        for id in ids {
            let status = &catalog.statuses[&stage.task(id).status];
            assert_eq!(status.group, StatusGroup::Completed);
        }
        stage.context.edits.undo();
        stage.settle().await;
        assert_eq!(ids.map(|id| stage.task(id).status), two.each_ref().map(|task| task.status));

        stage.run("delete-tasks").await;
        assert!(ids.iter().all(|id| stage.context.data.task(*id).is_none()));
        stage.context.edits.undo();
        stage.settle().await;
        assert!(ids.iter().all(|id| stage.context.data.task(*id).is_some()));
    });
}

#[test]
fn copied_cards_are_rows_and_links_in_the_order_of_the_board() {
    play("menu::copied_cards_are_rows_and_links_in_the_order_of_the_board", || async {
        let stage = open().await;
        let (review, backlog) = (stage.task(tasks::SHORELINE_DRIFT), "Draft hazard log");
        let backlog = find(&stage, backlog);
        // Backlog is the first column.
        stage.context.selection.set(vec![review.id, backlog.id], Some(review.id));
        let clipboard = stage.view.widget().clipboard();
        stage.run("copy-tasks").await;
        let text = clipboard.read_text_future().await.expect("a text").expect("not empty");
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines[0], "Title\tStatus\tAssignees\tDue date\tImportance");
        assert!(lines[1].starts_with(&format!("{}\tBacklog\t", backlog.title)), "{text}");
        assert!(lines[2].starts_with(&format!("{}\tIn Review\t", review.title)), "{text}");
        assert_eq!(lines.len(), 3);

        stage.run("copy-links").await;
        let text = clipboard.read_text_future().await.expect("a text").expect("not empty");
        let link = review.permalink.expect("an address");
        assert_eq!(text.lines().nth(1), Some(format!("{} {link}", review.title).as_str()));
    });
}
