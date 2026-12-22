//! Keys that depend on where the focus is.

use super::*;
use crate::commands::{DETAIL, WINDOW};

pub(super) const QUIT: &str = "<Control>q";

impl Shell {
    /// Dialogs and popovers keep all keys for themselves, so that none works behind them. This one
    /// is meant for all of the program, so each of them gets it as soon as it has the focus.
    pub(super) fn quit_from_anywhere(&self) {
        let quit: Rc<dyn Fn()> = Rc::new(self.call(|s| {
            // As in `let_go`: a field saves what is in it when it loses the focus.
            GtkWindowExt::set_focus(&s.window, gtk::Widget::NONE);
            // With a dialog open, closing the window would close the dialog only.
            s.close_dialogs();
            s.window.close();
        }));
        self.window.connect_focus_widget_notify(move |window| {
            let mut widget = GtkWindowExt::focus(window);
            while let Some(at) = widget {
                if (at.is::<gtk::Popover>() || at.is::<adw::Dialog>()) && !has_quit(&at) {
                    at.add_controller(quit_controller(quit.clone()));
                }
                widget = at.parent();
            }
        });
    }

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

const QUIT_CONTROLLER: &str = "quit";

fn has_quit(widget: &gtk::Widget) -> bool {
    let controllers = widget.observe_controllers();
    (0..controllers.n_items())
        .filter_map(|at| controllers.item(at).and_downcast::<gtk::EventController>())
        .any(|controller| controller.name().as_deref() == Some(QUIT_CONTROLLER))
}

fn quit_controller(quit: Rc<dyn Fn()>) -> gtk::ShortcutController {
    let action = gtk::CallbackAction::new(move |_, _| {
        quit();
        glib::Propagation::Stop
    });
    let controller = gtk::ShortcutController::new();
    controller.set_name(Some(QUIT_CONTROLLER));
    controller.set_propagation_phase(gtk::PropagationPhase::Capture);
    let trigger = gtk::ShortcutTrigger::parse_string(QUIT);
    controller.add_shortcut(gtk::Shortcut::new(trigger, Some(action)));
    controller
}
