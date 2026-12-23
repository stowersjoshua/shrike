//! What the keyboard does while a file is shown.

use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use ui_kit::{Command, CommandGroup};

use super::{Act, Inner};

/// Keys that do the same as the ones that the shortcuts window tells.
const MORE_KEYS: [(&str, &str); 7] = [
    ("zoom-in", "equal"),
    ("zoom-in", "KP_Add"),
    ("zoom-in", "<Control>plus"),
    ("zoom-in", "<Control>equal"),
    ("zoom-out", "KP_Subtract"),
    ("zoom-out", "<Control>minus"),
    ("zoom-fit", "<Control>0"),
];

/// The keys of these commands, for the widget that they belong to.
pub(super) fn shortcuts(commands: &[Command]) -> gtk::ShortcutController {
    let keys = gtk::ShortcutController::new();
    // Before a text, which would move its cursor with the arrows.
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    for command in commands {
        let more = MORE_KEYS.iter().filter(|(id, _)| *id == command.id).map(|(_, key)| key);
        for key in command.keys.iter().chain(more) {
            let command = command.clone();
            let action = gtk::CallbackAction::new(move |_, _| {
                if !command.is_enabled() {
                    return glib::Propagation::Proceed;
                }
                command.run();
                glib::Propagation::Stop
            });
            let trigger = gtk::ShortcutTrigger::parse_string(key);
            keys.add_shortcut(gtk::Shortcut::new(trigger, Some(action)));
        }
    }
    keys
}

impl Inner {
    pub(super) fn commands(self: &Rc<Self>) -> Vec<Command> {
        let command = |id, title: &str, keys: &[&'static str], run: fn(&Rc<Self>)| {
            let weak = Rc::downgrade(self);
            let run = move || {
                if let Some(this) = weak.upgrade() {
                    run(&this);
                }
            };
            let weak = Rc::downgrade(self);
            Command::new(id, title, CommandGroup::Files, run)
                .keys(keys)
                .when(move || weak.upgrade().is_some_and(|this| this.files.borrow().is_some()))
        };
        let on_picture = |command: Command| {
            let weak = Rc::downgrade(self);
            command.when(move || weak.upgrade().is_some_and(|this| this.shows_picture()))
        };
        vec![
            command("previous-file", "Previous file", &["Left"], |s| s.step(-1)),
            command("next-file", "Next file", &["Right"], |s| s.step(1)),
            on_picture(command("zoom-in", "Larger", &["plus"], |s| s.canvas.zoom_in())),
            on_picture(command("zoom-out", "Smaller", &["minus"], |s| s.canvas.zoom_out())),
            on_picture(command("zoom-fit", "All of a picture, or its real size", &["0"], |s| {
                s.canvas.toggle_zoom(None);
            })),
            on_picture(command("picture-up", "Move a picture up", &["<Control>Up"], |s| {
                s.canvas.go(0.0, -0.2);
            })),
            on_picture(command("picture-down", "Move a picture down", &["<Control>Down"], |s| {
                s.canvas.go(0.0, 0.2);
            })),
            on_picture(command("picture-left", "Move a picture left", &["<Control>Left"], |s| {
                s.canvas.go(-0.2, 0.0);
            })),
            on_picture(command(
                "picture-right",
                "Move a picture right",
                &["<Control>Right"],
                |s| s.canvas.go(0.2, 0.0),
            )),
            command("open-file", "Open with another application", &["<Control>o"], |s| {
                s.act(Act::Open);
            }),
            command("save-file", "Save as…", &["<Control>s"], |s| s.save_as()),
            command("close-file", "Close the file", &["Escape", "<Control>w"], |s| s.close()),
        ]
    }
}
