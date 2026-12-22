//! Undo, and the clipboard.

use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;
use markup::RichText;

use super::{Inner, STEPS};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    Typing,
    Deleting,
}

#[derive(Clone)]
pub(super) struct State {
    pub(super) rich: RichText,
    pub(super) cursor: i32,
}

impl Inner {
    pub(super) fn state(&self) -> State {
        let (start, end) = self.buffer().bounds();
        State { rich: self.read(&start, &end), cursor: self.cursor().offset() }
    }

    /// Keeps the text as it is now, before it changes. A burst of typing is one step.
    pub(super) fn remember(&self, step: Option<Step>) {
        if step.is_some() && self.burst.get() == step {
            return;
        }
        self.burst.set(step);
        self.redo.borrow_mut().clear();
        let state = self.state();
        let mut undo = self.undo.borrow_mut();
        undo.push(state);
        if undo.len() > STEPS {
            undo.remove(0);
        }
    }

    /// Deletes the selected text as the first part of a larger step.
    pub(super) fn replace_selection(&self) {
        self.remember(None);
        self.burst.set(Some(Step::Deleting));
        self.buffer().delete_selection(false, true);
        self.burst.set(None);
    }

    pub(super) fn step(&self, forward: bool) {
        let (from, to) = if forward { (&self.redo, &self.undo) } else { (&self.undo, &self.redo) };
        let Some(state) = from.borrow_mut().pop() else { return };
        to.borrow_mut().push(self.state());
        self.burst.set(None);
        self.fill(&state.rich, state.cursor);
        self.tell();
    }

    pub(super) fn connect_clipboard(self: &Rc<Self>) {
        let remember = |this: &Rc<Self>| {
            if let Some((from, to)) = this.buffer().selection_bounds() {
                let text = this.buffer().text(&from, &to, true);
                this.copied.replace(Some((text.into(), this.read(&from, &to))));
            }
        };
        let weak = Rc::downgrade(self);
        self.view.connect_copy_clipboard(move |_| {
            if let Some(this) = weak.upgrade() {
                remember(&this);
            }
        });
        let weak = Rc::downgrade(self);
        self.view.connect_cut_clipboard(move |_| {
            if let Some(this) = weak.upgrade() {
                remember(&this);
            }
        });
        let weak = Rc::downgrade(self);
        self.view.connect_paste_clipboard(move |view| {
            let Some(this) = weak.upgrade() else { return };
            // The usual way would bring tags along that mean nothing here.
            view.stop_signal_emission_by_name("paste-clipboard");
            let clipboard = view.clipboard();
            let files = this.paste_files.borrow().clone();
            if files.is_some_and(|files| files(&clipboard)) {
                return;
            }
            glib::spawn_future_local(async move {
                if let Ok(Some(text)) = clipboard.read_text_future().await {
                    this.paste(&text);
                }
            });
        });
    }

    pub(super) fn paste(self: &Rc<Self>, text: &str) {
        let own = self.copied.borrow().clone().filter(|(copied, _)| copied == text);
        match own {
            Some((_, rich)) => {
                self.replace_selection();
                let mut at = self.cursor();
                self.insert(&mut at, &rich);
                self.buffer().place_cursor(&at);
                self.tell();
            }
            None => {
                self.replace_selection();
                self.burst.set(Some(Step::Typing));
                self.buffer().insert_at_cursor(text);
                self.burst.set(None);
            }
        }
    }
}
