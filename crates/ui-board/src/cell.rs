//! The cards of one column in one lane.
//!
//! A `GtkListView` always keeps about 200 rows, which would be 2,000 cards on a wide board, and it
//! can neither say where a card is nor show a gap between two of them. This list has widgets only
//! for the cards that can be seen, and knows the place of all others from [`Metrics`].
//!
//! [`Metrics`]: crate::measure::Metrics

use std::cell::{Cell as Value, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gtk::graphene::{Point, Rect};
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{glib, gsk, pango};
use model::TaskId;
use ui_kit::paint::{self, TextCache};
use ui_kit::{Palette, ViewContext, color, describe};

use crate::card::{Card, Look};
use crate::facts::Source;
use crate::measure::Measurer;
use crate::page::Spot;

/// Cards this far outside of the visible part exist already, so that scrolling finds them ready.
const AHEAD: i32 = 160;

/// What all cells and cards of a board use together.
#[derive(Debug)]
pub struct Shared {
    pub context: ViewContext,
    pub source: Source,
    pub measurer: Measurer,
    pub text: TextCache,
    /// The card the keyboard acts on. A task can have cards in several columns and lanes.
    pub cursor: RefCell<Option<(TaskId, Spot)>>,
    /// Whether the board has the keyboard focus.
    pub focused: Value<bool>,
    /// Dragged cards and where each was taken from.
    pub away: RefCell<HashMap<TaskId, Spot>>,
}

impl Shared {
    fn look(&self, id: TaskId, spot: &Spot) -> Look {
        let cursor = self.cursor.borrow();
        let is_cursor = cursor.as_ref().is_some_and(|(task, at)| *task == id && at == spot);
        Look {
            selected: self.context.selection.contains(id),
            cursor: is_cursor && self.focused.get(),
            away: self.away.borrow().get(&id) == Some(spot),
        }
    }
}

/// A card that may have no widget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Item {
    pub id: TaskId,
    pub lines: u8,
    /// Whether `lines` was counted and not estimated.
    pub exact: bool,
    pub details: bool,
}

mod imp {
    use super::*;

    #[derive(Debug, Default)]
    pub struct Cell {
        pub shared: RefCell<Option<Rc<Shared>>>,
        pub spot: RefCell<Option<Spot>>,
        pub items: RefCell<Vec<Item>>,
        /// Upper edge of every card, and of the one that would come after the last.
        pub tops: RefCell<Vec<i32>>,
        pub live: RefCell<HashMap<TaskId, Card>>,
        /// Cards without a task, still children but not shown.
        pub spare: RefCell<Vec<Card>>,
        pub sideways: glib::WeakRef<gtk::ScrolledWindow>,
        pub upright: glib::WeakRef<gtk::ScrolledWindow>,
        /// Where dragged cards would go: before this card, and how much room is made there.
        pub slot: Value<Option<(usize, i32)>>,
        /// Why nothing can be dropped here. Empty if that is said elsewhere.
        pub refusal: RefCell<Option<String>>,
        /// Shown while there are no cards.
        pub hint: RefCell<String>,
        pub resizing: Value<bool>,
        /// The tasks may have changed, so cards that stay in view have to look again.
        pub dirty: Value<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Cell {
        const NAME: &'static str = "UiBoardCell";
        type Type = super::Cell;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("board-cell");
            class.set_accessible_role(gtk::AccessibleRole::Group);
        }
    }

    impl ObjectImpl for Cell {
        fn dispose(&self) {
            for (_, card) in self.live.take() {
                card.unparent();
            }
            for card in self.spare.take() {
                card.unparent();
            }
        }
    }

    impl WidgetImpl for Cell {
        fn measure(&self, orientation: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            let length = match (orientation, self.shared.borrow().as_ref()) {
                (_, None) => 0,
                (gtk::Orientation::Horizontal, Some(shared)) => {
                    shared.measurer.metrics().card_width
                }
                (_, Some(_)) => self.obj().content_height(),
            };
            (length, length, -1, -1)
        }

        fn size_allocate(&self, width: i32, _: i32, _: i32) {
            self.obj().populate(width);
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let refusal = self.refusal.borrow();
            if refusal.is_some() {
                snapshot.push_opacity(0.3);
            }
            self.parent_snapshot(snapshot);
            if refusal.is_some() {
                snapshot.pop();
            }
            let widget = self.obj();
            if let Some(reason) = refusal.as_ref() {
                widget.draw_refusal(snapshot, reason);
            } else if let Some(slot) = widget.slot_rect() {
                widget.draw_slot(snapshot, slot);
            } else if self.items.borrow().is_empty() && !self.hint.borrow().is_empty() {
                widget.draw_hint(snapshot, &self.hint.borrow());
            }
        }
    }
}

glib::wrapper! {
    pub struct Cell(ObjectSubclass<imp::Cell>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Cell {
    /// `sideways` and `upright` are what scrolls the cell. It asks them what can be seen.
    pub fn new(
        shared: &Rc<Shared>,
        spot: Spot,
        sideways: &gtk::ScrolledWindow,
        upright: &gtk::ScrolledWindow,
    ) -> Self {
        let this: Self = glib::Object::new();
        let imp = this.imp();
        imp.shared.replace(Some(shared.clone()));
        imp.spot.replace(Some(spot));
        imp.tops.replace(vec![0]);
        imp.sideways.set(Some(sideways));
        imp.upright.set(Some(upright));
        for adjustment in [sideways.hadjustment(), upright.vadjustment()] {
            let look_again = {
                let weak = this.downgrade();
                move |_: &gtk::Adjustment| {
                    if let Some(this) = weak.upgrade() {
                        this.queue_allocate();
                    }
                }
            };
            let scrolled = adjustment.connect_value_changed(look_again.clone());
            // The window became larger.
            let resized = adjustment.connect_page_size_notify(look_again);
            let handlers = RefCell::new(vec![scrolled, resized]);
            this.connect_destroy(move |_| {
                for handler in handlers.take() {
                    adjustment.disconnect(handler);
                }
            });
        }
        let weak = this.downgrade();
        describe::set_parts(&this, move || {
            weak.upgrade().map(|cell| cell.parts()).unwrap_or_default()
        });
        this
    }

    /// The marks between and over the cards, for test scripts.
    fn parts(&self) -> Vec<describe::Part> {
        let imp = self.imp();
        let mut parts = Vec::new();
        let width = self.width() as f32;
        if let Some(reason) = imp.refusal.borrow().as_ref() {
            let bounds = Rect::new(0.0, self.seen_from(), width, 40.0);
            let label = reason.clone();
            parts.push(describe::Part { kind: "refusal", label, state: String::new(), bounds });
        } else if let (Some((index, _)), Some(bounds)) = (imp.slot.get(), self.slot_rect()) {
            let label = index.to_string();
            parts.push(describe::Part { kind: "drop", label, state: String::new(), bounds });
        }
        parts
    }

    pub fn ids(&self) -> Vec<TaskId> {
        self.imp().items.borrow().iter().map(|item| item.id).collect()
    }

    pub fn len(&self) -> usize {
        self.imp().items.borrow().len()
    }

    pub fn id_at(&self, index: usize) -> Option<TaskId> {
        self.imp().items.borrow().get(index).map(|item| item.id)
    }

    pub fn find(&self, id: TaskId) -> Option<usize> {
        self.imp().items.borrow().iter().position(|item| item.id == id)
    }

    /// Where a card is, seen or not.
    pub fn rect(&self, index: usize) -> Option<Rect> {
        let imp = self.imp();
        let shared = imp.shared.borrow();
        let metrics = shared.as_ref()?.measurer.metrics();
        let item = *imp.items.borrow().get(index)?;
        let top = *imp.tops.borrow().get(index)?;
        let top = top + self.pushed(index);
        let height = metrics.height(item.lines, item.details);
        // In a wide window cards are wider than they ask for.
        let width = self.width().max(metrics.card_width);
        Some(Rect::new(0.0, top as f32, width as f32, height as f32))
    }

    /// The card at this height, or `None` between two cards.
    pub fn index_at(&self, y: f32) -> Option<usize> {
        let index = self.above(y as i32)?;
        let rect = self.rect(index)?;
        (y >= rect.y() && y < rect.y() + rect.height()).then_some(index)
    }

    /// The gap into which something at this height would be dropped.
    pub fn gap_at(&self, y: f32) -> usize {
        if let (Some((index, _)), Some(slot)) = (self.imp().slot.get(), self.slot_rect())
            && y >= slot.y()
            && y < slot.y() + slot.height()
        {
            return index;
        }
        let Some(index) = self.above(y as i32) else { return 0 };
        match self.rect(index) {
            Some(rect) if y >= rect.y() + rect.height() / 2.0 => index + 1,
            _ => index,
        }
    }

    /// The last card that begins above this height.
    fn above(&self, y: i32) -> Option<usize> {
        let len = self.len();
        let tops = self.imp().tops.borrow();
        let y = match self.slot_rect() {
            // Below the slot everything is that much lower.
            Some(slot) if y as f32 >= slot.y() => {
                y - self.imp().slot.get().map_or(0, |(_, room)| room)
            }
            _ => y,
        };
        let after = tops[..len].partition_point(|top| *top <= y);
        after.checked_sub(1).or((len > 0).then_some(0))
    }

    /// Height of all cards.
    pub fn content_height(&self) -> i32 {
        let imp = self.imp();
        let shared = imp.shared.borrow();
        let Some(shared) = shared.as_ref() else { return 0 };
        let metrics = shared.measurer.metrics();
        // Room for one line of cards, so that there is something to drop on.
        let least = metrics.height(1, true);
        let room = imp.slot.get().map_or(0, |(_, room)| room);
        let cards = imp.tops.borrow().last().copied().unwrap_or(0);
        // Space below the last card, for its shadow.
        (cards + room - metrics.gap + 4).max(least)
    }

    /// Replaces the cards. Those that stay keep their widgets.
    pub fn set_items(&self, items: Vec<Item>) {
        if *self.imp().items.borrow() == items {
            return;
        }
        let before = self.content_height();
        self.imp().items.replace(items);
        self.place(0);
        if self.content_height() == before {
            self.queue_allocate();
        } else {
            self.queue_resize();
        }
    }

    /// Finds the upper edges again, from this card on.
    fn place(&self, from: usize) {
        let imp = self.imp();
        let shared = imp.shared.borrow();
        let Some(shared) = shared.as_ref() else { return };
        let metrics = shared.measurer.metrics();
        let items = imp.items.borrow();
        let mut tops = imp.tops.borrow_mut();
        tops.resize(items.len() + 1, 0);
        let mut top = if from == 0 { 0 } else { tops[from] };
        for (index, item) in items.iter().enumerate().skip(from) {
            tops[index] = top;
            top += metrics.height(item.lines, item.details) + metrics.gap;
        }
        tops[items.len()] = top;
    }

    /// Sizes or fonts changed.
    pub fn remeasure(&self) {
        self.place(0);
        self.queue_resize();
    }

    /// The part of the cell that can be seen, from top to bottom.
    fn seen(&self) -> Option<(i32, i32)> {
        let imp = self.imp();
        let (sideways, upright) = (imp.sideways.upgrade()?, imp.upright.upgrade()?);
        let x = self.compute_point(&sideways, &Point::zero())?.x();
        let near = -AHEAD as f32;
        if x > sideways.width() as f32 - near || x + (self.width() as f32) < near {
            return None;
        }
        let y = self.compute_point(&upright, &Point::zero())?.y();
        Some((-y as i32, upright.height() - y as i32))
    }

    fn seen_from(&self) -> f32 {
        self.seen().map_or(0.0, |(from, _)| from.max(0) as f32)
    }

    /// Gives every card in view a widget and takes it from those that are not.
    fn populate(&self, width: i32) {
        let imp = self.imp();
        let shared = imp.shared.borrow();
        let (Some(shared), Some(spot)) = (shared.as_ref(), imp.spot.borrow().clone()) else {
            return;
        };
        let metrics = shared.measurer.metrics();
        let dirty = imp.dirty.replace(false);
        let mut old = imp.live.take();
        let mut live = HashMap::with_capacity(old.len());
        let mut placed = Vec::new();
        let mut moved = None;
        if let Some((from, to)) = self.seen()
            && let Some(first) = self.above(from - AHEAD)
        {
            let mut items = imp.items.borrow_mut();
            let mut top = imp.tops.borrow()[first];
            let slot = imp.slot.get();
            if slot.is_some_and(|(index, _)| index < first) {
                top += self.pushed(first);
            }
            for (index, item) in items.iter_mut().enumerate().skip(first) {
                if let Some((_, room)) = slot.filter(|(at, _)| *at == index) {
                    top += room;
                }
                if top > to + AHEAD {
                    break;
                }
                if !dirty && let Some(card) = old.remove(&item.id) {
                    let height = metrics.height(item.lines, item.details);
                    placed.push((item.id, None, Some(card), top, height));
                    top += height + metrics.gap;
                    continue;
                }
                let Some(facts) = shared.source.facts(item.id) else {
                    // Deleted during a drag. The board holds still, so its place stays empty.
                    top += metrics.height(item.lines, item.details) + metrics.gap;
                    continue;
                };
                let (lines, title) = shared.measurer.exact_with_layout(self, item.id, &facts.title);
                let details = facts.has_details();
                if (lines, details) != (item.lines, item.details) {
                    moved = moved.or(Some(index));
                }
                *item = Item { lines, details, exact: true, ..*item };
                let height = metrics.height(lines, details);
                let card = old.remove(&item.id);
                placed.push((item.id, Some((facts, title)), card, top, height));
                top += height + metrics.gap;
            }
        }
        // Cards that went out of view serve those that came in.
        let mut spare = imp.spare.borrow_mut();
        spare.extend(old.into_values());
        for (id, facts, card, top, height) in placed {
            let card = card.or_else(|| spare.pop()).unwrap_or_else(|| {
                let card = Card::new(shared);
                card.set_parent(self);
                card
            });
            if let Some((facts, title)) = facts {
                card.bind(facts, title);
            }
            card.set_look(shared.look(id, &spot));
            card.set_child_visible(true);
            card.allocate(
                width,
                height,
                -1,
                Some(gsk::Transform::new().translate(&Point::new(0.0, top as f32))),
            );
            live.insert(id, card);
        }
        for card in spare.iter() {
            card.set_child_visible(false);
        }
        imp.live.replace(live);
        if let Some(index) = moved {
            let before = self.content_height();
            self.place(index);
            if self.content_height() != before {
                self.resize_later();
            }
        }
    }

    /// Asking for another size does nothing while the size is being given.
    fn resize_later(&self) {
        if self.imp().resizing.replace(true) {
            return;
        }
        let weak = self.downgrade();
        glib::idle_add_local_full(glib::Priority::HIGH, move || {
            if let Some(this) = weak.upgrade() {
                this.imp().resizing.set(false);
                this.queue_resize();
            }
            glib::ControlFlow::Break
        });
    }

    /// The selection, the cursor or the focus changed.
    pub fn update_looks(&self) {
        let imp = self.imp();
        let (shared, spot) = (imp.shared.borrow(), imp.spot.borrow());
        let (Some(shared), Some(spot)) = (shared.as_ref(), spot.as_ref()) else { return };
        for (id, card) in imp.live.borrow().iter() {
            card.set_look(shared.look(*id, spot));
        }
    }

    /// Reads the tasks in view again.
    pub fn refresh(&self) {
        self.imp().dirty.set(true);
        self.queue_allocate();
    }

    pub fn items(&self) -> Vec<Item> {
        self.imp().items.borrow().clone()
    }

    /// Tasks whose cards have a widget now.
    pub fn live(&self) -> Vec<TaskId> {
        self.imp().live.borrow().keys().copied().collect()
    }

    /// The widget of a card, if it is in view.
    pub fn card(&self, id: TaskId) -> Option<Card> {
        self.imp().live.borrow().get(&id).cloned()
    }

    /// Makes room for something of this height before a card, or closes the gap again.
    pub fn set_slot(&self, slot: Option<(usize, i32)>) {
        let slot = slot.map(|(index, height)| (index.min(self.len()), height + self.gap() as i32));
        if self.imp().slot.replace(slot) != slot {
            self.queue_resize();
            self.queue_allocate();
            self.queue_draw();
        }
    }

    /// How much lower a card is because of the slot.
    fn pushed(&self, index: usize) -> i32 {
        self.imp().slot.get().filter(|(at, _)| *at <= index).map_or(0, |(_, room)| room)
    }

    fn slot_rect(&self) -> Option<Rect> {
        let (index, room) = self.imp().slot.get()?;
        let top = self.imp().tops.borrow().get(index).copied()?;
        Some(Rect::new(0.0, top as f32, self.width() as f32, room as f32 - self.gap()))
    }

    /// Fades the cards and says why nothing can be dropped here.
    pub fn set_refusal(&self, reason: Option<&str>) {
        if self.imp().refusal.borrow().as_deref() != reason {
            self.imp().refusal.replace(reason.map(str::to_owned));
            self.queue_draw();
        }
    }

    pub fn set_hint(&self, hint: &str) {
        if *self.imp().hint.borrow() != hint {
            self.imp().hint.replace(hint.to_owned());
            self.queue_draw();
        }
    }

    fn gap(&self) -> f32 {
        self.imp().shared.borrow().as_ref().map_or(0.0, |s| s.measurer.metrics().gap as f32)
    }

    fn draw_slot(&self, snapshot: &gtk::Snapshot, slot: Rect) {
        let accent = Palette::current().accent;
        paint::fill(snapshot, slot, 9.0, color::alpha(accent, 0.25));
        paint::outline(snapshot, slot, 9.0, 2.0, accent);
    }

    fn draw_refusal(&self, snapshot: &gtk::Snapshot, reason: &str) {
        let palette = Palette::current();
        if reason.is_empty() {
            return;
        }
        let pad = 10.0;
        let width = self.width() as f32;
        let layout = self.wrapped(reason, width - 2.0 * pad, pango::Alignment::Left);
        let height = layout.pixel_size().1 as f32 + 2.0 * pad;
        let rect = Rect::new(0.0, self.seen_from(), width, height);
        paint::fill(snapshot, rect, 9.0, palette.card_solid());
        paint::outline(snapshot, rect, 9.0, 1.0, color::alpha(palette.fg, 0.35));
        snapshot.save();
        snapshot.translate(&Point::new(pad, rect.y() + pad));
        snapshot.append_layout(&layout, &palette.fg);
        snapshot.restore();
    }

    fn draw_hint(&self, snapshot: &gtk::Snapshot, hint: &str) {
        let layout = self.wrapped(hint, self.width() as f32 - 24.0, pango::Alignment::Center);
        snapshot.save();
        snapshot.translate(&Point::new(12.0, 10.0));
        snapshot.append_layout(&layout, &Palette::current().dim);
        snapshot.restore();
    }

    fn wrapped(&self, text: &str, width: f32, align: pango::Alignment) -> pango::Layout {
        let layout = self.create_pango_layout(Some(text));
        layout.set_width(width as i32 * pango::SCALE);
        layout.set_wrap(pango::WrapMode::WordChar);
        layout.set_alignment(align);
        let attributes = pango::AttrList::new();
        attributes.insert(pango::AttrFloat::new_scale(0.92));
        layout.set_attributes(Some(&attributes));
        layout
    }
}
