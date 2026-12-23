//! Marks for wrong words. They are drawn by the view and are no part of the text, so nothing here
//! is seen by drafts, by the history or by what is saved. A correction is typing like any other.

use std::rc::Rc;

use gtk::prelude::*;
use model::NO_TEXT;
use ui_kit::{SpellChecker, SpelledView};

use super::Inner;
use super::history::Step;

impl Inner {
    pub(super) fn connect_spelling(self: &Rc<Self>) {
        let (reader, writer) = (Rc::downgrade(self), Rc::downgrade(self));
        let how = SpelledView {
            read: Box::new(move |from, to| {
                reader.upgrade().map(|this| this.prose(from, to)).unwrap_or_default()
            }),
            correct: Box::new(move |from, to, word| {
                if let Some(this) = writer.upgrade() {
                    this.correct(from, to, word);
                }
            }),
        };
        let spelling = self.data.spelling();
        self.view.set_spelling(SpellChecker::for_view(&self.view, spelling, how));
    }

    /// The text without mentions and code.
    fn prose(&self, from: &gtk::TextIter, to: &gtk::TextIter) -> String {
        let mut prose = String::new();
        let mut at = *from;
        while at < *to {
            let mut next = at;
            if !next.forward_to_tag_toggle(None::<&gtk::TextTag>) || next > *to {
                next = *to;
            }
            let tags = at.tags();
            let known = self.tags.borrow();
            let is_code = known.styles.iter().any(|(style, tag)| style.code && tags.contains(tag))
                || known.looks.iter().any(|(look, tag)| look.code && tags.contains(tag));
            if is_code || tags.iter().any(|tag| known.objects.contains_key(tag)) {
                let count = usize::try_from(next.offset() - at.offset()).unwrap_or_default();
                prose.extend(std::iter::repeat_n(NO_TEXT, count));
            } else {
                prose.push_str(&self.buffer().slice(&at, &next, true));
            }
            at = next;
        }
        prose
    }

    /// One step to undo. The new word looks like the old one.
    fn correct(&self, mut from: gtk::TextIter, mut to: gtk::TextIter, word: &str) {
        let style = self.style_of(&from.tags());
        self.remember(None);
        self.burst.set(Some(Step::Deleting));
        self.buffer().delete(&mut from, &mut to);
        self.burst.set(Some(Step::Typing));
        self.next.replace(Some(style));
        self.buffer().insert(&mut from, word);
        self.burst.set(None);
    }
}
