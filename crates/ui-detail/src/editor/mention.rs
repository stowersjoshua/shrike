//! Choosing whom to mention.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;
use markup::{Content, Mention};
use ui_kit::{Choice, Mark, Pick, picker, pop_at};

use super::{Inner, after, before};

impl Inner {
    /// A name that was changed is not a mention any more, and must not look like one.
    pub(super) fn drop_broken_mentions(&self, line: i32) {
        let Some(mut at) = self.buffer().iter_at_line(line) else { return };
        let mut end = at;
        if !end.ends_line() {
            end.forward_to_line_end();
        }
        while at < end {
            let tags = at.tags();
            let known = self.tags.borrow();
            let mention = tags.iter().find_map(|tag| match known.objects.get(tag) {
                Some(Content::Mention(mention)) => Some((tag.clone(), mention.label.clone())),
                _ => None,
            });
            drop(known);
            let mut next = at;
            match mention {
                Some((tag, label)) => {
                    let (mut from, mut to) = (at, at);
                    if !from.starts_tag(Some(&tag)) {
                        from.backward_to_tag_toggle(Some(&tag));
                    }
                    to.forward_to_tag_toggle(Some(&tag));
                    if self.buffer().slice(&from, &to, true) != label.as_str() {
                        self.buffer().remove_tag(&tag, &from, &to);
                        self.view.check_again(&from, &to);
                    }
                    next = to;
                }
                None => {
                    next.forward_to_tag_toggle(None::<&gtk::TextTag>);
                }
            }
            if next <= at {
                break;
            }
            at = next;
        }
    }

    /// `typed` is set if the user has written the @ already.
    pub(super) fn choose_mention(self: &Rc<Self>, typed: bool) {
        let catalog = self.data.catalog();
        let mut people: Vec<_> = catalog
            .contacts
            .values()
            .filter(|person| person.active && !person.mention_key.is_empty())
            .collect();
        people.sort_by_key(|person| (person.is_group, person.name.to_lowercase(), person.id));
        let mut choices: Vec<_> = people
            .into_iter()
            .map(|person| Choice {
                detail: if person.is_group { "group" } else { "" }.to_owned(),
                ..Choice::new(
                    Mention::new(&person.mention_key, &person.name),
                    Mark::Person(person.clone()),
                    &person.name,
                )
            })
            .collect();
        for (mention, title, detail) in [
            (Mention::followers(), "Followers", "everyone who follows the task"),
            (Mention::assignees(), "Assignees", "everyone the task is assigned to"),
        ] {
            let mark = Mark::Icon("system-users-symbolic");
            choices.push(Choice { detail: detail.into(), ..Choice::new(mention, mark, title) });
        }
        let is_chosen = Rc::new(Cell::new(false));
        let (weak, chose) = (Rc::downgrade(self), is_chosen.clone());
        let popover = picker("Mention", choices, Vec::new(), Pick::One, move |chosen| {
            chose.set(true);
            if let (Some(this), Some(mention)) = (weak.upgrade(), chosen.first()) {
                this.add_mention(mention, typed);
            }
        });
        let search: Rc<RefCell<Option<gtk::Text>>> = Rc::default();
        popover.connect_closed({
            let (weak, search) = (Rc::downgrade(self), search.clone());
            move |_| {
                let Some(this) = weak.upgrade() else { return };
                this.view.grab_focus();
                let written = search.take().filter(|_| typed).map(|search| search.text());
                let (Some(written), is_chosen) = (written, is_chosen.clone()) else { return };
                // The picker closes before it says what was chosen. Before the next key.
                glib::idle_add_local_full(glib::Priority::HIGH, move || {
                    if !is_chosen.get() {
                        this.keep_name(&written);
                    }
                    glib::ControlFlow::Break
                });
            }
        });
        pop_at(&popover, &self.view, Some(self.view.cursor_rect()));
        // A quick typist may be ahead of the picker.
        let (from, to) = (self.start_of_name(typed), self.cursor());
        let name = self.buffer().text(&from, &to, false);
        let name = name.trim_start_matches('@');
        if let Some(entry) = self.view.root().and_then(|root| root.focus())
            && entry.is_ancestor(&popover)
            && let Some(entry) = entry.downcast_ref::<gtk::Text>()
        {
            if !name.is_empty() {
                entry.set_text(name);
                entry.set_position(-1);
            }
            search.replace(Some(entry.clone()));
        }
    }

    /// Nobody was chosen: what was typed after the @ is a part of the text.
    fn keep_name(&self, name: &str) {
        let (mut from, mut to) = (self.start_of_name(true), self.cursor());
        if after(&from) != Some('@') {
            return;
        }
        from.forward_char();
        let buffer = self.buffer();
        if buffer.text(&from, &to, false) == name {
            return;
        }
        self.filling.set(true);
        buffer.delete(&mut from, &mut to);
        buffer.insert(&mut from, name);
        self.filling.set(false);
        self.lay_out(self.cursor().line());
        self.tell();
    }

    /// Where the @ before the cursor is, if one was typed, and else the cursor.
    pub(super) fn start_of_name(&self, typed: bool) -> gtk::TextIter {
        let cursor = self.cursor();
        let mut start = cursor;
        while typed
            && !start.starts_line()
            && before(&start).is_some_and(|c| !c.is_whitespace())
            && start.backward_char()
        {
            if after(&start) == Some('@') {
                return start;
            }
        }
        cursor
    }

    pub(super) fn add_mention(&self, mention: &Mention, typed: bool) {
        self.replace_selection();
        self.filling.set(true);
        let buffer = self.buffer();
        let mut at = self.cursor();
        let mut start = self.start_of_name(typed);
        if start != at {
            buffer.delete(&mut start, &mut at);
            at = start;
        } else if !at.starts_line() && before(&at).is_some_and(|c| !c.is_whitespace()) {
            buffer.insert(&mut at, " ");
        }
        let from = at.offset();
        buffer.insert(&mut at, &mention.label);
        self.mark_object(
            &Content::Mention(mention.clone()),
            &buffer.iter_at_offset(from),
            &self.cursor(),
        );
        let mut at = self.cursor();
        if after(&at).is_none_or(|c| !c.is_whitespace()) {
            buffer.insert(&mut at, " ");
        }
        self.filling.set(false);
        self.lay_out(at.line());
        self.tell();
    }
}
