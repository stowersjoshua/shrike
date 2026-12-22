//! A card. The widget and the copy under the pointer are drawn by the same function.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::gdk::RGBA;
use gtk::graphene::{Point, Rect};
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{accessible, glib, gsk, pango};
use model::{Importance, Property, SyncState};
use ui_kit::paint::{self, TextStyle};
use ui_kit::{Palette, color, describe};

use crate::cell::Shared;
use crate::facts::Facts;
use crate::measure::{Metrics, title_layout};

/// How a card stands out from the others.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Look {
    pub selected: bool,
    /// The keyboard acts on this card, and the board has the focus.
    pub cursor: bool,
    /// Being dragged; its copy is under the pointer.
    pub away: bool,
}

mod imp {
    use super::*;

    #[derive(Debug, Default)]
    pub struct Card {
        pub shared: RefCell<Option<Rc<Shared>>>,
        pub facts: RefCell<Option<Facts>>,
        pub title: RefCell<Option<pango::Layout>>,
        pub look: Cell<Look>,
        pub values: RefCell<Values>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Card {
        const NAME: &'static str = "UiBoardCard";
        type Type = super::Card;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("board-card");
            class.set_accessible_role(gtk::AccessibleRole::Option);
        }
    }

    impl ObjectImpl for Card {}

    impl WidgetImpl for Card {
        // The cell knows the size; asking for one here would only cost time.
        fn measure(&self, _: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            (0, 0, -1, -1)
        }

        fn state_flags_changed(&self, old: &gtk::StateFlags) {
            self.parent_state_flags_changed(old);
            let hover = gtk::StateFlags::PRELIGHT;
            if old.contains(hover) != self.obj().state_flags().contains(hover) {
                self.obj().queue_draw();
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            let (shared, facts) = (self.shared.borrow(), self.facts.borrow());
            let (Some(shared), Some(facts)) = (shared.as_ref(), facts.as_ref()) else { return };
            let metrics = shared.measurer.metrics();
            let title = self
                .title
                .borrow_mut()
                .get_or_insert_with(|| title_layout(&*widget, &facts.title, metrics.text_width()))
                .clone();
            let look = self.look.get();
            if look.away {
                snapshot.push_opacity(0.35);
            }
            let hover = widget.state_flags().contains(gtk::StateFlags::PRELIGHT);
            let size = (widget.width() as f32, widget.height() as f32);
            let draw = Draw { snapshot, widget: widget.upcast_ref(), shared, metrics };
            self.values.replace(draw.card(facts, &title, size, look, hover));
            if look.away {
                snapshot.pop();
            }
        }
    }
}

glib::wrapper! {
    pub struct Card(ObjectSubclass<imp::Card>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Card {
    pub fn new(shared: &Rc<Shared>) -> Self {
        let this: Self = glib::Object::new();
        this.imp().shared.replace(Some(shared.clone()));
        let weak = this.downgrade();
        describe::set_parts(&this, move || weak.upgrade().map(|c| c.part()).into_iter().collect());
        this
    }

    /// For test scripts: `card:Title`.
    fn part(&self) -> describe::Part {
        let look = self.imp().look.get();
        let states = [(look.selected, "selected"), (look.cursor, "cursor"), (look.away, "away")];
        let states: Vec<_> = states.iter().filter(|(on, _)| *on).map(|(_, name)| *name).collect();
        describe::Part {
            kind: "card",
            label: self.imp().facts.borrow().as_ref().map(|f| f.title.clone()).unwrap_or_default(),
            state: states.join(", "),
            bounds: Rect::new(0.0, 0.0, self.width() as f32, self.height() as f32),
        }
    }

    /// Where the card shows this property, if it does and was drawn already.
    pub fn place_of(&self, property: Property) -> Option<Rect> {
        let values = self.imp().values.borrow();
        let (_, from, to) = values.iter().find(|(shown, ..)| *shown == property)?;
        Some(Rect::new(*from, 0.0, to - from, self.height() as f32))
    }

    /// `title` is the layout of the title, if there is one already.
    pub fn bind(&self, facts: Facts, title: Option<pango::Layout>) {
        let imp = self.imp();
        if imp.facts.borrow().as_ref() == Some(&facts) {
            return;
        }
        if imp.facts.borrow().as_ref().map(|old| &old.title) != Some(&facts.title) {
            imp.title.replace(title);
        }
        describe::set_label(self, &facts.sentence());
        imp.facts.replace(Some(facts));
        self.queue_draw();
    }

    pub fn set_look(&self, look: Look) {
        let old = self.imp().look.replace(look);
        if old == look {
            return;
        }
        if old.selected != look.selected {
            self.update_state(&[accessible::State::Selected(Some(look.selected))]);
        }
        self.queue_draw();
    }
}

/// Where the values below the title begin and end, from the left edge of the card.
pub type Values = Vec<(Property, f32, f32)>;

/// Draws with the fonts of `widget`.
pub struct Draw<'a> {
    pub snapshot: &'a gtk::Snapshot,
    pub widget: &'a gtk::Widget,
    pub shared: &'a Shared,
    pub metrics: Metrics,
}

/// Distance between the parts of the details row.
const SPACE: f32 = 8.0;

impl Draw<'_> {
    /// Returns where the values are.
    pub fn card(
        &self,
        facts: &Facts,
        title: &pango::Layout,
        (width, height): (f32, f32),
        look: Look,
        hover: bool,
    ) -> Values {
        let palette = Palette::current();
        let rect = Rect::new(0.0, 0.0, width, height);
        let radius = self.metrics.radius;
        let card = self.background(&palette, rect, look, hover);

        let (pad_x, pad_y) = (self.metrics.pad_x as f32, self.metrics.pad_y as f32);
        self.snapshot.save();
        self.snapshot.translate(&Point::new(pad_x, pad_y));
        self.snapshot.append_layout(title, &palette.fg);
        self.snapshot.restore();
        let mut values = Values::new();
        if facts.has_details() {
            let middle = height - pad_y - self.metrics.details as f32 / 2.0;
            let (left, right) = (pad_x, width - pad_x);
            values = self.details(facts, (&palette, card), (left, right), middle.round());
        }
        if look.cursor {
            paint::outline(self.snapshot, rect, radius, 2.0, palette.accent);
        } else if look.selected {
            paint::outline(self.snapshot, rect, radius, 1.0, palette.accent);
        }
        values
    }

    /// Returns the color of the card.
    fn background(&self, palette: &Palette, rect: Rect, look: Look, hover: bool) -> RGBA {
        let radius = self.metrics.radius;
        let shape = gsk::RoundedRect::from_rect(rect, radius);
        let shade = RGBA::new(0.0, 0.0, 0.0, if palette.dark { 0.3 } else { 0.16 });
        self.snapshot.append_outset_shadow(&shape, &shade, 0.0, 1.0, 0.0, 2.0);
        let mut solid = palette.card_solid();
        if look.selected {
            solid = color::over(palette.selected, solid);
        }
        if hover {
            solid = color::over(palette.hover, solid);
        }
        paint::fill(self.snapshot, rect, radius, solid);
        if palette.high_contrast {
            paint::outline(self.snapshot, rect, radius, 1.0, palette.line);
        }
        solid
    }

    fn text(&self, text: &str, x: f32, middle: f32, width: i32, color: RGBA) -> f32 {
        let layout = self.shared.text.line(self.widget, text, width, TextStyle::Small);
        self.shared.text.draw(self.snapshot, &layout, (x, middle), color)
    }

    fn width(&self, text: &str) -> f32 {
        self.shared.text.line(self.widget, text, -1, TextStyle::Small).pixel_size().0 as f32
    }

    /// Cuts the text off only if it is longer than `room`.
    fn text_within(&self, text: &str, x: f32, middle: f32, room: f32, color: RGBA) -> f32 {
        let width = if self.width(text) > room { room as i32 } else { -1 };
        self.text(text, x, middle, width, color)
    }

    /// From the left: people, date, importance, status, parent. From the right: sync state,
    /// comments, subtasks. What does not fit is cut off or left out, the parent first.
    fn details(
        &self,
        facts: &Facts,
        (palette, card): (&Palette, RGBA),
        (left, right): (f32, f32),
        middle: f32,
    ) -> Values {
        let mut values = Values::new();
        let unit = self.metrics.unit;
        let space = SPACE * unit;
        let mut end = right;
        match facts.sync {
            SyncState::Synced => {}
            SyncState::Pending => end = self.sync(end, middle, "unsent", palette.dim, card) - space,
            SyncState::NeedsAttention => {
                end = self.sync(end, middle, "failed", palette.error, card) - space;
            }
        }
        if facts.comments > 0 {
            let text = facts.comments.to_string();
            end = self.counter(end, middle, COMMENT, &text, palette.dim) - space;
        }
        if let Some((done, all)) = facts.subtasks {
            end =
                self.counter(end, middle, SUBTASKS, &format!("{done}/{all}"), palette.dim) - space;
        }

        let mut x = left;
        let size = (paint::AVATAR * unit).round();
        let step = (paint::AVATAR_STEP * unit).round();
        let context = self.widget.pango_context();
        for (at, person) in facts.people.iter().enumerate() {
            let at = (x + at as f32 * step, middle - (size / 2.0).round());
            paint::avatar(self.snapshot, &context, at, size, person);
        }
        if let Some(last) = facts.people.len().checked_sub(1) {
            x += last as f32 * step + size + space;
        }
        if facts.more_people > 0 {
            x -= space / 2.0;
            x += self.text(&format!("+{}", facts.more_people), x, middle, -1, palette.dim) + space;
        }
        if x > left {
            values.push((Property::Assignees, left, x));
        }
        if let Some(due) = &facts.due {
            // The red of the style is made for shapes; small text needs more contrast.
            let red = color::readable(palette.error, card, 4.5);
            let color = if due.overdue { red } else { palette.dim };
            let from = x;
            x += self.text(&due.text, x, middle, -1, color) + space;
            values.push((Property::Due, from, x));
        }
        let arrow = match facts.importance {
            Importance::High => Some((HIGH, palette.today)),
            Importance::Low => Some((LOW, palette.dim)),
            Importance::Normal => None,
        };
        if let Some((shape, color)) = arrow {
            let color = color::readable(color, card, 3.0);
            let from = x;
            x += self.icon(shape, x, middle, 1.7, color) + space;
            values.push((Property::Importance, from, x));
        }
        if let Some((name, color)) = &facts.status {
            let swatch = paint::SWATCH;
            let room = end - x - swatch - 5.0 * unit;
            if room > 24.0 * unit {
                let from = x;
                paint::swatch(self.snapshot, x, (middle - swatch / 2.0).round(), *color);
                x += swatch + 5.0 * unit;
                x += self.text_within(name, x, middle, room, palette.dim) + space;
                values.push((Property::Status, from, x));
            }
        }
        if let Some(parent) = &facts.parent {
            let icon = 12.0 * unit;
            let room = end - x - icon - 3.0 * unit;
            if room > 40.0 * unit {
                x += self.icon(PARENT, x, middle, 1.2, palette.dim) + 3.0 * unit;
                self.text_within(parent, x, middle, room, palette.dim);
            }
        }
        values
    }

    /// Returns where it begins.
    fn sync(&self, end: f32, middle: f32, word: &str, color: RGBA, card: RGBA) -> f32 {
        let color = color::readable(color::over(color, card), card, 4.5);
        let unit = self.metrics.unit;
        let x = end - self.width(word);
        self.text(word, x, middle, -1, color);
        let dot = 6.0 * unit;
        let x = x - 4.0 * unit - dot;
        paint::fill(self.snapshot, Rect::new(x, middle - dot / 2.0, dot, dot), dot / 2.0, color);
        x
    }

    /// Returns where it begins.
    fn counter(&self, end: f32, middle: f32, shape: &str, text: &str, color: RGBA) -> f32 {
        let unit = self.metrics.unit;
        let x = end - self.width(text);
        self.text(text, x, middle, -1, color);
        let x = x - 15.0 * unit;
        self.icon(shape, x, middle, 1.2, color);
        x
    }

    /// Strokes a shape that is drawn in a square of 12 units, and returns its width.
    fn icon(&self, shape: &str, x: f32, middle: f32, line: f32, color: RGBA) -> f32 {
        let unit = self.metrics.unit;
        let Ok(path) = gsk::Path::parse(shape) else { return 0.0 };
        let stroke = gsk::Stroke::builder(line)
            .line_cap(gsk::LineCap::Round)
            .line_join(gsk::LineJoin::Round)
            .build();
        self.snapshot.save();
        self.snapshot.translate(&Point::new(x.round(), (middle - 6.0 * unit).round()));
        self.snapshot.scale(unit, unit);
        self.snapshot.append_stroke(&path, &stroke, &color);
        self.snapshot.restore();
        12.0 * unit
    }
}

const COMMENT: &str = "M 3 2 L 9 2 Q 11 2 11 4 L 11 6.5 Q 11 8.5 9 8.5 L 6 8.5 L 3.5 10.8 L 3.5 8.5 L 3 8.5 Q 1 8.5 1 6.5 L 1 4 Q 1 2 3 2 Z";
const SUBTASKS: &str =
    "M 2 2 L 2 8 Q 2 9.5 3.5 9.5 L 5 9.5 M 2 4.5 L 5 4.5 M 7.5 4.5 L 11 4.5 M 7.5 9.5 L 11 9.5";
const PARENT: &str = "M 2.5 2 L 2.5 5.5 Q 2.5 7.5 4.5 7.5 L 10 7.5 M 7.5 5 L 10 7.5 L 7.5 10";
const HIGH: &str = "M 6 10 L 6 2 M 2.8 5.2 L 6 2 L 9.2 5.2";
const LOW: &str = "M 6 2 L 6 10 M 2.8 6.8 L 6 10 L 9.2 6.8";
