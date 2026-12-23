//! The menu on a task, the same in every view that uses it.

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

/// Entries of the menu on tasks: what they say, and the action they start. Those of a view, which
/// begin with `view.`, are commands that the view has to offer under these names; see
/// [`View::commands`](crate::View::commands). An action that is missing is shown as disabled.
const SECTIONS: [&[(&str, &str)]; 5] = [
    &[("Open", "view.open-task"), ("Complete", "view.complete")],
    &[
        ("Status…", "task.set-status"),
        ("Assignees…", "task.set-assignees"),
        ("Start date…", "task.set-start"),
        ("Due date…", "task.set-due"),
        ("Move the dates…", "view.move-dates"),
        ("Importance…", "task.set-importance"),
        ("Location…", "task.set-folders"),
        ("Move to new folder…", "task.move-to-new-folder"),
    ],
    &[("New subtask", "win.new-subtask"), ("Open in Wrike", "win.open-in-wrike")],
    &[("Copy", "view.copy-tasks"), ("Copy as links", "view.copy-links")],
    &[("Move to the recycle bin", "view.delete-tasks")],
];

/// The menu for the selected tasks, to be opened with [`pop_at`](crate::pop_at). `more` is what
/// only this view has, such as links, and comes before the last section.
pub fn task_menu(more: &[&[(&str, &str)]]) -> gtk::Popover {
    let menu = gio::Menu::new();
    let (last, first) = SECTIONS.split_last().unwrap_or((&SECTIONS[4], &[]));
    for entries in first.iter().chain(more).chain([last]) {
        let section = gio::Menu::new();
        for (title, action) in *entries {
            section.append(Some(title), Some(action));
        }
        menu.append_section(None, &section);
    }
    let popover = gtk::PopoverMenu::from_model(Some(&menu));
    popover.set_has_arrow(false);
    popover.upcast()
}

/// Calls `back` after the popover closed, to give the keyboard back to `view`, unless the focus
/// went on to something else on purpose, such as the picker that an entry of a menu opened.
pub fn focus_after(
    popover: &gtk::Popover,
    view: &impl IsA<gtk::Widget>,
    back: impl Fn() + 'static,
) {
    let (view, back) = (view.upcast_ref::<gtk::Widget>().downgrade(), Rc::new(back));
    popover.connect_closed(move |_| {
        let (view, back) = (view.clone(), back.clone());
        glib::idle_add_local_once(move || {
            let Some(view) = view.upgrade() else { return };
            let Some(root) = view.root() else { return };
            // A dialog that is still coming up has not taken the focus yet, and must keep it.
            let has_dialog = root
                .downcast_ref::<adw::ApplicationWindow>()
                .is_some_and(|window| window.visible_dialog().is_some());
            let is_elsewhere = has_dialog
                || root.focus().is_some_and(|focus| {
                    focus.is_mapped()
                        && (focus.ancestor(gtk::Popover::static_type()).is_some()
                            || focus.ancestor(adw::Dialog::static_type()).is_some()
                            || focus.is::<gtk::Text>())
                });
            if !is_elsewhere {
                back();
            }
        });
    });
}
