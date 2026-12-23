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

    /// One step to undo. The new word looks like the old one, and the cursor goes with it.
    fn correct(&self, from: gtk::TextIter, to: gtk::TextIter, word: &str) {
        // Only what differs is typed. So the rest keeps its style, and the text is never empty,
        // which would end a heading or a list.
        let old: Vec<char> = self.buffer().slice(&from, &to, true).chars().collect();
        let new: Vec<char> = word.chars().collect();
        let same = |pairs: &mut dyn Iterator<Item = (&char, &char)>| {
            pairs.take_while(|(old, new)| old == new).count()
        };
        let before = same(&mut old.iter().zip(&new));
        let after = same(&mut old[before..].iter().rev().zip(new[before..].iter().rev()));
        let (old_middle, new_middle) =
            (old.len() - before - after, &new[before..new.len() - after]);
        let offset = |count: usize| i32::try_from(count).unwrap_or(i32::MAX);
        // Places are numbers from here on: a change makes the others invalid.
        let start = from.offset() + offset(before);
        let end = from.offset() + offset(new.len());
        let buffer = self.buffer();

        self.remember(None);
        if !new_middle.is_empty() {
            let mut at = buffer.iter_at_offset(start);
            if old_middle > 0 {
                self.next.replace(Some(self.style_of(&at.tags())));
            }
            self.burst.set(Some(Step::Typing));
            buffer.insert(&mut at, &new_middle.iter().collect::<String>());
        }
        if old_middle > 0 {
            let gone = start + offset(new_middle.len());
            self.burst.set(Some(Step::Deleting));
            buffer.delete(
                &mut buffer.iter_at_offset(gone),
                &mut buffer.iter_at_offset(gone + offset(old_middle)),
            );
        }
        self.burst.set(None);
        buffer.place_cursor(&buffer.iter_at_offset(end));
    }

    /// What this line is has changed, and with it whether words in it are checked.
    pub(super) fn check_line(&self, line: i32) {
        let Some(start) = self.buffer().iter_at_line(line) else { return };
        let mut end = start;
        if !end.ends_line() {
            end.forward_to_line_end();
        }
        self.view.check_again(&start, &end);
    }
}
