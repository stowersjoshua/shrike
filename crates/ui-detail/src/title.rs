//! The title, edited in place.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};
use model::{Edit, Task, TaskId};
use ui_kit::{Preedit, SpellChecker, SpelledView, describe};

use crate::cx::Cx;
use crate::parts::{all_text, note};
use crate::rich_view::RichView;

pub(crate) struct Title(Rc<Inner>);

struct Inner {
    cx: Rc<Cx>,
    root: gtk::Box,
    view: RichView,
    /// Says what happened to the title while it was being edited.
    note: gtk::Label,
    problems: gtk::Box,
    task: Cell<Option<TaskId>>,
    /// The title that the task has, as far as this pane knows.
    known: RefCell<String>,
}

impl Title {
    pub(crate) fn new(cx: &Rc<Cx>) -> Self {
        let view = RichView::new();
        view.add_css_class("detail-title");
        for set in [gtk::TextView::set_left_margin, gtk::TextView::set_right_margin] {
            set(view.upcast_ref(), 0);
        }
        view.set_top_margin(0);
        // A text view cuts off what is below its last line, such as the end of a "g".
        view.set_bottom_margin(2);
        view.set_widget_name("detail-title");
        describe::set_label(&view, "Title");
        let spelling = cx.view.data.spelling();
        view.set_spelling(SpellChecker::for_view(&view, spelling, SpelledView::default()));
        let note = note("");
        note.set_visible(false);
        let problems = gtk::Box::new(gtk::Orientation::Vertical, 6);
        problems.set_visible(false);
        let root = gtk::Box::new(gtk::Orientation::Vertical, 4);
        root.append(&view);
        root.append(&note);
        root.append(&problems);
        let this = Rc::new(Inner {
            cx: cx.clone(),
            root,
            view,
            note,
            problems,
            task: Cell::new(None),
            known: RefCell::default(),
        });
        this.connect();
        Self(this)
    }

    pub(crate) fn widget(&self) -> &gtk::Widget {
        self.0.root.upcast_ref()
    }

    pub(crate) fn problems(&self) -> &gtk::Box {
        &self.0.problems
    }

    /// Puts the cursor into the title with all of it selected.
    pub(crate) fn edit(&self) {
        let view = &self.0.view;
        view.grab_focus();
        let (start, end) = view.buffer().bounds();
        view.buffer().select_range(&end, &start);
    }

    /// Saves what is typed, because the pane goes away.
    pub(crate) fn flush(&self) {
        self.0.commit();
    }

    /// Another task will be shown, or none.
    pub(crate) fn leave(&self) {
        self.0.commit();
        self.0.task.set(None);
        self.0.say(None);
    }

    pub(crate) fn update(&self, task: &Task) {
        let this = &self.0;
        let same = this.task.replace(Some(task.id)) == Some(task.id);
        if same && *this.known.borrow() == task.title {
            return;
        }
        let editing = same && this.typed().is_some();
        this.known.replace(task.title.clone());
        if !editing {
            this.fill();
        } else if this.typed().is_some() {
            // Somebody else renamed the task in the meantime. Neither title may get lost.
            this.say(Some(&format!(
                "Renamed to “{}” meanwhile. Enter saves your title, Escape keeps the new one.",
                task.title
            )));
        } else {
            this.say(None);
        }
    }
}

impl Inner {
    fn connect(self: &Rc<Self>) {
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let (weak, preedit) = (Rc::downgrade(self), Preedit::of(&self.view));
        keys.connect_key_pressed(move |_, key, _, _| {
            let Some(this) = weak.upgrade().filter(|_| !preedit.is_active()) else {
                return glib::Propagation::Proceed;
            };
            match key {
                // A title has one line.
                gdk::Key::Return | gdk::Key::KP_Enter => {
                    this.commit();
                    glib::Propagation::Stop
                }
                gdk::Key::Escape if this.typed().is_some() => {
                    this.fill();
                    this.say(None);
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        self.view.add_controller(keys);
        let weak = Rc::downgrade(self);
        let focus = gtk::EventControllerFocus::new();
        focus.connect_leave(move |_| {
            if let Some(this) = weak.upgrade() {
                this.commit();
            }
        });
        self.view.add_controller(focus);
    }

    /// The text without line breaks, if it is not the title that the task has.
    fn typed(&self) -> Option<String> {
        let text = all_text(&self.view.buffer());
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let known = self.known.borrow();
        (known.split_whitespace().collect::<Vec<_>>().join(" ") != text).then_some(text)
    }

    fn fill(&self) {
        let buffer = self.view.buffer();
        // Ctrl+Z must not bring back the title of another task.
        self.view.replace_all(|| {
            buffer.begin_irreversible_action();
            buffer.set_text(&self.known.borrow());
            buffer.end_irreversible_action();
            buffer.place_cursor(&buffer.start_iter());
        });
    }

    fn say(&self, text: Option<&str>) {
        self.note.set_visible(text.is_some());
        self.note.set_text(text.unwrap_or_default());
    }

    fn commit(self: &Rc<Self>) {
        let (Some(task), Some(text)) = (self.task.get(), self.typed()) else { return };
        if text.is_empty() {
            self.fill();
            self.say(Some("A task needs a title, so the old one is back."));
            return;
        }
        self.say(None);
        let before = self.known.replace(text.clone());
        let edit = Edit::SetTitle(task, text.clone());
        let stored = self.cx.store(&format!("Renamed to “{text}”"), edit);
        let this = self.clone();
        glib::spawn_future_local(async move {
            let stored = stored.await;
            // Keeps what was typed and lets Enter try again.
            if !stored && this.task.get() == Some(task) && *this.known.borrow() == text {
                this.known.replace(before);
            }
        });
    }
}
