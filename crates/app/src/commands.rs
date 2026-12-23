//! One table of commands for the keys, the palette, the shortcuts window and the menus.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::gio;
use ui_kit::{Command, CommandGroup};

/// Action group of the application's own commands.
pub const WINDOW: &str = "win";
/// Action group of the commands that change the selected tasks, the same in every view.
pub const TASK: &str = "task";
/// Action group of the current view's commands.
pub const VIEW: &str = "view";
/// Action group of the detail pane's commands.
pub const DETAIL: &str = "detail";

/// Action group of the commands that change the folder with the focus in the sidebar.
pub const SIDEBAR: &str = "sidebar";

/// Commands that also work while something covers the window.
const ALWAYS: [&str; 4] = ["quit", "shortcuts", "preferences", "about"];

/// Keys that menus show as well.
pub const NEW_FOLDER: &str = "<Control><Alt>n";
pub const RENAME: &str = "F2";
pub const DELETE: &str = "Delete";

/// The commands that can be used now, each also a `GAction` on the window.
#[derive(Clone, Debug)]
pub struct Registry {
    inner: Rc<Inner>,
}

#[derive(Debug)]
struct Inner {
    app: adw::Application,
    window: adw::ApplicationWindow,
    groups: RefCell<Vec<Group>>,
    is_covered: Cell<bool>,
}

impl Inner {
    fn is_possible(&self, command: &Command) -> bool {
        (!self.is_covered.get() || ALWAYS.contains(&command.id)) && command.is_enabled()
    }
}

#[derive(Debug)]
struct Group {
    name: &'static str,
    actions: gio::SimpleActionGroup,
    commands: Vec<Command>,
    /// Keys that work only inside a widget.
    keys: Option<(gtk::Widget, gtk::ShortcutController)>,
}

impl Registry {
    pub fn new(app: &adw::Application, window: &adw::ApplicationWindow) -> Self {
        Self {
            inner: Rc::new(Inner {
                app: app.clone(),
                window: window.clone(),
                groups: RefCell::default(),
                is_covered: Cell::new(false),
            }),
        }
    }

    /// Installs commands whose keys work everywhere in the window.
    pub fn install(&self, commands: Vec<Command>) {
        for command in &commands {
            let name = format!("{WINDOW}.{}", command.id);
            self.inner.app.set_accels_for_action(&name, &command.keys);
        }
        self.replace(WINDOW, commands, None);
    }

    /// Replaces the commands of a view or pane. Their keys work only while `widget` or something
    /// in it has the focus, and only if that does not use the key itself, as an entry does.
    pub fn install_for(&self, group: &'static str, commands: Vec<Command>, widget: &gtk::Widget) {
        let controller = gtk::ShortcutController::new();
        for command in &commands {
            for keys in &command.keys {
                let trigger = gtk::ShortcutTrigger::parse_string(keys);
                if trigger.is_none() {
                    tracing::error!(keys, command = command.id, "not a key");
                }
                let action = gtk::NamedAction::new(&format!("{group}.{}", command.id));
                controller.add_shortcut(gtk::Shortcut::new(trigger, Some(action)));
            }
        }
        widget.add_controller(controller.clone());
        self.replace(group, commands, Some((widget.clone(), controller)));
    }

    fn replace(
        &self,
        name: &'static str,
        commands: Vec<Command>,
        keys: Option<(gtk::Widget, gtk::ShortcutController)>,
    ) {
        let actions = gio::SimpleActionGroup::new();
        for command in &commands {
            let action = gio::SimpleAction::new(command.id, None);
            action.set_enabled(self.inner.is_possible(command));
            let command = command.clone();
            action.connect_activate(move |_, _| command.run());
            actions.add_action(&action);
        }
        self.inner.window.insert_action_group(name, Some(&actions));
        let old = {
            let mut groups = self.inner.groups.borrow_mut();
            let at = groups.iter().position(|group| group.name == name);
            let old = at.map(|at| groups.remove(at));
            groups.push(Group { name, actions, commands, keys });
            old
        };
        if let Some((widget, controller)) = old.and_then(|group| group.keys) {
            widget.remove_controller(&controller);
        }
    }

    /// Something covers the window, so that no key changes what nobody can see. The other way to
    /// quit, Ctrl+W, belongs to what is on top, as it does in a dialog.
    pub fn cover(&self, is_covered: bool) {
        self.inner.is_covered.set(is_covered);
        let groups = self.inner.groups.borrow();
        let quit = groups.iter().flat_map(|group| &group.commands).find(|c| c.id == "quit");
        let keys = quit.map(|quit| quit.keys.clone()).unwrap_or_default();
        drop(groups);
        let count = if is_covered { keys.len().min(1) } else { keys.len() };
        self.inner.app.set_accels_for_action(&format!("{WINDOW}.quit"), &keys[..count]);
        self.refresh();
    }

    /// Grays out what is not possible now. Call it after the selection or the page changed.
    pub fn refresh(&self) {
        let states: Vec<_> = self
            .inner
            .groups
            .borrow()
            .iter()
            .flat_map(|group| group.commands.iter().map(|c| (group.actions.clone(), c.clone())))
            .collect();
        for (actions, command) in states {
            let action = actions.lookup_action(command.id).and_downcast::<gio::SimpleAction>();
            if let Some(action) = action {
                action.set_enabled(self.inner.is_possible(&command));
            }
        }
    }

    /// Every command that is possible now, the current view's first.
    pub fn available(&self) -> Vec<Command> {
        let groups = self.inner.groups.borrow();
        let mut all: Vec<_> =
            groups.iter().rev().flat_map(|group| group.commands.clone()).collect();
        drop(groups);
        all.retain(Command::is_enabled);
        all
    }

    /// First key of a command, for a hint next to a button.
    pub fn keys(&self, id: &str) -> Option<&'static str> {
        let groups = self.inner.groups.borrow();
        let mut commands = groups.iter().flat_map(|group| &group.commands);
        commands.find(|command| command.id == id)?.keys.first().copied()
    }

    /// A menu of the given commands; each inner list is a section.
    pub fn menu(&self, sections: &[&[&str]]) -> gio::Menu {
        let menu = gio::Menu::new();
        let groups = self.inner.groups.borrow();
        for ids in sections {
            let section = gio::Menu::new();
            for id in *ids {
                let found = groups.iter().find_map(|group| {
                    let command = group.commands.iter().find(|command| command.id == *id)?;
                    Some((group.name, command))
                });
                match found {
                    Some((group, command)) => {
                        section.append(Some(&command.title), Some(&format!("{group}.{id}")));
                    }
                    None => tracing::error!(id, "a menu names an unknown command"),
                }
            }
            menu.append_section(None, &section);
        }
        menu
    }

    /// The shortcuts window. `more` are commands of views that are not shown now.
    pub fn shortcuts(&self, more: Vec<Command>) -> adw::ShortcutsDialog {
        let mut all: Vec<Command> =
            self.inner.groups.borrow().iter().flat_map(|g| g.commands.clone()).collect();
        for command in more {
            if !all.iter().any(|known| known.id == command.id) {
                all.push(command);
            }
        }
        let dialog = adw::ShortcutsDialog::new();
        for group in CommandGroup::ALL {
            let section = adw::ShortcutsSection::new(Some(group.title()));
            let mut empty = true;
            for command in all.iter().filter(|c| c.group == group && !c.keys.is_empty()) {
                let keys = command.keys.join(" ");
                section.add(adw::ShortcutsItem::new(&command.title, &keys));
                empty = false;
            }
            if !empty {
                dialog.add(section);
            }
        }
        dialog
    }
}
