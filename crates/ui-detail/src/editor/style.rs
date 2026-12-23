//! Bold text, links and the like.

use gtk::prelude::*;
use gtk::{gdk, pango};
use markup::Style;
use ui_kit::Palette;

use super::Inner;

/// Text styles with a key and a button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Format {
    Bold,
    Italic,
    Underline,
    Strike,
    Code,
}

impl Format {
    pub(super) fn part(self, style: &mut Style) -> &mut bool {
        match self {
            Self::Bold => &mut style.bold,
            Self::Italic => &mut style.italic,
            Self::Underline => &mut style.underline,
            Self::Strike => &mut style.strike,
            Self::Code => &mut style.code,
        }
    }

    pub(crate) fn is_on(self, style: &Style) -> bool {
        *self.part(&mut style.clone())
    }
}

/// Moves a color toward the text color, so that it can be read on the background.
pub(super) fn readable(color: gdk::RGBA, text: gdk::RGBA) -> gdk::RGBA {
    let mix = |a: f32, b: f32| a * 0.65 + b * 0.35;
    gdk::RGBA::new(
        mix(color.red(), text.red()),
        mix(color.green(), text.green()),
        mix(color.blue(), text.blue()),
        1.0,
    )
}

impl Inner {
    pub(super) fn style_tag(&self, style: &Style) -> Option<gtk::TextTag> {
        if *style == Style::default() {
            return None;
        }
        let known = self.tags.borrow().styles.iter().find(|(s, _)| s == style).map(|s| s.1.clone());
        Some(known.unwrap_or_else(|| {
            let tag = gtk::TextTag::new(None);
            if style.bold {
                tag.set_weight(700);
            }
            if style.italic {
                tag.set_style(pango::Style::Italic);
            }
            if style.underline || style.link.is_some() {
                tag.set_underline(pango::Underline::Single);
            }
            tag.set_strikethrough(style.strike);
            if style.code {
                tag.set_family(Some("monospace"));
            }
            self.buffer().tag_table().add(&tag);
            self.tags.borrow_mut().styles.push((style.clone(), tag.clone()));
            self.color_tags();
            tag
        }))
    }

    /// Tags cannot use the variables of the style sheet.
    pub(super) fn color_tags(&self) {
        let palette = Palette::current();
        let link = readable(palette.accent, palette.fg);
        let tags = self.tags.borrow();
        for (style, tag) in &tags.styles {
            // Colors chosen on white paper are only readable on their own background.
            let rgba = |color: markup::Color| {
                let part = |byte: u8| f32::from(byte) / 255.0;
                gdk::RGBA::new(part(color.red), part(color.green), part(color.blue), 1.0)
            };
            let back = style.background.map(rgba);
            let text = match (style.color, style.background) {
                _ if style.link.is_some() => Some(link),
                (Some(color), Some(_)) => Some(rgba(color)),
                (Some(color), None) => Some(readable(rgba(color), palette.fg)),
                (None, Some(back)) if back.is_light() => Some(gdk::RGBA::BLACK),
                (None, Some(_)) => Some(gdk::RGBA::WHITE),
                (None, None) => None,
            };
            tag.set_foreground_rgba(text.as_ref());
            let back = back.or_else(|| style.code.then_some(palette.hover));
            tag.set_background_rgba(back.as_ref());
        }
        for (look, tag) in &tags.looks {
            tag.set_paragraph_background_rgba(look.code.then_some(palette.hover).as_ref());
        }
        for tag in tags.objects.keys() {
            tag.set_foreground_rgba(Some(&link));
            tag.set_weight(600);
        }
    }

    pub(super) fn style_of(&self, tags: &[gtk::TextTag]) -> Style {
        let known = self.tags.borrow();
        let found = known.styles.iter().find(|(_, tag)| tags.contains(tag));
        found.map(|(style, _)| style.clone()).unwrap_or_default()
    }

    pub(super) fn clear_styles(&self, start: &gtk::TextIter, end: &gtk::TextIter) {
        for (_, tag) in &self.tags.borrow().styles {
            self.buffer().remove_tag(tag, start, end);
        }
    }

    pub(super) fn current_style(&self) -> Style {
        if let Some(style) = self.next.borrow().clone() {
            return style;
        }
        match self.buffer().selection_bounds() {
            Some((from, _)) => self.style_of(&from.tags()),
            None => self.style_between(&self.cursor(), &self.cursor()),
        }
    }

    pub(super) fn toggle(&self, format: Format) {
        match self.buffer().selection_bounds() {
            Some((from, to)) => {
                let mut on = true;
                self.pieces(&from, &to, |_, _, style| on &= format.is_on(&style));
                self.remember(None);
                self.restyle(&from, &to, |style| *format.part(style) = !on);
                self.tell();
            }
            None => {
                let mut style = self.current_style();
                let part = format.part(&mut style);
                *part = !*part;
                self.next.replace(Some(style));
            }
        }
        self.moved.emit(&());
        self.view.grab_focus();
    }

    /// Goes through the parts with one style each.
    pub(super) fn pieces(
        &self,
        from: &gtk::TextIter,
        to: &gtk::TextIter,
        mut each: impl FnMut(gtk::TextIter, gtk::TextIter, Style),
    ) {
        let mut at = *from;
        while at < *to {
            let mut next = at;
            if !next.forward_to_tag_toggle(None::<&gtk::TextTag>) || next > *to {
                next = *to;
            }
            each(at, next, self.style_of(&at.tags()));
            at = next;
        }
    }

    pub(super) fn restyle(
        &self,
        from: &gtk::TextIter,
        to: &gtk::TextIter,
        change: impl Fn(&mut Style),
    ) {
        let mut pieces = Vec::new();
        self.pieces(from, to, |from, to, style| pieces.push((from, to, style)));
        for (from, to, mut style) in pieces {
            change(&mut style);
            self.clear_styles(&from, &to);
            if let Some(tag) = self.style_tag(&style) {
                self.buffer().apply_tag(&tag, &from, &to);
            }
        }
        self.view.check_again(from, to);
    }

    pub(super) fn link_range(
        &self,
    ) -> Option<(gtk::TextIter, gtk::TextIter, Option<markup::Link>)> {
        if let Some((from, to)) = self.buffer().selection_bounds() {
            return Some((from, to, self.style_of(&from.tags()).link));
        }
        let cursor = self.cursor();
        let here = self.style_of(&cursor.tags()).link;
        let link = here.or_else(|| {
            let mut before = cursor;
            before.backward_char();
            self.style_of(&before.tags()).link
        })?;
        // The whole link, although parts of it may be bold.
        let has = |at: &gtk::TextIter| self.style_of(&at.tags()).link.as_ref() == Some(&link);
        let (mut from, mut to) = (cursor, cursor);
        loop {
            let mut before = from;
            if !before.backward_char() || !has(&before) {
                break;
            }
            from = before;
        }
        while !to.is_end() && has(&to) {
            to.forward_char();
        }
        Some((from, to, Some(link)))
    }

    pub(super) fn set_link(&self, address: &str) -> Result<(), String> {
        let address = address.trim();
        let link = match address {
            "" => None,
            // What people type and copy often has no scheme.
            text => Some(
                markup::Link::new(text)
                    .or_else(|| {
                        let guess = format!("https://{text}");
                        (text.contains('.') && !text.contains([':', ' ']))
                            .then(|| markup::Link::new(&guess))
                            .flatten()
                    })
                    .ok_or("Not a web or mail address, such as https://example.org.")?,
            ),
        };
        match (self.link_range(), link) {
            (Some((from, to, _)), link) => {
                self.remember(None);
                self.restyle(&from, &to, |style| style.link.clone_from(&link));
            }
            (None, Some(link)) => {
                self.remember(None);
                let from = self.cursor().offset();
                self.filling.set(true);
                self.buffer().insert_at_cursor(address);
                self.filling.set(false);
                let style = Style { link: Some(link), ..Style::default() };
                let from = self.buffer().iter_at_offset(from);
                self.restyle(&from, &self.cursor(), |old| *old = style.clone());
                self.lay_out(from.line());
            }
            (None, None) => return Ok(()),
        }
        self.tell();
        Ok(())
    }

    /// The style for text typed between two characters: that of the one before, except that
    /// nothing is added to the end of a link.
    pub(super) fn style_between(&self, start: &gtk::TextIter, end: &gtk::TextIter) -> Style {
        let after = if end.ends_line() { Style::default() } else { self.style_of(&end.tags()) };
        if start.starts_line() {
            return Style { link: None, ..after };
        }
        let mut before = *start;
        before.backward_char();
        let mut style = self.style_of(&before.tags());
        if style.link != after.link {
            style.link = None;
        }
        style
    }
}
