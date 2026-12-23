//! Wrong words in the entry that opens on a title.
#![expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]
#![expect(clippy::expect_used, reason = "helpers of tests may fail the test")]

#[expect(dead_code, reason = "the other tests use the rest")]
mod support;

use demo::known::folders;
use gtk::gdk;
use gtk::glib::translate::IntoGlib;
use gtk::prelude::*;
use support::{Stage, in_compositor, settle, visit, wait_until};
use ui_kit::{ViewKind, describe};

const TITLE: &str = "Shoreline drift model";

fn marked(entry: &gtk::Text) -> Vec<String> {
    let parts = describe::parts(entry).into_iter();
    parts.filter(|part| part.kind == "misspelled").map(|part| part.label).collect()
}

fn entry(stage: &Stage) -> gtk::Text {
    stage.named("cell-editor").and_downcast().expect("an open entry")
}

/// Opens the title, and writes this instead.
fn write(stage: &Stage, text: &str) -> gtk::Text {
    stage.cx.selection.select_only(stage.task(TITLE));
    settle();
    stage.run("edit-cell");
    let entry = entry(stage);
    entry.set_text(text);
    entry
}

/// As the key for menus does it.
fn open_menu(entry: &gtk::Text) -> gtk::PopoverMenu {
    let controllers = entry.observe_controllers();
    let took = (0..controllers.n_items())
        .filter_map(|at| controllers.item(at).and_downcast::<gtk::EventControllerKey>())
        .filter(|keys| keys.propagation_phase() == gtk::PropagationPhase::Capture)
        .any(|keys| {
            let key = gdk::Key::Menu.into_glib();
            keys.emit_by_name("key-pressed", &[&key, &0_u32, &gdk::ModifierType::empty()])
        });
    assert!(took, "the menu of the word");
    let menu = || {
        let mut found = None;
        visit(entry.upcast_ref(), &mut |widget| {
            let menu = widget.downcast_ref::<gtk::PopoverMenu>();
            found = menu.filter(|menu| menu.is_mapped()).cloned().or(found.take());
        });
        found
    };
    wait_until("the menu is open", || menu().is_some());
    settle();
    menu().expect("the menu")
}

#[test]
fn cap_spelling__corrected_in_a_cell_which_stays_open() {
    in_compositor("cap_spelling__corrected_in_a_cell_which_stays_open", || {
        let stage = Stage::folder(ViewKind::Table, folders::HARBOR_DRONE);
        let id = stage.task(TITLE);
        let entry = write(&stage, "Model of teh shore");
        wait_until("it is marked", || marked(&entry) == ["teh"]);
        entry.set_position(10);
        let menu = open_menu(&entry);
        assert_eq!(stage.cx.data.task(id).map(|task| task.title.clone()).as_deref(), Some(TITLE));
        menu.activate_action("spelling.correct", Some(&"the".to_variant())).expect("the action");
        menu.popdown();
        settle();
        assert_eq!(entry.text(), "Model of the shore");
        assert!(entry.is_mapped() && entry.is_focus(), "the entry is still open");
        entry.activate_action("text.undo", None).expect("the action");
        assert_eq!(entry.text(), "Model of teh shore", "one step");
        entry.activate_action("text.redo", None).expect("the action");
        entry.emit_activate();
        settle();
        assert!(stage.rows().contains(&"Model of the shore".to_owned()));
    });
}

#[test]
fn cap_spelling__marked_in_titles_but_not_in_other_values() {
    in_compositor("cap_spelling__marked_in_titles_but_not_in_other_values", || {
        let stage = Stage::folder(ViewKind::Table, folders::HARBOR_DRONE);
        stage.run("add-here");
        let title = entry(&stage);
        title.set_text("Recieve bouys");
        wait_until("they are marked", || marked(&title) == ["Recieve", "bouys"]);
    });
}
