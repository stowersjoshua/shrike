//! Drawing with render nodes that are made once and used in every frame.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;

use gtk::gdk::RGBA;
use gtk::graphene::{Point, Rect};
use gtk::prelude::*;
use gtk::{gsk, pango};
use model::{Contact, ContactId};
use ui_kit::paint::{self, TextStyle};
use ui_kit::{Palette, color};

/// Text, avatars, icons and shapes kept between frames. Laying out text is by far the slowest
/// part of drawing a chart, and scrolling only moves it.
#[derive(Default)]
pub struct Ink {
    lines: RefCell<Lines>,
    avatars: RefCell<HashMap<ContactId, Option<gsk::RenderNode>>>,
    icons: RefCell<HashMap<(&'static str, u32), Option<gsk::RenderNode>>>,
    /// Shared, because renderers keep what they made of a path for as long as it is the same one.
    shapes: RefCell<HashMap<(Shape, u32), gsk::Path>>,
}

/// The texts used lately, and those used before that. Forgetting all at once would make the next
/// frame lay out everything on screen again.
#[derive(Default)]
struct Lines {
    recent: HashMap<u64, Rc<Line>>,
    older: HashMap<u64, Rc<Line>>,
}

impl Lines {
    fn get(&mut self, key: u64) -> Option<Rc<Line>> {
        if let Some(line) = self.recent.get(&key) {
            return Some(line.clone());
        }
        let line = self.older.remove(&key)?;
        self.keep(key, line.clone());
        Some(line)
    }

    fn keep(&mut self, key: u64, line: Rc<Line>) {
        if self.recent.len() >= MAX_LINES {
            self.older = std::mem::take(&mut self.recent);
        }
        self.recent.insert(key, line);
    }
}

/// One line of text in one color.
pub struct Line {
    node: Option<gsk::RenderNode>,
    pub width: f64,
    pub height: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Shape {
    Diamond,
    ArrowLeft,
    ArrowRight,
    /// The triangle before a row that can be opened.
    Closed,
    Open,
    /// The ends of a summary bar.
    TipLeft,
    TipRight,
    Dot,
}

/// About two screens; scrolling through thousands of rows must not keep all titles.
const MAX_LINES: usize = 1_000;

impl Ink {
    /// The font, the colors or the people changed.
    pub fn clear(&self) {
        self.lines.take();
        self.avatars.borrow_mut().clear();
        self.icons.borrow_mut().clear();
    }

    fn shape(&self, shape: Shape, size: f64) -> gsk::Path {
        let key = (shape, (size * 8.0) as u32);
        self.shapes.borrow_mut().entry(key).or_insert_with(|| path(shape, size as f32)).clone()
    }
}

/// Paths start at the origin and are `size` tall.
fn path(shape: Shape, size: f32) -> gsk::Path {
    let build = gsk::PathBuilder::new();
    let (half, width) = (size / 2.0, size * 0.86);
    let points: &[(f32, f32)] = match shape {
        Shape::Dot => {
            build.add_circle(&Point::new(half, half), half);
            return build.to_path();
        }
        Shape::Diamond => {
            // Slightly rounded, like the bars.
            let r = size * 0.11;
            build.move_to(half - r, r);
            build.quad_to(half, 0.0, half + r, r);
            build.line_to(size - r, half - r);
            build.quad_to(size, half, size - r, half + r);
            build.line_to(half + r, size - r);
            build.quad_to(half, size, half - r, size - r);
            build.line_to(r, half + r);
            build.quad_to(0.0, half, r, half - r);
            build.close();
            return build.to_path();
        }
        Shape::ArrowRight | Shape::Closed => &[(0.0, 0.0), (width, half), (0.0, size)],
        Shape::ArrowLeft => &[(width, 0.0), (0.0, half), (width, size)],
        Shape::Open => &[(0.0, 0.0), (size, 0.0), (half, width)],
        Shape::TipLeft => &[(0.0, 0.0), (size, 0.0), (0.0, size)],
        Shape::TipRight => &[(0.0, 0.0), (size, 0.0), (size, size)],
    };
    for (at, (x, y)) in points.iter().enumerate() {
        if at == 0 { build.move_to(*x, *y) } else { build.line_to(*x, *y) }
    }
    build.close();
    build.to_path()
}

/// Draws one layer in one frame.
pub struct Pen<'a> {
    pub snapshot: &'a gtk::Snapshot,
    pub ink: &'a Ink,
    pub palette: Rc<Palette>,
    pub widget: &'a gtk::Widget,
    /// Device pixels per pixel.
    pub density: f64,
    /// The chart has the keyboard, and the user uses it.
    pub focus: bool,
}

pub fn alpha(base: RGBA, factor: f32) -> RGBA {
    color::alpha(base, base.alpha() * factor)
}

impl Pen<'_> {
    /// To whole device pixels.
    pub fn snap(&self, value: f64) -> f64 {
        (value * self.density).round() / self.density
    }

    /// Snaps the edges and not the size, so that neighbors never leave a gap.
    pub fn area(&self, x: f64, y: f64, width: f64, height: f64) -> Rect {
        let (left, top) = (self.snap(x), self.snap(y));
        let (right, bottom) = (self.snap(x + width), self.snap(y + height));
        Rect::new(left as f32, top as f32, (right - left) as f32, (bottom - top) as f32)
    }

    pub fn rect(&self, x: f64, y: f64, width: f64, height: f64, color: RGBA) {
        self.snapshot.append_color(&color, &self.area(x, y, width, height));
    }

    pub fn round_rect(&self, area: Rect, radius: f32, color: RGBA) {
        let radius = radius.min(area.width() / 2.0).min(area.height() / 2.0);
        if radius < 1.0 {
            self.snapshot.append_color(&color, &area);
        } else {
            paint::fill(self.snapshot, area, radius, color);
        }
    }

    /// An outline around `area`, `gap` pixels away from it.
    pub fn ring(&self, area: Rect, gap: f32, radius: f32, width: f32, color: RGBA) {
        let reach = gap + width;
        paint::outline(self.snapshot, area.inset_r(-reach, -reach), radius + reach, width, color);
    }

    pub fn dashes(&self, area: Rect, radius: f32, width: f32, color: RGBA) {
        let build = gsk::PathBuilder::new();
        let inside = area.inset_r(width / 2.0, width / 2.0);
        build.add_rounded_rect(&gsk::RoundedRect::from_rect(inside, radius));
        let stroke = gsk::Stroke::builder(width).dash(&[4.0, 3.0]).build();
        self.snapshot.append_stroke(&build.to_path(), &stroke, &color);
    }

    /// `x` and `y` are the top left corner.
    pub fn shape(&self, shape: Shape, size: f64, x: f64, y: f64, color: RGBA) {
        let path = self.ink.shape(shape, size);
        self.at(x, y, || self.snapshot.append_fill(&path, gsk::FillRule::Winding, &color));
    }

    fn at(&self, x: f64, y: f64, draw: impl FnOnce()) {
        self.snapshot.save();
        self.snapshot.translate(&Point::new(self.snap(x) as f32, self.snap(y) as f32));
        draw();
        self.snapshot.restore();
    }

    pub fn clip(&self, x: f64, y: f64, width: f64, height: f64, draw: impl FnOnce()) {
        self.snapshot.push_clip(&self.area(x, y, width.max(0.0), height.max(0.0)));
        draw();
        self.snapshot.pop();
    }

    /// Separators, and with `faint` the grid of the dates.
    pub fn separator(&self, faint: bool) -> RGBA {
        let strength = match (self.palette.high_contrast, faint) {
            (true, false) => 0.5,
            (true, true) => 0.3,
            (false, false) => return self.palette.line,
            (false, true) => return alpha(self.palette.line, 0.75),
        };
        alpha(self.palette.fg, strength)
    }

    /// A line of text. It is cut off with an ellipsis at `width`, unless that is not positive.
    pub fn line(&self, text: &str, style: TextStyle, width: f64, color: RGBA) -> Rc<Line> {
        self.kept(text, style, if width > 0.0 { width as i32 } else { -1 }, false, color)
    }

    /// Text that continues on the next line where `width` ends.
    pub fn paragraph(&self, text: &str, style: TextStyle, width: f64, color: RGBA) -> Rc<Line> {
        self.kept(text, style, width as i32, true, color)
    }

    fn kept(&self, text: &str, style: TextStyle, width: i32, wrap: bool, color: RGBA) -> Rc<Line> {
        let mut hasher = DefaultHasher::new();
        (text, style, width, wrap).hash(&mut hasher);
        [color.red(), color.green(), color.blue(), color.alpha()]
            .map(f32::to_bits)
            .hash(&mut hasher);
        let key = hasher.finish();
        let known = self.ink.lines.borrow_mut().get(key);
        if let Some(line) = known {
            return line;
        }
        let line = Rc::new(self.lay_out(text, style, width, wrap, color));
        self.ink.lines.borrow_mut().keep(key, line.clone());
        line
    }

    fn lay_out(&self, text: &str, style: TextStyle, width: i32, wrap: bool, color: RGBA) -> Line {
        let layout = self.widget.create_pango_layout(Some(text));
        layout.set_single_paragraph_mode(true);
        if width > 0 {
            layout.set_width(width * pango::SCALE);
        }
        if wrap {
            layout.set_wrap(pango::WrapMode::WordChar);
        } else if width > 0 {
            layout.set_ellipsize(pango::EllipsizeMode::End);
        }
        let attributes = pango::AttrList::new();
        if matches!(style, TextStyle::Bold | TextStyle::SmallBold) {
            attributes.insert(pango::AttrInt::new_weight(pango::Weight::Semibold));
        }
        if matches!(style, TextStyle::Small | TextStyle::SmallBold) {
            attributes.insert(pango::AttrFloat::new_scale(0.88));
        }
        // Digits of one width, so that dates line up below each other.
        attributes.insert(pango::AttrFontFeatures::new("tnum"));
        layout.set_attributes(Some(&attributes));
        let (width, height) = layout.pixel_size();
        let snapshot = gtk::Snapshot::new();
        snapshot.append_layout(&layout, &color);
        Line { node: snapshot.to_node(), width: width.into(), height: height.into() }
    }

    /// Draws a line of text with its vertical middle at `middle`.
    pub fn put(&self, line: &Line, x: f64, middle: f64) {
        if let Some(node) = &line.node {
            // Whole pixels first: half of an odd height would otherwise blur the letters.
            self.at(x, middle - (line.height / 2.0).floor(), || self.snapshot.append_node(node));
        }
    }

    pub fn text(&self, text: &str, style: TextStyle, color: RGBA, x: f64, middle: f64) -> f64 {
        let line = self.line(text, style, 0.0, color);
        self.put(&line, x, middle);
        line.width
    }

    pub fn avatar(&self, contact: &Contact, x: f64, y: f64) {
        let mut avatars = self.ink.avatars.borrow_mut();
        let node = avatars.entry(contact.id).or_insert_with(|| {
            let snapshot = gtk::Snapshot::new();
            let context = self.widget.pango_context();
            paint::avatar(&snapshot, &context, (0.0, 0.0), paint::AVATAR, contact);
            snapshot.to_node()
        });
        if let Some(node) = node {
            self.at(x, y, || self.snapshot.append_node(node));
        }
    }

    pub fn icon(&self, name: &'static str, size: f64, x: f64, y: f64, color: RGBA) {
        let mut icons = self.ink.icons.borrow_mut();
        let node = icons.entry((name, size as u32)).or_insert_with(|| {
            let theme = gtk::IconTheme::for_display(&self.widget.display());
            let icon = theme.lookup_icon(
                name,
                &[],
                size as i32,
                self.widget.scale_factor(),
                self.widget.direction(),
                gtk::IconLookupFlags::FORCE_SYMBOLIC,
            );
            let snapshot = gtk::Snapshot::new();
            icon.snapshot_symbolic(&snapshot, size, size, &[color]);
            snapshot.to_node()
        });
        if let Some(node) = node {
            self.at(x, y, || self.snapshot.append_node(node));
        }
    }
}
