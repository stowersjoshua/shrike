//! What the window can do, once for the keys, the menus and the palette.

use std::rc::Rc;

use adw::prelude::*;
use ui_kit::{Command, CommandGroup, Density, Draft, Edits, ViewKind, places};

use super::Shell;
use super::keys::QUIT;
use crate::history::{History, Page};
use crate::local::Item;
use crate::palette::Mode;
use crate::preferences::{self, Tab};
use crate::{sign_in, sign_out};

impl Shell {
    pub(super) fn commands(&self) -> Vec<Command> {
        use CommandGroup::{General, Navigation, Tasks, View as ViewGroup};
        let has_task = || {
            let weak = self.this.clone();
            move || weak.upgrade().is_some_and(|s| s.subject().is_some())
        };
        let on_folder = || {
            let weak = self.this.clone();
            move || {
                let page = weak.upgrade().and_then(|s| s.history.borrow().current());
                matches!(page, Some(Page::Folder(..)))
            }
        };
        let has_page = |f: fn(&Shell) -> bool| {
            let weak = self.this.clone();
            move || weak.upgrade().is_some_and(|s| f(&s))
        };
        let folder_of = |s: &Shell| match s.history.borrow().current() {
            Some(Page::Folder(id, _)) => Some(id),
            _ => None,
        };
        let mut all = vec![
            Command::new(
                "palette",
                "Go to or do anything",
                General,
                self.call(|s| {
                    s.palette.show(Mode::Everything);
                }),
            )
            .keys(&["<Control>k"]),
            Command::new(
                "search-everything",
                "Search descriptions and comments",
                General,
                self.call(|s| s.palette.show(Mode::FullText)),
            )
            .keys(&["<Shift><Control>f"]),
            Command::new(
                "undo",
                "Undo",
                General,
                self.call(|s| s.undo_or("text.undo", Edits::undo)),
            )
            .keys(&["<Control>z"]),
            Command::new(
                "redo",
                "Redo",
                General,
                self.call(|s| s.undo_or("text.redo", Edits::redo)),
            )
            .keys(&["<Shift><Control>z"]),
            Command::new(
                "sync-now",
                "Sync now",
                General,
                self.call(|s| {
                    s.context.data.backend().sync_now();
                }),
            )
            .keys(&["<Control>r"])
            .also("refresh reload update"),
            Command::new(
                "preferences",
                "Preferences",
                General,
                self.call(|s| s.show_preferences(None)),
            )
            .keys(&["<Control>comma"])
            .also("settings theme dark light density"),
            Command::new(
                "shortcuts",
                "Keyboard shortcuts",
                General,
                self.call(|s| s.show_shortcuts()),
            )
            .keys(&["<Control>question"]),
            Command::new(
                "menu",
                "Open the menu",
                General,
                self.call(|s| {
                    if !s.outer.shows_sidebar() {
                        s.outer.set_show_sidebar(true);
                    }
                    s.menu.popup();
                }),
            )
            .keys(&["F10"]),
            Command::new(
                "new-version",
                "Show what is new in the next version",
                General,
                self.call(|s| s.updates.show(&s.window)),
            )
            .when(has_page(|s| s.updates.has_new()))
            .also("update upgrade install release"),
            Command::new("about", "About Shrike", General, self.call(|s| s.show_about())),
            Command::new("quit", "Quit", General, self.call(|s| s.window.close()))
                .keys(&[QUIT, "<Control>w"]),
            Command::new(
                "recent",
                "Recent items",
                Navigation,
                self.call(|s| {
                    s.palette.show(Mode::Recent);
                }),
            )
            .keys(&["<Control>e"]),
            Command::new("back", "Back", Navigation, self.call(|s| s.step(History::back)))
                .keys(&["<Alt>Left"])
                .when(has_page(|s| s.history.borrow().can_go_back())),
            Command::new("forward", "Forward", Navigation, self.call(|s| s.step(History::forward)))
                .keys(&["<Alt>Right"])
                .when(has_page(|s| s.history.borrow().can_go_forward())),
            Command::new(
                "parent",
                "Go to the folder above",
                Navigation,
                self.call(move |s| {
                    let catalog = s.context.data.catalog();
                    let above = folder_of(s).and_then(|id| places::ancestors(&catalog, id).pop());
                    if let Some(id) = above {
                        s.open(Item::Folder(id));
                    }
                }),
            )
            .keys(&["<Alt>Up"])
            .when(on_folder()),
            Command::new("next-pane", "Next pane", Navigation, self.call(|s| s.focus_next_pane()))
                .keys(&["F6"]),
            Command::new(
                "focus-view",
                "Go to the content",
                Navigation,
                self.call(|s| {
                    s.fill_with_detail(false);
                    s.focus_view();
                }),
            ),
            Command::new(
                "star",
                "Star or unstar this folder",
                Navigation,
                self.call(move |s| {
                    if let Some(id) = folder_of(s) {
                        s.toggle_star(Item::Folder(id));
                    }
                }),
            )
            .keys(&["<Control>d"])
            .also("favorite favorite pin")
            .when(on_folder()),
            Command::new(
                "view-pending",
                "Pending edits",
                Navigation,
                self.call(|s| {
                    s.go(Page::Pending);
                }),
            )
            .also("conflicts unsent failed"),
            Command::new(
                "saved-views",
                "Saved views",
                ViewGroup,
                self.call(|s| {
                    s.fill_with_detail(false);
                    s.saved_views.open();
                }),
            )
            .keys(&["v"])
            .also("keep arrangement")
            .when(on_folder()),
            Command::new(
                "toggle-sidebar",
                "Show or hide sidebar",
                ViewGroup,
                self.call(|s| s.toggle_sidebar()),
            )
            .keys(&["<Shift>F9"]),
            Command::new(
                "toggle-detail",
                "Show or hide the detail pane",
                ViewGroup,
                self.call(|s| s.toggle_detail()),
            )
            .keys(&["F9"])
            .when(has_task()),
            Command::new(
                "filter",
                "Filter this view",
                ViewGroup,
                self.call(|s| {
                    s.fill_with_detail(false);
                    s.filter_bar.focus_text();
                }),
            )
            .keys(&["<Control>f"])
            .when(has_page(|s| s.shown.get().is_some())),
            Command::new(
                "toggle-density",
                "Switch between compact and comfortable rows",
                ViewGroup,
                self.call(|s| {
                    s.context.prefs.update(|prefs| {
                        prefs.density = match prefs.density {
                            Density::Compact => Density::Comfortable,
                            Density::Comfortable => Density::Compact,
                        };
                    })
                }),
            )
            .also("density row height"),
            Command::new(
                "new-task",
                "New task",
                Tasks,
                self.call(|s| s.new_task(Draft::default())),
            )
            .keys(&["<Control>n"])
            .also("create add"),
            Command::new(
                "new-subtask",
                "New subtask",
                Tasks,
                self.call(|s| {
                    if let Some(parent) = s.subject() {
                        s.new_task(Draft { parent: Some(parent), ..Draft::default() });
                    }
                }),
            )
            .keys(&["<Shift><Control>n"])
            .also("create add child")
            .when(has_page(|s| s.subject().is_some() && !s.has_several())),
            Command::new(
                "open-in-wrike",
                "Open in Wrike",
                Tasks,
                self.call(|s| s.with_permalink(s.linked_item(), Self::open_link)),
            )
            .keys(&["<Shift><Control>o"])
            .also("browser web")
            .when(has_page(|s| {
                let is_known = s.subject().is_some() || s.shown.get() != Some(ViewKind::MyWork);
                is_known && !s.has_several()
            })),
            Command::new(
                "copy-link",
                "Copy link",
                Tasks,
                self.call(|s| s.with_permalink(s.linked_item(), Self::copy_link)),
            )
            .keys(&["<Shift><Control>c"])
            .also("url permalink")
            .when(has_page(|s| s.subject().is_some() || s.shown.get() != Some(ViewKind::MyWork))),
        ];
        let views = [
            (ViewKind::MyWork, "view-my-work", "<Control>1"),
            (ViewKind::Table, "view-table", "<Control>2"),
            (ViewKind::Board, "view-board", "<Control>3"),
            (ViewKind::Gantt, "view-gantt", "<Control>4"),
            (ViewKind::Calendar, "view-calendar", "<Control>5"),
        ];
        all.extend(self.pane_commands());
        all.extend(self.folder_commands());
        all.extend(self.account_commands());
        for (kind, id, key) in views {
            let title = format!("Go to {}", kind.title());
            let run = self.call(move |s| {
                s.switch_view(kind);
                s.focus_view();
            });
            all.push(Command::new(id, title, Navigation, run).keys(&[key]));
        }
        all
    }
    /// About the account and what is kept of it. The demo has spaces but no account.
    fn account_commands(&self) -> Vec<Command> {
        use CommandGroup::General;
        let command = |id, title: &str, run: fn(&Shell), also| {
            let weak = self.this.clone();
            Command::new(id, title, General, self.call(move |s| run(s)))
                .also(also)
                .when(move || weak.upgrade().is_some_and(|s| s.account.is_some()))
        };
        vec![
            Command::new(
                "choose-spaces",
                "Choose the spaces to sync",
                General,
                self.call(|s| s.show_preferences(Some(Tab::Spaces))),
            )
            .also("offline keep folders"),
            Command::new(
                "file-space",
                "Space that files take",
                General,
                self.call(|s| s.show_preferences(Some(Tab::Files))),
            )
            .also("disk limit delete local copies attachments offline"),
            Command::new(
                "agents",
                "Agents that work with your tasks",
                General,
                self.call(|s| s.show_preferences(Some(Tab::Agents))),
            )
            .also("mcp claude code ai assistant key access changes undo"),
            command(
                "sign-in",
                "Enter a new access token",
                Shell::enter_new_token,
                "sign in again login password account",
            ),
            command("sign-out", "Sign out", Shell::sign_out, "account log out remove data"),
        ]
    }

    fn show_preferences(&self, tab: Option<Tab>) {
        let context = &self.context;
        let dialog = preferences::dialog(
            &context.prefs,
            &context.data,
            &self.toasts,
            self.theme.as_ref(),
            self.account.as_ref(),
            &self.updates,
            &self.agents,
        );
        if let Some(tab) = tab {
            dialog.set_visible_page_name(tab.id());
        }
        self.close_dialogs();
        dialog.present(Some(&self.window));
    }

    fn enter_new_token(&self) {
        let Some(account) = &self.account else { return };
        let toasts = self.toasts.clone();
        self.close_dialogs();
        sign_in::renew(&self.window, account, move || {
            toasts.info("The new token works");
        });
    }

    fn sign_out(&self) {
        let Some(account) = &self.account else { return };
        let review = self.call(|s| {
            s.close_dialogs();
            s.go(Page::Pending);
        });
        let signed_out = self.signed_out.clone();
        let done = move || signed_out.emit(&());
        let agents = &self.agents.host;
        sign_out::ask(self.window.upcast_ref(), account, agents, Rc::new(review), Rc::new(done));
    }
}
