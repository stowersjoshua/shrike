//! What commands work on: the selected tasks, the one under the cursor or the one that is open.

use super::*;
use crate::task_edits::{self, Field};

impl Shell {
    /// The tasks that a key changes: the selected ones, or else the one under the cursor.
    pub(super) fn subjects(&self) -> Vec<Task> {
        if self.shown.get().is_none() {
            return Vec::new();
        }
        let selection = &self.context.selection;
        let mut ids = selection.ids();
        if ids.is_empty() {
            ids.extend(selection.cursor());
        }
        ids.into_iter().filter_map(|id| self.context.data.task(id)).collect()
    }

    /// Opens a picker next to the task that the cursor is on.
    pub(super) fn edit_tasks(&self, field: Field) {
        let (tasks, Some(view)) = (self.subjects(), self.shown_view()) else { return };
        let Some(first) = tasks.first().map(|task| task.id) else { return };
        let near = self.context.selection.cursor().unwrap_or(first);
        let picker = task_edits::picker(field, tasks, &self.context);
        let closed = self.call(|s| {
            if s.window.visible_dialog().is_none() {
                s.focus_view();
            }
        });
        // The rectangle is taken now, and the picker hangs on the pages: a row can be rebuilt or
        // reused while its picker is open.
        let at = view.anchor(near, field.property()).and_then(|(widget, at)| {
            let corner = gtk::graphene::Point::new(at.x() as f32, at.y() as f32);
            let corner = widget.compute_point(&self.pages, &corner)?;
            let (x, y) = (corner.x() as i32, corner.y() as i32);
            let visible = x < self.pages.width()
                && y < self.pages.height()
                && x + at.width() > 0
                && y + at.height() > 0;
            visible.then(|| gtk::gdk::Rectangle::new(x, y, at.width(), at.height()))
        });
        // Not on screen: where the palette opens, so that the eyes know where to look.
        let at = at.unwrap_or_else(|| {
            gtk::gdk::Rectangle::new(((self.pages.width() - 300) / 2).max(0), 48, 1, 1)
        });
        pop_at(&picker, &self.pages, Some(at));
        // After `pop_at` has let go of the picker, which it also does when idle.
        picker.connect_closed(move |_| {
            glib::idle_add_local_once({
                let closed = closed.clone();
                move || closed()
            });
        });
    }

    pub(super) fn task_commands(&self) -> Vec<Command> {
        let command = |id, title: &str, field, keys: &[&'static str], also| {
            let weak = self.this.clone();
            Command::new(id, title, CommandGroup::Tasks, self.call(move |s| s.edit_tasks(field)))
                .keys(keys)
                .also(also)
                .when(move || weak.upgrade().is_some_and(|s| !s.subjects().is_empty()))
        };
        let weak = self.this.clone();
        let new_folder = Command::new(
            "move-to-new-folder",
            "Move to new folder…",
            CommandGroup::Tasks,
            self.call(|s| s.move_to_new_folder()),
        )
        // Wrike lets no other program turn a task into a folder, and this is what comes closest.
        .also("convert turn into create make collect group")
        .when(move || weak.upgrade().is_some_and(|s| !s.subjects().is_empty()));
        vec![
            command(
                "set-status",
                "Set the status",
                Field::Status,
                &["s"],
                "workflow done complete",
            ),
            command("set-assignees", "Assign people", Field::Assignees, &["a"], "assignee owner"),
            command("set-due", "Set the due date", Field::Due, &["d"], "deadline schedule end"),
            command("set-start", "Set the start date", Field::Start, &[], "schedule begin"),
            command("set-importance", "Set the importance", Field::Importance, &["p"], "priority"),
            command("set-folders", "Change the location", Field::Folders, &["l"], "move folder"),
            new_folder,
        ]
    }

    /// What makes sense for one task only would leave open which of the selected ones is meant.
    pub(super) fn has_several(&self) -> bool {
        self.shown.get().is_some() && self.context.selection.len() > 1
    }

    /// The task whose page or link a command is about.
    pub(super) fn subject(&self) -> Option<TaskId> {
        self.context.selection.cursor().or(self.open_task.get())
    }

    /// What "Open in Wrike" and "Copy link" are about: the task, or else the folder.
    pub(super) fn linked_item(&self) -> Option<Item> {
        self.subject().map(Item::Task).or_else(|| match self.history.borrow().current() {
            Some(Page::Folder(id, _)) => Some(Item::Folder(id)),
            _ => None,
        })
    }

    pub(super) fn with_permalink(&self, item: Option<Item>, f: impl Fn(&Self, &str) + 'static) {
        let Some(this) = self.this.upgrade() else { return };
        glib::spawn_future_local(async move {
            let data = &this.context.data;
            let link = match item {
                Some(Item::Task(task)) => {
                    data.backend().detail(task).await.ok().and_then(|detail| detail.task.permalink)
                }
                Some(Item::Folder(id)) => {
                    data.catalog().folders.get(&id).and_then(|folder| folder.permalink.clone())
                }
                None => None,
            };
            match link {
                Some(link) => f(&this, &link),
                None => this.toasts.info("Wrike has no page for this yet"),
            }
        });
    }

    pub(super) fn open_link(&self, link: &str) {
        let toasts = self.toasts.clone();
        gtk::UriLauncher::new(link).launch(
            Some(&self.window),
            gio::Cancellable::NONE,
            move |result| {
                if result.is_err() {
                    toasts.error("Could not open the web browser");
                }
            },
        );
    }

    pub(super) fn copy_link(&self, link: &str) {
        self.window.clipboard().set_text(link);
        self.toasts.info("Link copied");
    }
}
