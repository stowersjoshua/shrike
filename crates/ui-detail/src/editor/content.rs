//! Between the buffer and [`RichText`].

use gtk::prelude::*;
use markup::{Content, Line, LineKind, ObjectRange, RichText, Style, StyledRange};

use super::{Inner, OBJECT};
use crate::render;

/// Turns byte positions into character positions. Fast when they come in order.
pub(super) struct Places<'a> {
    pub(super) text: &'a str,
    pub(super) byte: usize,
    pub(super) char: i32,
}

impl Places<'_> {
    pub(super) fn char_at(&mut self, byte: usize) -> i32 {
        let count = |text: Option<&str>| {
            i32::try_from(text.unwrap_or_default().chars().count()).unwrap_or(i32::MAX)
        };
        if byte >= self.byte {
            self.char += count(self.text.get(self.byte..byte));
        } else {
            self.char -= count(self.text.get(byte..self.byte));
        }
        self.byte = byte;
        self.char
    }
}

impl Inner {
    pub(super) fn objects(&self) -> usize {
        let (start, end) = self.buffer().bounds();
        self.buffer().slice(&start, &end, true).chars().filter(|c| *c == OBJECT).count()
    }

    /// The text between two places, with whole lines at its ends.
    pub(super) fn read(&self, start: &gtk::TextIter, end: &gtk::TextIter) -> RichText {
        let mut rich = RichText::default();
        let mut at = *start;
        while at < *end {
            let mut next = at;
            if !next.forward_to_tag_toggle(None::<&gtk::TextTag>) || next > *end {
                next = *end;
            }
            let from = rich.text.len();
            // Unlike `text`, this has a character for each picture.
            rich.text.push_str(&self.buffer().slice(&at, &next, true));
            let range = from..rich.text.len();
            let tags = at.tags();
            let style = self.style_of(&tags);
            if style != Style::default() {
                rich.spans.push(StyledRange { range: range.clone(), style });
            }
            let known = self.tags.borrow();
            if let Some(content) = tags.iter().find_map(|tag| known.objects.get(tag)) {
                // A style that ends inside a mention splits it.
                match rich.objects.last_mut() {
                    Some(last) if last.range.end == from && last.content == *content => {
                        last.range.end = range.end;
                    }
                    _ => rich.objects.push(ObjectRange { range, content: content.clone() }),
                }
            }
            at = next;
        }
        let lines = start.line()..=end.line();
        rich.lines =
            lines.map(|line| self.view.line(usize::try_from(line).unwrap_or_default())).collect();
        rich
    }

    /// Replaces everything.
    pub(super) fn fill(&self, rich: &RichText, cursor: i32) {
        self.view.replace_all(|| self.put(rich, cursor));
    }

    fn put(&self, rich: &RichText, cursor: i32) {
        self.filling.set(true);
        self.buffer().set_text("");
        self.view.change_lines(|lines| *lines = vec![Line::default()]);
        self.tags.borrow_mut().objects.clear();
        self.filling.set(false);
        let mut at = self.buffer().start_iter();
        self.insert(&mut at, rich);
        self.buffer().place_cursor(&self.buffer().iter_at_offset(cursor));
        self.next.replace(None);
    }

    /// Puts formatted text in. `at` is then behind it.
    pub(super) fn insert(&self, at: &mut gtk::TextIter, rich: &RichText) {
        let filling = self.filling.replace(true);
        let buffer = self.buffer();
        let (first, first_offset) = (at.line(), at.offset());
        let starts_line = at.starts_line();
        let mut objects = rich.objects.iter().filter(|o| !matches!(o.content, Content::Mention(_)));
        let mut line = 0;
        // Pictures and tables need a widget each, everything else goes in as text.
        for (index, piece) in rich.text.split(OBJECT).enumerate() {
            if index > 0 {
                let block = match rich.lines.get(line).map(|line| &line.kind) {
                    Some(LineKind::Object(block)) => Some(block),
                    _ => None,
                };
                let anchor = buffer.create_child_anchor(at);
                let pictures = self.pictures.borrow().clone();
                let widget = match (block, objects.next()) {
                    (Some(block), _) => render::block(block, pictures.as_ref()),
                    (None, Some(object)) => render::object(&object.content, pictures.as_ref()),
                    (None, None) => gtk::Label::new(None).upcast(),
                };
                self.view.add_child_at_anchor(&widget, &anchor);
            }
            buffer.insert(at, piece);
            line += piece.matches('\n').count();
        }

        // Ranges count bytes, the buffer counts characters.
        let mut places = Places { text: &rich.text, byte: 0, char: first_offset };
        for span in &rich.spans {
            let (from, to) = (places.char_at(span.range.start), places.char_at(span.range.end));
            let (from, to) = (buffer.iter_at_offset(from), buffer.iter_at_offset(to));
            self.clear_styles(&from, &to);
            if let Some(tag) = self.style_tag(&span.style) {
                buffer.apply_tag(&tag, &from, &to);
            }
        }
        for object in &rich.objects {
            let (from, to) = (places.char_at(object.range.start), places.char_at(object.range.end));
            let (from, to) = (buffer.iter_at_offset(from), buffer.iter_at_offset(to));
            self.mark_object(&object.content, &from, &to);
        }

        let count = rich.text.matches('\n').count() + 1;
        self.view.change_lines(|lines| {
            let mut new = rich.lines.clone();
            new.resize(count, Line::default());
            let first = usize::try_from(first).unwrap_or_default().min(lines.len());
            // Words put into a line do not change what the line is.
            if let (Some(new), Some(old)) = (new.first_mut(), lines.get(first))
                && (!starts_line || (count == 1 && *old != Line::default()))
            {
                *new = old.clone();
            }
            lines.splice(first..(first + 1).min(lines.len()), new);
        });
        for line in 0..i32::try_from(count).unwrap_or_default() {
            self.lay_out(first + line);
        }
        *at = buffer.iter_at_offset(places.char_at(rich.text.len()));
        self.filling.set(filling);
    }

    pub(super) fn mark_object(&self, content: &Content, from: &gtk::TextIter, to: &gtk::TextIter) {
        let tag = gtk::TextTag::new(None);
        self.buffer().tag_table().add(&tag);
        self.buffer().apply_tag(&tag, from, to);
        self.tags.borrow_mut().objects.insert(tag, content.clone());
        self.color_tags();
    }
}
