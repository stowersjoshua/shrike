//! Sizes of cards. The height of a card depends on how its title wraps, and wrapping thousands of
//! titles takes too long for one frame. So heights are estimated first and measured exactly when a
//! card comes into view, or when there is nothing else to do.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use gtk::pango;
use gtk::prelude::*;
use model::TaskId;
use ui_kit::Density;

pub const MAX_LINES: u8 = 3;
/// Several large folders.
const MANY: usize = 20_000;

/// All lengths in pixels. They grow with the text.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Metrics {
    /// 1.0 at the default text size.
    pub unit: f32,
    pub card_width: i32,
    pub pad_x: i32,
    pub pad_y: i32,
    /// Between cards.
    pub gap: i32,
    /// One line of a title in Latin letters. Other scripts can need more.
    pub line: i32,
    /// The row with avatars and the date, and the space above it.
    pub details: i32,
    pub details_gap: i32,
    pub radius: f32,
}

impl Metrics {
    pub fn new(widget: &impl IsA<gtk::Widget>, density: Density) -> Self {
        let layout = widget.create_pango_layout(Some("Ag"));
        let font = widget.pango_context().font_description().unwrap_or_default();
        let size = font.size() as f32 / pango::SCALE as f32;
        let pixels = if font.is_size_absolute() { size } else { size * 96.0 / 72.0 };
        // The design is drawn for 13 pixels.
        let unit = (pixels / 13.0).clamp(0.6, 4.0);
        let scaled = |length: f32| (length * unit).round() as i32;
        let comfortable = density == Density::Comfortable;
        Self {
            unit,
            card_width: scaled(256.0),
            pad_x: scaled(10.0),
            pad_y: scaled(if comfortable { 12.0 } else { 9.0 }),
            gap: scaled(if comfortable { 9.0 } else { 7.0 }),
            line: layout.pixel_size().1,
            details: scaled(20.0),
            details_gap: scaled(if comfortable { 8.0 } else { 6.0 }),
            radius: 9.0 * unit,
        }
    }

    pub fn text_width(&self) -> i32 {
        self.card_width - 2 * self.pad_x
    }

    /// Of a card whose title is this high.
    pub fn height(&self, title: i32, details: bool) -> i32 {
        let below = if details { self.details_gap + self.details } else { 0 };
        2 * self.pad_y + title + below
    }
}

/// The title as it is drawn: wrapped, and cut off after the last line.
pub fn title_layout(widget: &impl IsA<gtk::Widget>, title: &str, width: i32) -> pango::Layout {
    let title = title.replace(['\n', '\r', '\u{2028}', '\u{2029}'], " ");
    let layout = widget.create_pango_layout(Some(&title));
    layout.set_width(width * pango::SCALE);
    layout.set_wrap(pango::WrapMode::WordChar);
    layout.set_ellipsize(pango::EllipsizeMode::End);
    layout.set_height(-i32::from(MAX_LINES));
    layout
}

/// Measures titles and remembers their heights.
#[derive(Debug, Default)]
pub struct Measurer {
    metrics: Cell<Metrics>,
    known: RefCell<HashMap<TaskId, (u64, i32)>>,
    /// Width of single characters, for the estimate.
    widths: RefCell<HashMap<char, f32>>,
}

/// Height of a title, and whether it was measured rather than estimated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Title {
    pub height: i32,
    pub exact: bool,
}

impl Measurer {
    pub fn metrics(&self) -> Metrics {
        self.metrics.get()
    }

    /// Returns whether sizes changed, so that everything has to be laid out again.
    pub fn set_metrics(&self, metrics: Metrics) -> bool {
        let old = self.metrics.replace(metrics);
        if (old.unit, old.line, old.card_width) != (metrics.unit, metrics.line, metrics.card_width)
        {
            self.known.borrow_mut().clear();
            self.widths.borrow_mut().clear();
        }
        old != metrics
    }

    pub fn estimate(&self, widget: &impl IsA<gtk::Widget>, id: TaskId, title: &str) -> Title {
        if let Some((known, height)) = self.known.borrow().get(&id)
            && *known == hash(title)
        {
            return Title { height: *height, exact: true };
        }
        let mut widths = self.widths.borrow_mut();
        let mut width_of = |c: char| {
            *widths.entry(c).or_insert_with(|| {
                let layout = widget.create_pango_layout(Some(c.encode_utf8(&mut [0; 4])));
                layout.size().0 as f32 / pango::SCALE as f32
            })
        };
        let metrics = self.metrics.get();
        let lines = wrap(title, metrics.text_width() as f32, &mut width_of);
        Title { height: i32::from(lines) * metrics.line, exact: false }
    }

    pub fn exact(&self, widget: &impl IsA<gtk::Widget>, id: TaskId, title: &str) -> i32 {
        self.exact_with_layout(widget, id, title).0
    }

    /// Also returns the layout if one had to be made, because making one takes a while and the
    /// card needs the same.
    pub fn exact_with_layout(
        &self,
        widget: &impl IsA<gtk::Widget>,
        id: TaskId,
        title: &str,
    ) -> (i32, Option<pango::Layout>) {
        let hash = hash(title);
        if let Some((known, height)) = self.known.borrow().get(&id)
            && *known == hash
        {
            return (*height, None);
        }
        let layout = title_layout(widget, title, self.metrics.get().text_width());
        let height = layout.pixel_size().1;
        self.known.borrow_mut().insert(id, (hash, height));
        (height, Some(layout))
    }

    /// The height that was measured last.
    pub fn known(&self, id: TaskId) -> Option<i32> {
        self.known.borrow().get(&id).map(|(_, height)| *height)
    }

    /// Starts over once many tasks are known, most of them from folders seen long ago.
    pub fn forget_many(&self) {
        let mut known = self.known.borrow_mut();
        if known.len() > MANY {
            known.clear();
        }
    }
}

fn hash(title: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    title.hash(&mut hasher);
    hasher.finish()
}

/// Breaks at spaces like the real layout, but ignores kerning and other scripts' rules.
fn wrap(title: &str, width: f32, width_of: &mut impl FnMut(char) -> f32) -> u8 {
    let (mut lines, mut used) = (1_u8, 0.0_f32);
    for word in title.split(' ') {
        let word_width: f32 = word.chars().map(&mut *width_of).sum();
        let space = if used > 0.0 { width_of(' ') } else { 0.0 };
        if used + space + word_width <= width {
            used += space + word_width;
            continue;
        }
        if used > 0.0 {
            lines += 1;
        }
        // A word that is longer than a line is broken anywhere.
        used = word_width;
        while used > width && lines < MAX_LINES {
            lines += 1;
            used -= width;
        }
        if lines >= MAX_LINES {
            return MAX_LINES;
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_wrap_at_spaces_up_to_three_lines() {
        let lines = |title: &str| wrap(title, 10.0, &mut |_| 1.0);
        assert_eq!(lines(""), 1);
        assert_eq!(lines("ten letter"), 1);
        assert_eq!(lines("ten letters"), 2);
        assert_eq!(lines("aaaaaaaaaaaaaaaaaaaa"), 2);
        assert_eq!(lines("one two three four five six seven eight nine"), 3);
    }
}
