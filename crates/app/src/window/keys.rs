//! Keys that depend on where the focus is.

use super::*;
use crate::commands::{DETAIL, WINDOW};

impl Shell {
    /// The keys of the window's commands come before the widget with the focus. A letter would be
    /// taken out of what the user types, and do something in the middle of a word. So a letter
    /// waits until nothing with the focus has used it, like the keys of the views.
    pub(super) fn leave_letters_to_entries(&self, app: &adw::Application) {
        let controller = gtk::ShortcutController::new();
        for command in self.commands() {
            let (letters, others): (Vec<_>, Vec<_>) =
                command.keys.iter().copied().partition(|keys| keys.chars().count() == 1);
            if letters.is_empty() {
                continue;
            }
            let name = format!("{WINDOW}.{}", command.id);
            app.set_accels_for_action(&name, &others);
            for letter in letters {
                let trigger = gtk::ShortcutTrigger::parse_string(letter);
                controller
                    .add_shortcut(gtk::Shortcut::new(trigger, Some(gtk::NamedAction::new(&name))));
            }
        }
        self.outer.add_controller(controller);
    }

    pub(super) fn detail_commands(&self) {
        self.registry.install_for(DETAIL, self.detail.commands(), &self.detail.widget());
        self.detail.on_ready(Box::new(self.call(|s| s.registry.refresh())));
    }
}
