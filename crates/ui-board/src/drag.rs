//! A drag with the pointer, from press to drop.
//!
//! It is not GTK's drag and drop, which hands the pointer to the window system: that knows
//! nothing of gaps between cards, cannot scroll the board, and tells no reasons.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::graphene::Point;
use gtk::prelude::*;
use gtk::{gdk, glib};
use model::TaskId;
use ui_kit::format;

use crate::board::Board;
use crate::moves::{Moving, SETTLE};
use crate::page::{Page, Place, Spot};

/// Near this many pixels from an edge the board scrolls.
const EDGE_X: f64 = 56.0;
const EDGE_Y: f64 = 48.0;
/// Pixels per second right at the edge.
const SPEED: f64 = 1400.0;

/// Cards that are being dragged, or were just dropped and wait for the data to follow.
pub struct Drag {
    moving: Vec<Moving>,
    /// Where the drag began and where the pointer is now.
    from: (f64, f64),
    at: (f64, f64),
    origin: Place,
    /// The card under the pointer.
    lead: TaskId,
    grip: (f64, f64),
    /// What the pointer was over when the target was worked out: with many cards that takes too
    /// long to do for every movement.
    over: Option<(Place, usize)>,
    target: Option<Target>,
    pub dropped: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct Target {
    place: Place,
    /// The gap between two cards, if there is an order.
    gap: Option<usize>,
    refusal: Option<String>,
}

/// A press that may become a drag. It holds the card and not its place, because others may come or
/// go before the pointer moves.
#[derive(Clone, Debug)]
struct Press {
    id: TaskId,
    spot: Spot,
    at: (f64, f64),
    /// From the corner of the card to the pointer.
    grip: (f64, f64),
}

pub fn install(board: &Rc<Board>) {
    let pressed: Rc<RefCell<Option<Press>>> = Rc::default();
    install_click(board, &pressed);
    let gesture = gtk::GestureDrag::builder().button(gdk::BUTTON_PRIMARY).build();
    let weak = Rc::downgrade(board);
    gesture.connect_drag_update(move |gesture, dx, dy| {
        let Some(board) = weak.upgrade() else { return };
        let from = board.drag.borrow().as_ref().filter(|drag| !drag.dropped).map(|drag| drag.from);
        if let Some((x, y)) = from {
            board.drag_to((x + dx, y + dy));
        } else if board.root.drag_check_threshold(0, 0, dx as i32, dy as i32)
            && let Some(press) = pressed.take()
        {
            // The click that began here is none.
            gesture.set_state(gtk::EventSequenceState::Claimed);
            let (x, y) = press.at;
            board.start_drag(&press);
            board.drag_to((x + dx, y + dy));
        }
    });
    let weak = Rc::downgrade(board);
    gesture.connect_drag_end(move |_, _, _| {
        if let Some(board) = weak.upgrade() {
            board.drop_cards();
        }
    });
    // The window lost the pointer, for example to a dialog.
    let weak = Rc::downgrade(board);
    gesture.connect_cancel(move |_, _| {
        if let Some(board) = weak.upgrade() {
            board.cancel_drag();
        }
    });
    board.root.add_controller(gesture);

    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = Rc::downgrade(board);
    keys.connect_key_pressed(move |_, key, _, _| {
        let Some(board) = weak.upgrade() else { return glib::Propagation::Proceed };
        let dragging = board.drag.borrow().as_ref().is_some_and(|drag| !drag.dropped);
        if key == gdk::Key::Escape && dragging {
            board.cancel_drag();
            return glib::Propagation::Stop;
        }
        // Other keys would act on the cards that are in the air.
        if dragging { glib::Propagation::Stop } else { glib::Propagation::Proceed }
    });
    board.root.add_controller(keys);
}

/// Selecting and opening. A press on one of several selected cards may be the beginning of a drag
/// of all of them, so it selects that one only when it turns out to be a click.
fn install_click(board: &Rc<Board>, pressed: &Rc<RefCell<Option<Press>>>) {
    let click = gtk::GestureClick::builder().button(gdk::BUTTON_PRIMARY).build();
    let later: Rc<Cell<bool>> = Rc::default();
    click.connect_pressed({
        let (weak, pressed, later) = (Rc::downgrade(board), pressed.clone(), later.clone());
        move |gesture, _, x, y| {
            let Some(board) = weak.upgrade() else { return };
            board.pointing.set(true);
            board.root.grab_focus();
            later.set(false);
            pressed.take();
            let state = gesture.current_event_state();
            let toggle = state.contains(gdk::ModifierType::CONTROL_MASK);
            let extend = state.contains(gdk::ModifierType::SHIFT_MASK);
            let selection = &board.shared.context.selection;
            match board.card_at(x, y) {
                // The cursor stays, or the keyboard would have to start over.
                None if !toggle && !extend => {
                    selection.set(Vec::new(), selection.cursor());
                    board.start_cursor();
                }
                None => {}
                Some((card, corner)) => {
                    let known = board.identify(card);
                    let id = known.as_ref().map(|(id, _)| *id);
                    let grip = (x - f64::from(corner.x()), y - f64::from(corner.y()));
                    pressed.replace(known.map(|(id, spot)| Press { id, spot, at: (x, y), grip }));
                    if extend {
                        board.extend_to(card);
                    } else if toggle {
                        board.toggle(card);
                    } else if id.is_some_and(|id| selection.contains(id)) {
                        later.set(true);
                    } else {
                        board.select_only(card);
                    }
                }
            }
            board.pointing.set(false);
        }
    });
    click.connect_released({
        let (weak, pressed) = (Rc::downgrade(board), pressed.clone());
        move |gesture, count, _, _| {
            let (Some(board), Some(press)) = (weak.upgrade(), pressed.take()) else { return };
            if later.take() {
                board.pointing.set(true);
                if let Some(card) = board.find(&press) {
                    board.select_only(card);
                }
                board.pointing.set(false);
            }
            // Not at the second press: that one may begin a drag.
            let plain = (gesture.current_event_state() & gtk::accelerator_get_default_mod_mask())
                .is_empty();
            if count == 2
                && plain
                && let Some(id) = board.shared.context.selection.cursor()
            {
                board.shared.context.navigate.open_task(id);
            }
        }
    });
    board.root.add_controller(click);

    let menu = gtk::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
    let weak = Rc::downgrade(board);
    menu.connect_pressed(move |_, _, x, y| {
        // Not while cards are in the air, which would lose the pointer to the menu.
        let Some(board) = weak.upgrade() else { return };
        let dragging = board.drag.borrow().as_ref().is_some_and(|drag| !drag.dropped);
        if !dragging {
            board.menu_at(x, y);
        }
    });
    board.root.add_controller(menu);
}

impl Board {
    fn find(&self, press: &Press) -> Option<(Place, usize)> {
        self.page()?.find(press.id, Some(&press.spot))
    }

    /// The card at a point, and its corner.
    pub fn card_at(&self, x: f64, y: f64) -> Option<((Place, usize), Point)> {
        let page = self.page()?;
        let root = self.root.upcast_ref::<gtk::Widget>();
        let (place, inside) = page.place_at(root, x, y).filter(|at| page.shows(root, at.0, y))?;
        let index = page.cell(place)?.index_at(inside)?;
        let bounds = page.card_bounds(root, place, index)?;
        let over = bounds.contains_point(&Point::new(x as f32, y as f32));
        over.then(|| ((place, index), bounds.top_left()))
    }

    fn start_drag(&self, press: &Press) {
        self.finish_drop();
        let (Some(page), Some(card)) = (self.page(), self.find(press)) else { return };
        let moving = self.moving_with(card);
        let Some(facts) = self.shared.source.facts(press.id) else { return };
        self.shared.away.replace(moving.iter().map(|m| (m.id, m.from.clone())).collect());
        self.update_looks();
        // Without lanes a whole column says why it is not possible, from the beginning.
        if page.lanes_len() == 1 {
            for column in 0..page.columns_len() {
                let place = Place { column, lane: 0 };
                if let Some(cell) = page.cell(place) {
                    cell.set_refusal(self.refusal(&moving, place.into()).as_deref());
                }
            }
        }
        let title = facts.title.clone();
        self.layer.lift(&self.shared, facts, moving.len(), press.grip);
        let what = match moving.len() {
            1 => title,
            n => format::count(n, "card"),
        };
        self.announce(&format!("Dragging {what}. Escape cancels"));
        self.drag.replace(Some(Drag {
            moving,
            from: press.at,
            at: press.at,
            origin: card.0,
            lead: press.id,
            grip: press.grip,
            over: None,
            target: None,
            dropped: false,
        }));
        self.root.set_cursor_from_name(Some("grabbing"));
    }

    fn drag_to(&self, at: (f64, f64)) {
        if let Some(drag) = self.drag.borrow_mut().as_mut() {
            drag.at = at;
        }
        self.layer.move_to(at);
        self.aim();
        self.scroll_at_edges();
    }

    /// Finds out what a drop would do now, and shows it.
    fn aim(&self) {
        let Some(page) = self.page() else { return };
        let (target, old, origin) = {
            let mut drag = self.drag.borrow_mut();
            let Some(drag) = drag.as_mut().filter(|drag| !drag.dropped) else { return };
            let root = self.root.upcast_ref::<gtk::Widget>();
            let over = page
                .place_at(root, drag.at.0, drag.at.1)
                .map(|(place, y)| (place, page.cell(place).map_or(0, |cell| cell.gap_at(y))));
            if over.is_some() && drag.over == over {
                return;
            }
            drag.over = over;
            let target = over.map(|(place, gap)| {
                let edits = self.value_edits(&drag.moving, place.into());
                let ordered = self.plan().is_some_and(|plan| plan.manual);
                let gap = Some(gap).filter(|gap| {
                    let ordered = ordered && page.cell(place).is_some();
                    ordered
                        && edits.as_ref().is_ok_and(|edits| {
                            !edits.is_empty()
                                || !self.order_edits(&drag.moving, place, *gap).is_empty()
                        })
                });
                Target { place, gap, refusal: edits.err() }
            });
            (target, drag.target.clone(), drag.origin)
        };
        self.layer.set_caption(target.as_ref().and_then(|target| self.remark(target, origin)));
        if target == old {
            return;
        }
        if let Some(old) = &old {
            Self::unmark(&page, old);
        }
        if let Some(target) = &target {
            if let Some(frame) = page.frame(target.place) {
                frame.add_css_class(if target.refusal.is_some() { "refusing" } else { "target" });
            }
            if let Some(cell) = page.cell(target.place) {
                let height = self.layer.card_height();
                cell.set_slot(target.gap.map(|gap| (gap, height)));
                // The reason is next to the pointer, where the dragged card cannot cover it.
                cell.set_refusal(target.refusal.as_ref().map(|_| ""));
            }
        }
        let refused = target.as_ref().is_some_and(|target| target.refusal.is_some());
        self.root.set_cursor_from_name(Some(if refused { "not-allowed" } else { "grabbing" }));
        if let Some(drag) = self.drag.borrow_mut().as_mut() {
            drag.target = target;
        }
    }

    fn unmark(page: &Page, old: &Target) {
        if let Some(frame) = page.frame(old.place) {
            frame.remove_css_class("target");
            frame.remove_css_class("refusing");
        }
        if let Some(cell) = page.cell(old.place) {
            cell.set_slot(None);
            let reason = old.refusal.as_deref().filter(|_| page.lanes_len() == 1);
            cell.set_refusal(reason);
        }
    }

    /// What cannot be seen from the board alone while the pointer is there.
    fn remark(&self, target: &Target, origin: Place) -> Option<String> {
        if target.refusal.is_some() {
            return target.refusal.clone();
        }
        if target.place == origin {
            return self.sorted_by();
        }
        // A closed lane has nothing that could light up.
        let (page, plan) = (self.page()?, self.plan()?);
        let lane = plan.lanes.get(target.place.lane)?.label.as_ref()?;
        let column = plan.columns.get(target.place.column)?;
        page.cell(target.place).is_none().then(|| format!("{}: {}", lane.title, column.label.title))
    }

    /// Scrolls while the pointer rests near an edge. The frame callback exists only while there is
    /// something to scroll.
    fn scroll_at_edges(&self) {
        if self.layer.is_scrolling() || self.edge_speed() == (0.0, 0.0) {
            return;
        }
        self.layer.set_scrolling(true);
        let weak = self.this.clone();
        let last = Cell::new(None);
        self.root.add_tick_callback(move |_, clock| {
            let Some(board) = weak.upgrade() else { return glib::ControlFlow::Break };
            let now = clock.frame_time();
            let passed = last.replace(Some(now)).map_or(0.0, |last| (now - last) as f64 / 1e6);
            // The last step is on screen now, so there may be another card under the pointer.
            board.aim();
            let (x, y) = board.edge_speed();
            if (x, y) == (0.0, 0.0) {
                board.layer.set_scrolling(false);
                return glib::ControlFlow::Break;
            }
            // After a pause the board must not leap.
            let passed = passed.min(0.05);
            if let Some((sideways, upright)) = board.scrolled_by_edges() {
                sideways.set_value(sideways.value() + x * passed);
                if let Some(upright) = upright {
                    upright.set_value(upright.value() + y * passed);
                }
            }
            glib::ControlFlow::Continue
        });
    }

    fn scrolled_by_edges(&self) -> Option<(gtk::Adjustment, Option<gtk::Adjustment>)> {
        let page = self.page()?;
        let place = self.drag.borrow().as_ref()?.target.as_ref().map(|target| target.place);
        Some((page.sideways(), place.and_then(|place| page.upright(place))))
    }

    /// Pixels per second to the right and down.
    fn edge_speed(&self) -> (f64, f64) {
        let stop = (0.0, 0.0);
        let (Some(page), Some((sideways, upright))) = (self.page(), self.scrolled_by_edges())
        else {
            return stop;
        };
        let drag = self.drag.borrow();
        let Some(drag) = drag.as_ref().filter(|drag| !drag.dropped) else { return stop };
        let Some(area) = page.root.compute_bounds(&self.root) else { return stop };
        let (left, right) = (f64::from(area.x()), f64::from(area.x() + area.width()));
        let x = edge(&sideways, (left, right), drag.from.0, drag.at.0, EDGE_X);
        let y = upright.zip(drag.target.as_ref()).map_or(0.0, |(upright, target)| {
            let bottom = f64::from(area.y() + area.height());
            // What scrolls ends at the bottom; how tall it is, is known.
            let top = page.scroll_top(&self.root, target.place).unwrap_or(f64::from(area.y()));
            let bottom = bottom.min(top + upright.page_size());
            edge(&upright, (top, bottom), drag.from.1, drag.at.1, EDGE_Y)
        });
        (x, y)
    }

    fn drop_cards(&self) {
        let dropped = {
            let mut drag = self.drag.borrow_mut();
            let Some(drag) = drag.as_mut().filter(|drag| !drag.dropped) else { return };
            drag.dropped = true;
            (drag.moving.clone(), drag.target.clone())
        };
        self.root.set_cursor(None);
        let (moving, target) = dropped;
        let moved = target.filter(|target| target.refusal.is_none()).is_some_and(|target| {
            self.pointing.set(true);
            let moved = self.move_cards(&moving, target.place.into(), target.gap);
            self.pointing.set(false);
            moved
        });
        if !moved {
            self.finish_drop();
            self.update();
            return;
        }
        // The cards stay under the pointer until the board shows them in their new place, which
        // takes a frame or two. Otherwise they would jump back for that long.
        let settle = self.call(|board| {
            if board.drag.borrow().as_ref().is_some_and(|drag| drag.dropped) {
                board.finish_drop();
                board.update();
            }
        });
        glib::timeout_add_local_once(SETTLE, settle);
        // What came during the drag was held back.
        self.update();
    }

    /// The tasks changed during a drag. Those that were deleted cannot be dropped any more, and
    /// something may be possible now that was not before, or the other way around.
    pub fn check_drag(&self) {
        let data = &self.shared.context.data;
        let (lead, grip, count) = {
            let mut drag = self.drag.borrow_mut();
            let Some(drag) = drag.as_mut().filter(|drag| !drag.dropped) else { return };
            drag.moving.retain(|card| data.task(card.id).is_some());
            drag.over = None;
            if !drag.moving.iter().any(|card| card.id == drag.lead)
                && let Some(next) = drag.moving.first()
            {
                drag.lead = next.id;
            }
            (drag.lead, drag.grip, drag.moving.len())
        };
        match self.shared.source.facts(lead).filter(|_| count > 0) {
            Some(facts) => {
                self.layer.lift(&self.shared, facts, count, grip);
                self.aim();
            }
            None => self.cancel_drag(),
        }
    }

    pub fn cancel_drag(&self) {
        let dragging = self.drag.borrow().as_ref().is_some_and(|drag| !drag.dropped);
        if dragging {
            self.finish_drop();
            self.announce("Canceled");
            self.update();
        }
    }

    /// Takes away everything a drag shows.
    pub fn finish_drop(&self) {
        let Some(drag) = self.drag.take() else { return };
        self.root.set_cursor(None);
        self.layer.put_down();
        self.shared.away.take();
        if let Some(page) = self.page() {
            if let Some(target) = &drag.target {
                Self::unmark(&page, target);
            }
            page.cells().for_each(|cell| cell.set_refusal(None));
        }
        self.update_looks();
    }
}

/// How fast to scroll for a pointer at `at` between two edges.
///
/// A card is often picked up near an edge, and must not run away at once. So the zone at the edge
/// begins only a little beyond the point where the drag began.
fn edge(
    adjustment: &gtk::Adjustment,
    (low, high): (f64, f64),
    from: f64,
    at: f64,
    zone: f64,
) -> f64 {
    let depth = |distance: f64, began: f64| {
        let zone = zone.min(began - 8.0);
        if zone <= 0.0 { 0.0 } else { ((zone - distance) / zone).clamp(0.0, 1.0) }
    };
    let (value, end) = (adjustment.value(), adjustment.upper() - adjustment.page_size());
    let back = depth(at - low, from - low);
    let on = depth(high - at, high - from);
    if back > 0.0 && value > 0.0 {
        -SPEED * back.max(0.1)
    } else if on > 0.0 && value < end {
        SPEED * on.max(0.1)
    } else {
        0.0
    }
}
