//! The menu of a folder or star in the sidebar.

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use ui_kit::places;

use super::rows::RowWidgets;
use super::{Action, Inner, Target, target_of};
use crate::commands::{DELETE, NEW_FOLDER, RENAME};
use crate::local::Item;

impl Inner {
    /// A menu on a right click, a long press, the Menu key and Shift+F10.
    pub(super) fn connect_menu(self: &Rc<Self>) {
        let click = gtk::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
        let weak = Rc::downgrade(self);
        click.connect_pressed(move |gesture, _, x, y| {
            if weak.upgrade().is_some_and(|this| this.menu_at(x, y)) {
                gesture.set_state(gtk::EventSequenceState::Claimed);
            }
        });
        self.list.add_controller(click);
        let hold = gtk::GestureLongPress::builder().touch_only(true).build();
        let weak = Rc::downgrade(self);
        hold.connect_pressed(move |gesture, x, y| {
            if weak.upgrade().is_some_and(|this| this.menu_at(x, y)) {
                gesture.set_state(gtk::EventSequenceState::Claimed);
            }
        });
        self.list.add_controller(hold);
        let keys = gtk::ShortcutController::new();
        let weak = Rc::downgrade(self);
        let open = gtk::CallbackAction::new(move |_, _| {
            let opened = weak.upgrade().and_then(|this| {
                let row = this.focused_row()?;
                this.show_menu(&row, None)
            });
            if opened.is_some() { glib::Propagation::Stop } else { glib::Propagation::Proceed }
        });
        let trigger = gtk::ShortcutTrigger::parse_string("Menu|<Shift>F10");
        keys.add_shortcut(gtk::Shortcut::new(trigger, Some(open)));
        self.list.add_controller(keys);
    }

    fn menu_at(&self, x: f64, y: f64) -> bool {
        let row = self.list.pick(x, y, gtk::PickFlags::DEFAULT).and_then(|hit| {
            // The padding around a row belongs to the list's own widget for it.
            let rows = self.rows.borrow();
            let row = rows.iter().find(|row| {
                hit == row.root
                    || hit.is_ancestor(&row.root)
                    || (hit != self.list && row.root.is_ancestor(&hit))
            });
            row.cloned()
        });
        let at = gdk::Rectangle::new(x as i32, y as i32, 1, 1);
        row.and_then(|row| self.show_menu(&row, Some(at))).is_some()
    }

    /// `None` if the row has no menu, such as a heading.
    fn show_menu(&self, row: &RowWidgets, at: Option<gdk::Rectangle>) -> Option<()> {
        let node = row.node.borrow().clone()?;
        let Target::Item(item) = target_of(&node)? else { return None };
        let at = match at {
            Some(at) => at,
            None => {
                let below = gtk::graphene::Point::new(24.0, row.root.height() as f32);
                let below = row.root.compute_point(&self.list, &below)?;
                gdk::Rectangle::new(below.x() as i32, below.y() as i32, 1, 1)
            }
        };
        let popover = gtk::PopoverMenu::from_model(Some(&self.entries(item)));
        popover.set_has_arrow(false);
        popover.insert_action_group("place", Some(&self.actions(item)));
        ui_kit::pop_at(popover.upcast_ref(), &self.list, Some(at));
        Some(())
    }

    /// What the menu says, each entry with the key that does the same.
    fn entries(&self, item: Item) -> gio::Menu {
        let menu = gio::Menu::new();
        let add = |entries: &[(&str, &str, Option<&str>)]| {
            let section = gio::Menu::new();
            for (title, id, key) in entries {
                let entry = gio::MenuItem::new(Some(title), Some(&format!("place.{id}")));
                entry.set_attribute_value("accel", key.map(ToVariant::to_variant).as_ref());
                section.append_item(&entry);
            }
            menu.append_section(None, &section);
        };
        if let Item::Folder(id) = item {
            add(&[("New folder", "new-folder", Some(NEW_FOLDER))]);
            // Spaces can only be changed in Wrike.
            if !places::is_space(&self.catalog.borrow(), id) {
                add(&[("Rename…", "rename", Some(RENAME)), ("Delete", "delete", Some(DELETE))]);
            }
        }
        let star = if self.starred.borrow().contains(&item) { "Unstar" } else { "Star" };
        add(&[
            (star, "star", None),
            ("Open in Wrike", "open-in-wrike", None),
            ("Copy link", "copy-link", None),
        ]);
        menu
    }

    fn actions(&self, item: Item) -> gio::SimpleActionGroup {
        let actions = gio::SimpleActionGroup::new();
        for (id, action) in [
            ("new-folder", Action::NewFolder),
            ("rename", Action::Rename),
            ("delete", Action::Delete),
            ("star", Action::Star),
            ("open-in-wrike", Action::OpenInWrike),
            ("copy-link", Action::CopyLink),
        ] {
            let entry = gio::SimpleAction::new(id, None);
            let chosen = self.action.clone();
            entry.connect_activate(move |_, _| chosen.emit(&(item, action)));
            actions.add_action(&entry);
        }
        actions
    }
}
