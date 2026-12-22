//! Drawing the shared shapes on a canvas. The widgets of this crate use the same functions.

use std::cell::RefCell;
use std::collections::HashMap;

use gtk::gdk::RGBA;
use gtk::graphene::{Point, Rect};
use gtk::prelude::*;
use gtk::{gsk, pango};
use model::{Contact, ContactId};

use crate::{Palette, color};

/// Diameter of an avatar in a list row.
pub const AVATAR: f32 = 20.0;
/// From one avatar to the next. The gap keeps the initials of everybody readable.
pub const AVATAR_STEP: f32 = AVATAR + 2.0;
/// Side of a status swatch.
pub const SWATCH: f32 = 9.0;

/// Avatar colors, dark enough for white letters. They are not status colors.
const PEOPLE: [u32; 8] =
    [0xa347ba, 0x1c71d8, 0x1f7a52, 0xc64600, 0x8a5a2b, 0x0f7c8c, 0xc01c5c, 0x5c5fc7];

/// A color that always belongs to the same person.
pub fn person_color(id: ContactId) -> RGBA {
    let at = id.0.rem_euclid(PEOPLE.len() as i64);
    let hex = usize::try_from(at).ok().and_then(|at| PEOPLE.get(at)).copied();
    color::rgba(model::Color(hex.unwrap_or(PEOPLE[0])))
}

/// A filled rectangle with round corners.
pub fn fill(snapshot: &gtk::Snapshot, rect: Rect, radius: f32, color: RGBA) {
    snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(rect, radius));
    snapshot.append_color(&color, &rect);
    snapshot.pop();
}

/// An outline inside `rect`.
pub fn outline(snapshot: &gtk::Snapshot, rect: Rect, radius: f32, width: f32, color: RGBA) {
    let shape = gsk::RoundedRect::from_rect(rect, radius);
    snapshot.append_border(&shape, &[width; 4], &[color; 4]);
}

/// The small rounded square that stands for a status. Always put the name next to it.
pub fn swatch(snapshot: &gtk::Snapshot, x: f32, y: f32, status: model::Color) {
    let rect = Rect::new(x, y, SWATCH, SWATCH);
    fill(snapshot, rect, 3.0, Palette::current().status(status));
}

/// How much room some avatars next to each other take.
pub fn avatars_width(count: usize) -> f32 {
    if count == 0 { 0.0 } else { AVATAR + (count - 1) as f32 * AVATAR_STEP }
}

/// A round avatar with initials, `size` pixels across.
pub fn avatar(
    snapshot: &gtk::Snapshot,
    context: &pango::Context,
    (x, y): (f32, f32),
    size: f32,
    contact: &Contact,
) {
    let background =
        if contact.active { person_color(contact.id) } else { color::rgba(model::Color(0x5e5c64)) };
    let radius = if contact.is_group { size * 0.3 } else { size / 2.0 };
    fill(snapshot, Rect::new(x, y, size, size), radius, background);
    let layout = pango::Layout::new(context);
    let mut font = context.font_description().unwrap_or_default();
    font.set_absolute_size(f64::from(size * 0.45) * f64::from(pango::SCALE));
    font.set_weight(pango::Weight::Bold);
    layout.set_font_description(Some(&font));
    layout.set_text(&contact.initials);
    let (_, logical) = layout.pixel_extents();
    snapshot.save();
    // Whole pixels, or the letters look blurred.
    snapshot.translate(&Point::new(
        (x + (size - logical.width() as f32) / 2.0).round(),
        (y + (size - logical.height() as f32) / 2.0).round(),
    ));
    snapshot.append_layout(&layout, &RGBA::WHITE);
    snapshot.restore();
}

/// How a piece of text looks; relative to the widget's font.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TextStyle {
    #[default]
    Body,
    Bold,
    /// 85 %, for labels in headers and next to bars.
    Small,
    SmallBold,
}

/// Text layouts kept between frames. One per canvas; laying out text is the slowest part of
/// drawing one.
#[derive(Debug, Default)]
pub struct TextCache {
    layouts: RefCell<HashMap<(String, i32, TextStyle), pango::Layout>>,
}

impl TextCache {
    /// Call it when the widget's `css_changed` runs: the font may be another one.
    pub fn clear(&self) {
        self.layouts.borrow_mut().clear();
    }

    /// A single line, cut off with an ellipsis at `width` pixels. Negative means no limit.
    pub fn line(
        &self,
        widget: &impl IsA<gtk::Widget>,
        text: &str,
        width: i32,
        style: TextStyle,
    ) -> pango::Layout {
        let key = (text.to_owned(), width, style);
        if let Some(layout) = self.layouts.borrow().get(&key) {
            return layout.clone();
        }
        let layout = widget.create_pango_layout(Some(text));
        layout.set_single_paragraph_mode(true);
        if width >= 0 {
            layout.set_width(width * pango::SCALE);
            layout.set_ellipsize(pango::EllipsizeMode::End);
        }
        let attributes = pango::AttrList::new();
        if matches!(style, TextStyle::Bold | TextStyle::SmallBold) {
            attributes.insert(pango::AttrInt::new_weight(pango::Weight::Semibold));
        }
        if matches!(style, TextStyle::Small | TextStyle::SmallBold) {
            attributes.insert(pango::AttrFloat::new_scale(0.85));
        }
        layout.set_attributes(Some(&attributes));
        let mut layouts = self.layouts.borrow_mut();
        // Scrolling through thousands of rows must not keep all of their titles.
        if layouts.len() > 4000 {
            layouts.clear();
        }
        layouts.insert(key, layout.clone());
        layout
    }

    /// Draws a line with its vertical middle at `y`, and returns its width.
    pub fn draw(
        &self,
        snapshot: &gtk::Snapshot,
        layout: &pango::Layout,
        (x, y): (f32, f32),
        color: RGBA,
    ) -> f32 {
        let (width, height) = layout.pixel_size();
        snapshot.save();
        snapshot.translate(&Point::new(x.round(), (y - height as f32 / 2.0).round()));
        snapshot.append_layout(layout, &color);
        snapshot.restore();
        width as f32
    }
}

/// A rectangle from its corner and size, in whole pixels.
pub fn pixel_rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
    let origin = Point::new(x.round() as f32, y.round() as f32);
    Rect::new(origin.x(), origin.y(), width.round() as f32, height.round() as f32)
}
