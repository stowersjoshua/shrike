//! Lets views open things without knowing the window.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use model::{Scope, TaskId};
use ui_kit::{Draft, FilesToShow, Navigate, ViewKind};

use super::Shell;
use crate::history::Page;

pub(super) struct Navigator(pub(super) RefCell<Weak<Shell>>);

impl Navigator {
    fn shell(&self) -> Option<Rc<Shell>> {
        self.0.borrow().upgrade()
    }
}

impl Navigate for Navigator {
    fn open_task(&self, task: TaskId) {
        if let Some(shell) = self.shell() {
            shell.show_task(task, true);
        }
    }

    fn open_scope(&self, scope: Scope, view: Option<ViewKind>) {
        let Some(shell) = self.shell() else { return };
        shell.go(match scope {
            Scope::MyWork => Page::MyWork,
            Scope::Folder(id) => {
                let known = view.filter(|kind| ViewKind::FOLDER.contains(kind));
                Page::Folder(id, known.unwrap_or_else(|| shell.view_for(id)))
            }
        });
    }

    fn new_task(&self, draft: Draft) {
        if let Some(shell) = self.shell() {
            shell.new_task(draft);
        }
    }

    fn show_files(&self, files: FilesToShow) {
        if let Some(shell) = self.shell() {
            shell.viewer.show(files);
        }
    }
}
