//! Making, naming and deleting folders, and what the window does when the open one goes away.

use super::*;
use crate::commands::{DELETE, NEW_FOLDER, RENAME};
use crate::folder_dialog::{self, Answer, Place as Below, Question, Stored};
use crate::folder_edits::collect;
use model::{Edit, EditBatch, NewFolder};
use ui_kit::change::current;

/// A folder that was just made and has to be in the catalog before it can be shown.
#[derive(Clone, Copy, Debug)]
pub(super) struct Expected {
    folder: FolderId,
    /// Go there, and not only show it in the sidebar.
    open: bool,
}

impl Shell {
    pub(super) fn open_folder(&self) -> Option<FolderId> {
        match self.history.borrow().current() {
            Some(Page::Folder(id, _)) => Some(id),
            _ => None,
        }
    }

    /// The open folder, unless it is a space, which only Wrike can change.
    fn own_folder(&self) -> Option<FolderId> {
        self.open_folder().filter(|id| self.is_changeable(*id))
    }

    fn is_changeable(&self, folder: FolderId) -> bool {
        let catalog = self.context.data.catalog();
        catalog.folders.contains_key(&folder) && !places::is_space(&catalog, folder)
    }

    pub(super) fn folder_commands(&self) -> Vec<Command> {
        use CommandGroup::Folders;
        let when = |f: fn(&Shell) -> bool| {
            let weak = self.this.clone();
            move || weak.upgrade().is_some_and(|s| f(&s))
        };
        let new = self.call(|s| {
            let focused = s.sidebar.focused_folder();
            s.new_folder(focused.or_else(|| s.open_folder()), focused);
        });
        let rename = self.call(|s| {
            if let Some(id) = s.own_folder() {
                s.rename_folder(id, None);
            }
        });
        let delete = self.call(|s| {
            if let Some(id) = s.own_folder() {
                s.delete_folder(id);
            }
        });
        vec![
            Command::new("new-folder", "New folder", Folders, new)
                .keys(&[NEW_FOLDER])
                .also("create add make directory")
                .when(when(|s| !s.context.data.catalog().folders.is_empty())),
            Command::new("rename-folder", "Rename this folder…", Folders, rename)
                .also("name title project")
                .when(when(|s| s.own_folder().is_some())),
            Command::new("delete-folder", "Delete this folder", Folders, delete)
                .also("remove trash recycle bin project")
                .when(when(|s| s.own_folder().is_some())),
        ]
    }

    /// For the folder that has the focus in the sidebar, which need not be the open one.
    pub(super) fn sidebar_commands(&self) -> Vec<Command> {
        let command = |id, title: &str, keys: &[&'static str], run: fn(&Shell, FolderId)| {
            let run = self.call(move |s| {
                if let Some(id) = s.sidebar.focused_folder() {
                    run(s, id);
                }
            });
            let weak = self.this.clone();
            Command::new(id, title, CommandGroup::Folders, run).keys(keys).when(move || {
                weak.upgrade().is_some_and(|s| {
                    s.sidebar.focused_folder().is_some_and(|id| s.is_changeable(id))
                })
            })
        };
        vec![
            command("rename", "Rename the folder in the sidebar", &[RENAME], |s, id| {
                s.rename_folder(id, Some(id));
            }),
            command("delete", "Delete the folder in the sidebar", &[DELETE], Self::delete_folder),
        ]
    }

    /// Asks for a name and opens the new folder. `row` is the one in the sidebar that gets the
    /// focus back if nothing comes of it.
    pub(super) fn new_folder(&self, place: Option<FolderId>, row: Option<FolderId>) {
        let question = Question {
            heading: "New folder",
            hint: String::new(),
            name: String::new(),
            save: "Create",
            place: Below::Below(place),
        };
        let edits = self.context.edits.clone();
        self.ask_for_new(
            &question,
            row,
            true,
            move |new| {
                let done = format!("Created “{}”", new.title);
                (done.clone(), EditBatch::one(done, Edit::CreateFolder(new)))
            },
            edits,
        );
    }

    /// Moves the selected tasks into a folder that is made for them.
    pub(super) fn move_to_new_folder(&self) {
        let tasks = self.subjects();
        let what = match &tasks[..] {
            [] => return,
            [task] => format!("“{}” goes into it.", task.title),
            many => format!("The {} selected tasks go into it.", many.len()),
        };
        let open = self.open_folder();
        let hint = match open {
            Some(_) => what,
            None => {
                let who = if tasks.len() == 1 { "It stays" } else { "They stay" };
                format!("{what} {who} in folders that are not below the place you choose.")
            }
        };
        let question = Question {
            heading: "Move to new folder",
            hint,
            name: String::new(),
            save: "Move",
            place: Below::Below(open),
        };
        let data = self.context.data.clone();
        let edits = self.context.edits.clone();
        self.ask_for_new(
            &question,
            None,
            false,
            move |new| {
                let from = open.unwrap_or(new.parent);
                // A colleague may have moved some of them since the dialog opened.
                let tasks = current(&tasks, &data);
                let change = collect(new, from, &tasks, &data.catalog(), |id| data.task(id));
                (change.done, change.batch)
            },
            edits,
        );
    }

    fn ask_for_new(
        &self,
        question: &Question,
        row: Option<FolderId>,
        open: bool,
        batch: impl Fn(NewFolder) -> (String, EditBatch) + 'static,
        edits: Edits,
    ) {
        let made = Rc::new(Cell::new(None));
        let store = {
            let made = made.clone();
            move |answer: Answer| -> Stored {
                let Some(parent) = answer.place else {
                    return Box::pin(std::future::ready(false));
                };
                let (done, batch) = batch(NewFolder { title: answer.name, parent });
                let stored = edits.submit_and_wait(done, batch);
                let made = made.clone();
                Box::pin(async move {
                    let created = stored.await;
                    made.set(created.as_ref().and_then(|new| new.folders.first().copied()));
                    created.is_some()
                })
            }
        };
        self.ask(question, row, store, move |shell| {
            let Some(folder) = made.get() else { return false };
            shell.expected.set(Some(Expected { folder, open }));
            shell.show_expected();
            open
        });
    }

    pub(super) fn rename_folder(&self, folder: FolderId, row: Option<FolderId>) {
        let catalog = self.context.data.catalog();
        let Some(old) = catalog.folders.get(&folder).map(|folder| folder.title.clone()) else {
            return;
        };
        let question = Question {
            heading: "Rename folder",
            hint: String::new(),
            name: old.clone(),
            save: "Rename",
            place: Below::Same,
        };
        let edits = self.context.edits.clone();
        let store = move |answer: Answer| -> Stored {
            if answer.name == old {
                return Box::pin(std::future::ready(true));
            }
            let done = format!("Renamed to “{}”", answer.name);
            let batch = EditBatch::one(done.clone(), Edit::RenameFolder(folder, answer.name));
            let stored = edits.submit_and_wait(done, batch);
            Box::pin(async move { stored.await.is_some() })
        };
        self.ask(&question, row, store, |_| false);
    }

    /// Without asking first: only an empty folder can be deleted, and there is an Undo button.
    pub(super) fn delete_folder(&self, folder: FolderId) {
        let catalog = self.context.data.catalog();
        let Some(title) = catalog.folders.get(&folder).map(|folder| &folder.title) else { return };
        let done = format!("Moved “{title}” to the recycle bin");
        self.context.edits.submit_one(done, Edit::DeleteFolder(folder));
    }

    /// Opens the dialog. `then` runs when it is gone and returns whether it moved the focus.
    fn ask(
        &self,
        question: &Question,
        row: Option<FolderId>,
        store: impl Fn(Answer) -> Stored + 'static,
        then: impl Fn(&Shell) -> bool + 'static,
    ) {
        let weak = self.this.clone();
        let then = Rc::new(then);
        // An entry of a menu or of the palette is gone afterward and cannot get the focus back.
        let before = GtkWindowExt::focus(&self.window)
            .filter(|focus| focus.ancestor(gtk::Popover::static_type()).is_none())
            .map(|focus| focus.downgrade());
        folder_dialog::ask(&self.window, &self.context.data, question, store, move || {
            let (weak, then, before) = (weak.clone(), then.clone(), before.clone());
            // Later, because the dialog first gives the focus back to what had it.
            glib::idle_add_local_once(move || {
                let Some(shell) = weak.upgrade() else { return };
                if then(&shell) || shell.window.visible_dialog().is_some() {
                    return;
                }
                let before = before.and_then(|focus| focus.upgrade());
                match row.filter(|_| shell.outer.shows_sidebar()) {
                    Some(row) => shell.sidebar.focus_on(row),
                    None if before.is_some_and(|focus| focus.is_mapped()) => {}
                    None => shell.focus_view(),
                }
            });
        });
    }

    // When folders come and go

    /// Shows the folder that was just made, now or as soon as it is in the catalog.
    pub(super) fn show_expected(&self) {
        let Some(Expected { folder, open }) = self.expected.get() else { return };
        if !self.context.data.catalog().folders.contains_key(&folder) {
            return;
        }
        self.expected.set(None);
        if !open {
            self.sidebar.reveal(folder);
            return;
        }
        if self.outer.is_collapsed() {
            self.outer.set_show_sidebar(false);
        }
        self.go(Page::Folder(folder, self.view_for(folder)));
    }

    /// Goes to the nearest folder above if the open one is gone, because the user undid or deleted
    /// it, or a colleague did.
    pub(super) fn leave_lost_folder(&self) {
        let catalog = self.context.data.catalog();
        // Nothing at all means that there is no data right now, not that everything was deleted.
        if catalog.folders.is_empty() {
            return;
        }
        let is_there = |page: Page| match page {
            Page::Folder(id, _) => catalog.folders.contains_key(&id),
            _ => true,
        };
        let page = self.history.borrow().current();
        let lost = match page {
            Some(Page::Folder(id, kind)) if !is_there(Page::Folder(id, kind)) => kind,
            Some(page) => {
                self.history.borrow_mut().leave_lost(page, is_there);
                self.remember_above();
                return;
            }
            None => return,
        };
        let above =
            self.above.borrow().iter().rev().copied().find(|id| catalog.folders.contains_key(id));
        let page = above.map_or(Page::MyWork, |id| Page::Folder(id, lost));
        let place = self.history.borrow_mut().leave_lost(page, is_there);
        self.show(place);
        self.remember(page);
        if !self.has_focus_in(self.outer.sidebar()) && self.window.visible_dialog().is_none() {
            self.focus_view();
        }
    }

    /// Keeps the way up from the open folder, which nobody can tell once it is gone.
    pub(super) fn remember_above(&self) {
        let catalog = self.context.data.catalog();
        let above = self.open_folder().map(|id| places::ancestors(&catalog, id));
        self.above.replace(above.unwrap_or_default());
    }
}
